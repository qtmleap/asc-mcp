//! Delivery of reserved chunks to Apple's signed storage URLs.
use super::identifier;
use crate::client::ApiClient;
use anyhow::{Result, anyhow, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

/// A fully delivered but not yet committed asset.
#[derive(Debug)]
pub struct Delivered {
    /// Reserved resource ID, validated for use as a path segment.
    pub id: String,
    /// Hex MD5 of the complete file, for the commit request.
    pub md5: String,
}

/// Delivers `body` according to Apple's reservation response. The caller then
/// commits the resource. Nothing is retried. Loopback URLs are accepted only
/// for offline test clients, which cannot hold a real key.
pub async fn deliver(client: &ApiClient, reservation: &Value, body: &[u8]) -> Result<Delivered> {
    deliver_inner(client, reservation, body, client.is_offline_test()).await
}

pub(super) async fn deliver_inner(
    client: &ApiClient,
    reservation: &Value,
    body: &[u8],
    allow_local: bool,
) -> Result<Delivered> {
    let id = reservation["data"]["id"]
        .as_str()
        .ok_or_else(|| anyhow!("reservation has no resource identifier"))?;
    identifier(id)?;
    let operations: Vec<UploadOperation> =
        serde_json::from_value(reservation["data"]["attributes"]["uploadOperations"].clone())
            .map_err(|_| anyhow!("reservation contains invalid upload operations"))?;
    perform_upload(&client.http, &operations, body, allow_local).await?;
    Ok(Delivered {
        id: id.to_owned(),
        md5: format!("{:x}", md5::compute(body)),
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UploadOperation {
    #[serde(default)]
    method: String,
    url: String,
    offset: u64,
    length: u64,
    #[serde(default)]
    request_headers: Vec<UploadHeader>,
}
#[derive(Deserialize)]
struct UploadHeader {
    name: String,
    value: String,
}
pub(super) fn upload_url(s: &str, allow_local: bool) -> Result<url::Url> {
    let url = url::Url::parse(s).map_err(|_| anyhow!("invalid upload URL"))?;
    ensure!(
        url.username().is_empty() && url.password().is_none() && url.fragment().is_none(),
        "invalid upload URL credentials or fragment"
    );
    let host = url
        .host_str()
        .ok_or_else(|| anyhow!("upload URL has no hostname"))?;
    if allow_local && matches!(host, "127.0.0.1" | "localhost" | "[::1]") && url.scheme() == "http"
    {
        return Ok(url);
    }
    ensure!(
        url.scheme() == "https" && url.port_or_known_default() == Some(443),
        "upload URL must use HTTPS on port 443"
    );
    ensure!(
        ["apple.com", "icloud.com", "mzstatic.com"]
            .iter()
            .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}"))),
        "upload URL hostname is not an Apple storage host"
    );
    Ok(url)
}
pub(super) async fn perform_upload(
    http: &reqwest::Client,
    operations: &[UploadOperation],
    body: &[u8],
    allow_local: bool,
) -> Result<()> {
    ensure!(!operations.is_empty(), "no upload operations to perform");
    // Validate the complete plan before issuing any chunk, preventing partial
    // delivery caused by a malformed later operation.
    let mut requests = Vec::new();
    for (i, op) in operations.iter().enumerate() {
        let end = op
            .offset
            .checked_add(op.length)
            .ok_or_else(|| anyhow!("upload operation {i} range overflow"))?;
        ensure!(
            op.length > 0 && end <= body.len() as u64,
            "upload operation {i} out of bounds"
        );
        let url = upload_url(&op.url, allow_local)?;
        let method = if op.method.is_empty() {
            reqwest::Method::PUT
        } else {
            reqwest::Method::from_bytes(op.method.as_bytes())
                .map_err(|_| anyhow!("invalid upload method"))?
        };
        ensure!(
            method == reqwest::Method::PUT || method == reqwest::Method::POST,
            "unsupported upload method"
        );
        let mut headers = reqwest::header::HeaderMap::new();
        for h in &op.request_headers {
            let name = reqwest::header::HeaderName::from_bytes(h.name.as_bytes())
                .map_err(|_| anyhow!("invalid upload header name"))?;
            ensure!(
                !matches!(
                    name.as_str(),
                    "authorization"
                        | "cookie"
                        | "proxy-authorization"
                        | "host"
                        | "connection"
                        | "transfer-encoding"
                ),
                "forbidden upload header"
            );
            let value = reqwest::header::HeaderValue::from_str(&h.value)
                .map_err(|_| anyhow!("invalid upload header value"))?;
            if name == reqwest::header::CONTENT_LENGTH {
                ensure!(
                    h.value.parse::<u64>().ok() == Some(op.length),
                    "upload Content-Length does not match chunk size"
                );
            }
            headers.insert(name, value);
        }
        requests.push((method, url, headers, op.offset as usize, end as usize));
    }
    for (i, (method, url, headers, start, end)) in requests.into_iter().enumerate() {
        let response = http
            .request(method, url)
            .headers(headers)
            .timeout(Duration::from_secs(300))
            .body(body[start..end].to_vec())
            .send()
            .await
            .map_err(|_| anyhow!("upload operation {i} transport failed"))?;
        ensure!(
            response.status().is_success(),
            "upload operation {i} failed with HTTP {}",
            response.status().as_u16()
        );
        // No response body is required; dropping it avoids unbounded buffering.
    }
    Ok(())
}
