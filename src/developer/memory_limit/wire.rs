use super::{
    CAPABILITY, Target,
    snapshot::{Snapshot, snapshot, token},
};
use crate::developer::{DeveloperPortal, MAX_RESPONSE_BYTES, decode_response, state::Transaction};
use anyhow::{Result, bail};
use reqwest::{Method, Url, header};
use serde_json::{Value, json};

pub(super) enum Call<'a> {
    Read,
    Enable { seed: &'a str },
}

pub(super) enum Reply {
    Success(Option<Value>),
    Refused { status: u16, code: Option<String> },
}

fn error_code(body: &Value) -> Option<String> {
    body.pointer("/errors/0/code")
        .and_then(Value::as_str)
        .filter(|code| token(code))
        .map(str::to_owned)
}

fn write_body(target: &Target, seed: &str) -> Value {
    json!({"data":{"type":"bundleIds","id":target.app,
        "attributes":{"permissions":{"edit":true,"delete":true},"seedId":seed,"teamId":target.team},
        "relationships":{"bundleIdCapabilities":{"data":[{"type":"bundleIdCapabilities",
            "attributes":{"enabled":true,"settings":[]},
            "relationships":{"capability":{"data":{"type":"capabilities","id":CAPABILITY}}}}]}}}})
}

impl DeveloperPortal {
    pub(super) async fn memory_request(
        &self,
        transaction: &mut Transaction,
        target: &Target,
        call: Call<'_>,
    ) -> Result<Reply> {
        let path = target.path();
        let effective = Url::parse(&format!("https://developer.apple.com{path}"))
            .map_err(|_| anyhow::anyhow!("developer_endpoint_invalid"))?;
        transaction.ensure_generation()?;
        let mut cookie = header::HeaderValue::from_str(&transaction.header(&effective)?)
            .map_err(|_| anyhow::anyhow!("developer_cookie_invalid"))?;
        cookie.set_sensitive(true);
        let url = self
            .endpoint
            .join(&path)
            .map_err(|_| anyhow::anyhow!("developer_endpoint_invalid"))?;
        // Same wire shapes as fastlane: web-session reads are proxied through
        // POST, while the capability update is a real PATCH.
        let (request, body) = match call {
            Call::Read => (
                self.client
                    .request(Method::POST, url)
                    .header(header::CONTENT_TYPE, "application/vnd.api+json")
                    .header("X-HTTP-Method-Override", "GET")
                    .header("X-Requested-With", "XMLHttpRequest"),
                json!({"urlEncodedQueryParams":"include=bundleIdCapabilities","teamId":target.team}),
            ),
            Call::Enable { seed } => (
                self.client
                    .request(Method::PATCH, url)
                    .header(header::CONTENT_TYPE, "application/json"),
                write_body(target, seed),
            ),
        };
        let mut request = request
            .header(header::COOKIE, cookie)
            .header(header::ACCEPT, "application/json, application/vnd.api+json");
        if let Some((csrf, stamp)) = &transaction.csrf {
            request = request.header("csrf", csrf).header("csrf_ts", stamp);
        }
        let mut response = request
            .body(body.to_string())
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("developer_transport_failed"))?;
        let headers = response.headers().clone();
        transaction.rotate_response(&headers, &effective)?;
        transaction.remember_secrets(
            ["csrf", "csrf_ts"]
                .into_iter()
                .flat_map(|name| headers.get_all(name).iter())
                .filter_map(|value| value.to_str().ok().map(str::to_owned))
                .collect::<Vec<_>>(),
        )?;
        let status = response.status();
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| anyhow::anyhow!("developer_transport_failed"))?
        {
            if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
                bail!("developer_response_too_large");
            }
            bytes.extend_from_slice(&chunk);
        }
        let bytes = decode_response(&headers, bytes)?;
        let body = serde_json::from_slice::<Value>(&bytes).ok();
        if let Some(body) = &body {
            transaction.reject_secret_echo(body)?;
        }
        if status.is_client_error() {
            return Ok(Reply::Refused {
                status: status.as_u16(),
                code: body.as_ref().and_then(error_code),
            });
        }
        if !status.is_success() {
            bail!("developer_http_failed:{}", status.as_u16());
        }
        let one = |name: &str| -> Result<Option<String>> {
            let mut values = headers.get_all(name).iter();
            let Some(value) = values.next() else {
                return Ok(None);
            };
            let value = value.to_str().unwrap_or_default();
            if values.next().is_some()
                || value.is_empty()
                || value.len() > 4096
                || !value.bytes().all(|byte| (33..127).contains(&byte))
            {
                bail!("developer_csrf_invalid");
            }
            Ok(Some(value.into()))
        };
        match (one("csrf")?, one("csrf_ts")?) {
            (Some(csrf), Some(stamp)) => transaction.csrf = Some((csrf, stamp)),
            (None, None) => (),
            _ => bail!("developer_csrf_invalid"),
        }
        if bytes.is_empty() {
            return Ok(Reply::Success(None));
        }
        let body = body
            .filter(Value::is_object)
            .ok_or_else(|| anyhow::anyhow!("developer_response_invalid"))?;
        if body.get("error").is_some()
            || body.get("errors").is_some()
            || body["statusCode"].as_str() == Some("ERROR")
        {
            return Ok(Reply::Refused {
                status: status.as_u16(),
                code: error_code(&body),
            });
        }
        Ok(Reply::Success(Some(body)))
    }

    pub(super) async fn memory_snapshot(
        &self,
        transaction: &mut Transaction,
        target: &Target,
    ) -> Result<Snapshot> {
        match self.memory_request(transaction, target, Call::Read).await? {
            Reply::Success(Some(body)) => snapshot(target, &body),
            Reply::Success(None) => bail!("developer_response_invalid"),
            Reply::Refused { status, code } => bail!(
                "developer_read_refused:{status}:{}",
                code.as_deref().unwrap_or("unspecified")
            ),
        }
    }
}
