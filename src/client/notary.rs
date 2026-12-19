//! Apple Notary API v2 transport (`appstoreconnect.apple.com/notary/v2/...`).
use super::ApiClient;
use anyhow::{Result, anyhow, bail};
use reqwest::Method;
use serde_json::Value;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

pub const MAX_NOTARY_API_RESPONSE: usize = 4 * 1024 * 1024;

/// Notary API response; the body is zeroized on drop because successful
/// submission responses carry temporary S3 credentials.
pub struct NotaryHttpResponse {
    pub status: u16,
    pub body: Zeroizing<Vec<u8>>,
}

impl ApiClient {
    /// Apple Notary API v2 request. Returns every HTTP status to the caller.
    /// GETs retry transport errors, 429 and 5xx up to three times inside the
    /// `timeout_override` budget (default 60s); writes are never retried.
    pub async fn notary_raw_request(
        &self,
        method: &str,
        path: &str,
        query: &[(String, String)],
        body: Option<&Value>,
        timeout_override: Option<Duration>,
    ) -> Result<NotaryHttpResponse> {
        if !path.starts_with("/notary/v2/")
            || path.contains("//")
            || path.split('/').any(|s| s == ".." || s == ".")
        {
            bail!("invalid Notary API path")
        }
        let url = self.notary_origin.join(path)?;
        let method =
            Method::from_bytes(method.as_bytes()).map_err(|_| anyhow!("invalid HTTP method"))?;
        let deadline = Instant::now() + timeout_override.unwrap_or(Duration::from_secs(60));
        let attempts: u64 = if method == Method::GET { 3 } else { 1 };
        let mut auth = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", self.token()?))
            .map_err(|_| anyhow!("invalid bearer token"))?;
        auth.set_sensitive(true);
        let mut last = "Apple Notary API request failed".to_string();
        for attempt in 0..attempts {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                bail!("Apple Notary API request timed out")
            }
            let mut request = self
                .http
                .request(method.clone(), url.clone())
                .header(reqwest::header::AUTHORIZATION, auth.clone())
                .header("Accept", "application/json")
                .header(
                    "User-Agent",
                    concat!("asc-mcp-rust/", env!("CARGO_PKG_VERSION")),
                )
                .query(query)
                .timeout(remaining);
            if let Some(value) = body {
                request = request.json(value)
            }
            let retry_wait = Duration::from_millis(200 * (attempt + 1));
            let can_retry = attempt + 1 < attempts
                && deadline.saturating_duration_since(Instant::now()) > retry_wait;
            let mut response = match request.send().await {
                Ok(r) => r,
                Err(e) => {
                    if method != Method::GET {
                        bail!(
                            "Apple Notary API transport failed; no automatic write retry was performed — inspect list_notarizations before retrying"
                        )
                    }
                    last = if e.is_timeout() {
                        "Apple Notary API request timed out".into()
                    } else {
                        "Apple Notary API transport failed".into()
                    };
                    if can_retry {
                        tokio::time::sleep(retry_wait).await;
                        continue;
                    }
                    bail!("{last}")
                }
            };
            let status = response.status().as_u16();
            if (status == 429 || status >= 500) && can_retry {
                tokio::time::sleep(retry_wait).await;
                continue;
            }
            if response
                .content_length()
                .is_some_and(|n| n > MAX_NOTARY_API_RESPONSE as u64)
            {
                bail!("Apple Notary API response exceeds size limit")
            }
            let hint = response.content_length().unwrap_or(0) as usize;
            let mut bytes = Zeroizing::new(Vec::with_capacity(hint));
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| anyhow!("unable to read Apple Notary API response"))?
            {
                if chunk.len() > MAX_NOTARY_API_RESPONSE - bytes.len() {
                    bail!("Apple Notary API response exceeds size limit")
                }
                if bytes.len() + chunk.len() > bytes.capacity() {
                    // Grow manually so the old buffer is zeroized, not just freed.
                    let wanted = (bytes.len() + chunk.len()).max(bytes.capacity() * 2);
                    let mut grown = Zeroizing::new(Vec::with_capacity(wanted));
                    grown.extend_from_slice(&bytes);
                    bytes = grown;
                }
                bytes.extend_from_slice(&chunk);
            }
            return Ok(NotaryHttpResponse {
                status,
                body: bytes,
            });
        }
        bail!("{last}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_non_notary_paths_without_network() {
        let c = ApiClient::with_endpoint("http://127.0.0.1:1").unwrap();
        for path in [
            "/v1/apps",
            "https://example.com/notary/v2/submissions",
            "/notary/v2//x",
            "/notary/v2/../v1/apps",
            "/notary/v2/./submissions",
        ] {
            assert!(
                c.notary_raw_request("GET", path, &[], None, None)
                    .await
                    .is_err(),
                "{path}"
            );
        }
    }
}
