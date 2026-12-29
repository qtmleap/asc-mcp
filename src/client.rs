//! Public App Store Connect HTTP and ES256 JWT client. Reviewer cookies never
//! enter this client; asset uploads use a separate unauthenticated request.
use crate::api_error::{ApiError, MAX_ERROR_BODY, sensitive_values};
use anyhow::{Result, anyhow, bail};
use reqwest::{Method, Url};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

mod auth;
mod notary;
mod profiles;
mod status;
use auth::Auth;
pub use auth::KeyType;
pub use notary::{MAX_NOTARY_API_RESPONSE, NotaryHttpResponse};
pub use profiles::profile_credential_paths;
pub use status::ConnectionCheck;

const MAX_RESPONSE: usize = 64 * 1024 * 1024;
#[derive(Clone)]
pub struct ApiClient {
    pub http: reqwest::Client,
    origin: Url,
    notary_origin: Url,
    s3_endpoint: Option<Url>,
    notary_file_policy: Option<crate::notary::LocalFilePolicy>,
    profile: Option<Arc<str>>,
    review_history_db: Option<PathBuf>,
    allowed_apps: Option<Arc<BTreeSet<String>>>,
    auth: Arc<Auth>,
}
fn is_loopback(url: &Url) -> bool {
    matches!(
        url.host_str(),
        Some("localhost" | "127.0.0.1" | "::1" | "[::1]")
    )
}
#[derive(Debug)]
pub struct ApiResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}
impl ApiClient {
    /// Explicit offline endpoint constructor for local compatibility tests.
    /// Neither the CLI nor MCP arguments expose an endpoint override.
    pub fn with_endpoint(endpoint: &str) -> Result<Self> {
        let origin = Url::parse(endpoint)?;
        if !is_loopback(&origin) {
            bail!("test endpoint must be loopback")
        }
        let mut client = Self::from_auth(origin.clone(), origin.clone(), Auth::Offline)?;
        client.s3_endpoint = Some(origin);
        Ok(client)
    }
    /// Offline-test-only S3 endpoint override (path-style, loopback only).
    pub fn with_s3_endpoint(mut self, endpoint: &str) -> Result<Self> {
        let parsed = Url::parse(endpoint)?;
        if !self.is_offline_test() || !is_loopback(&parsed) {
            bail!("S3 test endpoint requires an offline loopback client")
        }
        self.s3_endpoint = Some(parsed);
        Ok(self)
    }
    /// Explicit local-file policy (avoids mutating process environment in tests).
    pub fn with_notary_file_policy(mut self, policy: crate::notary::LocalFilePolicy) -> Self {
        self.notary_file_policy = Some(policy);
        self
    }
    /// Explicit customer review history database. It wins over
    /// `ASC_REVIEW_HISTORY_DB`, and an offline test client has no other source.
    pub fn with_review_history_db(mut self, path: PathBuf) -> Self {
        self.review_history_db = Some(path);
        self
    }
    pub fn review_history_db(&self) -> Option<&Path> {
        self.review_history_db.as_deref()
    }
    /// Limits handlers that read local data to these app IDs. The call pipeline
    /// sets it from the operator's app allowlist.
    pub fn with_allowed_apps(mut self, apps: BTreeSet<String>) -> Self {
        self.allowed_apps = Some(Arc::new(apps));
        self
    }
    /// `None` means unrestricted; an empty set allows no app.
    pub fn allowed_apps(&self) -> Option<&BTreeSet<String>> {
        self.allowed_apps.as_deref()
    }
    /// The API origin every request and pagination link must target.
    pub(crate) fn origin(&self) -> &Url {
        &self.origin
    }
    /// True when requests target a loopback test server instead of Apple.
    pub fn is_offline_test(&self) -> bool {
        is_loopback(&self.origin)
    }
    pub fn s3_endpoint(&self) -> Option<&Url> {
        self.s3_endpoint.as_ref()
    }
    pub fn notary_file_policy(&self) -> Option<&crate::notary::LocalFilePolicy> {
        self.notary_file_policy.as_ref()
    }
    /// The loopback origin of an offline client; `None` for real API clients.
    pub(crate) fn offline_origin(&self) -> Option<&Url> {
        self.is_offline_test().then_some(&self.origin)
    }
    fn http() -> Result<reqwest::Client> {
        Ok(reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(60))
            .build()?)
    }
    pub async fn raw_request(
        &self,
        method: &str,
        path: &str,
        query: Vec<(String, String)>,
        body: Option<Value>,
    ) -> Result<ApiResponse> {
        let url = if path.starts_with("https://") || path.starts_with("http://") {
            let parsed = Url::parse(path).map_err(|_| anyhow!("invalid pagination cursor"))?;
            if parsed.origin() != self.origin.origin()
                || parsed.username() != ""
                || parsed.password().is_some()
                || parsed.fragment().is_some()
                || !parsed.path().starts_with("/v1/") && !parsed.path().starts_with("/v2/")
            {
                bail!("pagination cursor must target this App Store Connect API origin")
            }
            parsed
        } else {
            if !path.starts_with('/')
                || path.starts_with("//")
                || path.split('/').any(|s| s == ".." || s == ".")
            {
                bail!("invalid API path")
            }
            self.origin.join(path)?
        };
        let method =
            Method::from_bytes(method.as_bytes()).map_err(|_| anyhow!("invalid HTTP method"))?;
        let attempts = if method == Method::GET { 3 } else { 1 };
        let mut secrets = body.as_ref().map(sensitive_values).unwrap_or_default();
        let token = self.token()?;
        secrets.push(token.clone());
        secrets.extend(self.identifiers());
        for attempt in 0..attempts {
            let mut request = self
                .http
                .request(method.clone(), url.clone())
                .bearer_auth(&token)
                .header("Accept", "application/json")
                .header(
                    "User-Agent",
                    concat!("asc-mcp-rust/", env!("CARGO_PKG_VERSION")),
                )
                .query(&query);
            if let Some(value) = &body {
                request = request.json(value)
            }
            let response = request.send().await;
            let mut response = match response {
                Ok(r) => r,
                Err(_) => {
                    if attempt + 1 < attempts {
                        tokio::time::sleep(Duration::from_millis(200 * (attempt + 1))).await;
                        continue;
                    }
                    bail!(
                        "App Store Connect transport failed; no automatic write retry was performed"
                    )
                }
            };
            let status = response.status().as_u16();
            if (status == 429 || status >= 500) && attempt + 1 < attempts {
                tokio::time::sleep(Duration::from_millis(200 * (attempt + 1))).await;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(error_from_response(response, status, &secrets).await.into());
            }
            let headers = response
                .headers()
                .iter()
                .filter_map(|(k, v)| v.to_str().ok().map(|s| (k.to_string(), s.to_string())))
                .collect();
            if response
                .content_length()
                .is_some_and(|n| n > MAX_RESPONSE as u64)
            {
                bail!("API response exceeds size limit")
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| anyhow!("unable to read API response"))?
            {
                if chunk.len() > MAX_RESPONSE - bytes.len() {
                    bail!("API response exceeds size limit")
                }
                bytes.extend_from_slice(&chunk);
            }
            return Ok(ApiResponse {
                status,
                headers,
                body: bytes,
            });
        }
        bail!("API request failed")
    }
    pub async fn request(
        &self,
        method: &str,
        path: &str,
        query: Vec<(String, String)>,
        body: Option<Value>,
    ) -> Result<Value> {
        let response = self.raw_request(method, path, query, body).await?;
        if response.body.is_empty() {
            return Ok(json!({"status":"success"}));
        }
        serde_json::from_slice(&response.body).map_err(|_| anyhow!("API response is not JSON"))
    }
}
/// Sanitized error for a non-2xx response; only a small JSON body is read.
async fn error_from_response(
    mut response: reqwest::Response,
    status: u16,
    secrets: &[String],
) -> ApiError {
    let media_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !(media_type == "application/json" || media_type.ends_with("+json"))
        || response
            .content_length()
            .is_some_and(|n| n > MAX_ERROR_BODY as u64)
    {
        return ApiError::status_only(status);
    }
    let mut bytes = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if chunk.len() <= MAX_ERROR_BODY - bytes.len() => {
                bytes.extend_from_slice(&chunk)
            }
            Ok(None) => break,
            _ => return ApiError::status_only(status),
        }
    }
    ApiError::from_body(status, &bytes, secrets)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn rejects_cross_origin_cursor_without_network() {
        let c = ApiClient::with_endpoint("http://127.0.0.1:1").unwrap();
        assert!(
            c.request("GET", "https://example.com/v1/apps", vec![], None)
                .await
                .unwrap_err()
                .to_string()
                .contains("origin")
        );
    }
    #[test]
    fn review_history_settings_are_unset_by_default() {
        let client = ApiClient::with_endpoint("http://127.0.0.1:1").unwrap();
        assert!(client.review_history_db().is_none());
        assert!(client.allowed_apps().is_none());
        let client = client
            .with_review_history_db("/private/tmp/reviews.sqlite3".into())
            .with_allowed_apps(BTreeSet::from(["123".to_owned()]));
        assert_eq!(
            client.review_history_db(),
            Some(Path::new("/private/tmp/reviews.sqlite3"))
        );
        assert!(client.allowed_apps().unwrap().contains("123"));
    }
    #[test]
    fn review_history_fingerprint_separates_credentials_only() {
        use p256::pkcs8::EncodePrivateKey;
        use sha2::{Digest, Sha256};
        let pem = || {
            p256::SecretKey::random(&mut rand_core::OsRng)
                .to_pkcs8_pem(Default::default())
                .unwrap()
        };
        let team = |issuer: &str, id: &str| {
            ApiClient::with_key(issuer, id, pem().as_bytes())
                .unwrap()
                .review_history_fingerprint()
        };
        let expected = |input: &str| hex::encode(Sha256::digest(input));
        assert_eq!(
            team("issuer", "key"),
            expected("asc-mcp:review-history:v1\0team\0issuer\0key")
        );
        // The private key is not an input.
        assert_eq!(team("issuer", "key"), team("issuer", "key"));
        let individual = ApiClient::with_individual_key("key", pem().as_bytes()).unwrap();
        let fingerprint = individual.review_history_fingerprint();
        assert_eq!(
            fingerprint,
            expected("asc-mcp:review-history:v1\0individual\0key")
        );
        // A loopback endpoint keeps the identity of the key.
        let loopback = individual
            .with_loopback_endpoint("http://127.0.0.1:1")
            .unwrap();
        assert_eq!(loopback.review_history_fingerprint(), fingerprint);
        assert_eq!(
            ApiClient::with_endpoint("http://127.0.0.1:1")
                .unwrap()
                .review_history_fingerprint(),
            expected("asc-mcp:review-history:v1\0offline\0http://127.0.0.1:1/")
        );
    }
}
