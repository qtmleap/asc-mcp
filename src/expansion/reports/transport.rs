//! Bounded GET for the report endpoints whose Apple media type is not JSON.
//! `client.rs` always asks for `application/json`, so this builds the request
//! from the client's public parts, for fixed App Store Connect paths only.
use crate::{
    api_error::{ApiError, MAX_ERROR_BODY},
    client::ApiClient,
};
use anyhow::{Result, anyhow, bail};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;
use std::time::Duration;
use url::Url;

const ORIGIN: &str = "https://api.appstoreconnect.apple.com";
const ATTEMPTS: u64 = 3;

/// The token and the key and issuer IDs inside it, scrubbed from Apple errors.
fn secrets(token: String) -> Vec<String> {
    let mut secrets: Vec<String> = token
        .split('.')
        .take(2)
        .filter_map(|part| URL_SAFE_NO_PAD.decode(part).ok())
        .filter_map(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .flat_map(|claims| [claims["kid"].clone(), claims["iss"].clone()])
        .filter_map(|id| id.as_str().filter(|s| s.len() >= 8).map(str::to_owned))
        .collect();
    secrets.push(token);
    secrets
}

impl ApiClient {
    /// `path` is a `/v1/` path built by the report tools from validated IDs.
    pub(super) async fn get_report_body(
        &self,
        path: &str,
        query: &[(String, String)],
        accept: &str,
        limit: usize,
    ) -> Result<Vec<u8>> {
        if !path.starts_with("/v1/") || path.split('/').any(|s| s == "." || s == "..") {
            bail!("invalid report path")
        }
        let origin = match self.offline_origin() {
            Some(origin) => origin.clone(),
            None => Url::parse(ORIGIN)?,
        };
        let url = origin.join(path)?;
        let token = self.token()?;
        let mut attempt = 0;
        let mut response = loop {
            attempt += 1;
            let sent = self
                .http
                .get(url.clone())
                .bearer_auth(&token)
                .header("Accept", accept)
                .header(
                    "User-Agent",
                    concat!("asc-mcp-rust/", env!("CARGO_PKG_VERSION")),
                )
                .query(query)
                .send()
                .await;
            let retry = match &sent {
                Ok(r) => r.status().as_u16() == 429 || r.status().is_server_error(),
                Err(_) => true,
            };
            if retry && attempt < ATTEMPTS {
                tokio::time::sleep(Duration::from_millis(200 * attempt)).await;
                continue;
            }
            break sent.map_err(|_| anyhow!("App Store Connect transport failed"))?;
        };
        let status = response.status().as_u16();
        let success = response.status().is_success();
        let limit = if success { limit } else { MAX_ERROR_BODY };
        let too_large = || -> anyhow::Error {
            if success {
                anyhow!("the report exceeds the download size limit")
            } else {
                ApiError::status_only(status).into()
            }
        };
        if response.content_length().is_some_and(|n| n > limit as u64) {
            return Err(too_large());
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| anyhow!("unable to read the report response"))?
        {
            if chunk.len() > limit - body.len() {
                return Err(too_large());
            }
            body.extend_from_slice(&chunk);
        }
        if !success {
            return Err(ApiError::from_body(status, &body, &secrets(token)).into());
        }
        Ok(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn key_and_issuer_ids_are_scrubbed() {
        let part = |text: &str| URL_SAFE_NO_PAD.encode(text);
        let token = format!(
            "{}.{}.sig",
            part(r#"{"kid":"KEY1234567"}"#),
            part(r#"{"iss":"issuer-123456"}"#)
        );
        assert_eq!(
            secrets(token.clone()),
            ["KEY1234567".to_owned(), "issuer-123456".to_owned(), token]
        );
    }
}
