//! Developer log retrieval. The presigned log URL is a bearer secret: it is
//! validated against Apple's log hosts, fetched without any credentials, and
//! never echoed back (not even in error messages).
use anyhow::{Result, anyhow, bail};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::time::Duration;
use url::Url;

pub const MAX_LOG_DOWNLOAD_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_INLINE_LOG_BYTES: usize = 256 * 1024;
pub const MAX_PREVIEW_ISSUES: usize = 25;
const MAX_COMPACT_ISSUES: usize = 100;
const MAX_ISSUE_STRING: usize = 512;

pub fn validate_developer_log_url(raw: &str, is_offline_test: bool) -> Result<Url> {
    let url = Url::parse(raw)
        .map_err(|_| anyhow!("Apple Notary API returned a malformed developer log URL"))?;
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        bail!("developer log URL must not contain credentials or a fragment")
    }
    if is_offline_test
        && url.scheme() == "http"
        && matches!(
            url.host_str(),
            Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
        )
    {
        return Ok(url);
    }
    if url.scheme() != "https" || url.port_or_known_default() != Some(443) {
        bail!("developer log URL must use https on port 443")
    }
    let Some(url::Host::Domain(domain)) = url.host() else {
        bail!("developer log URL must use a domain name")
    };
    let host = domain.to_ascii_lowercase();
    let allowed = matches!(
        host.as_str(),
        "notary-artifacts-prod.s3.amazonaws.com"
            | "notary-artifacts-prod.s3.us-west-2.amazonaws.com"
            | "notary-artifacts-prod.s3-us-west-2.amazonaws.com"
    ) || host == "apple.com"
        || host.ends_with(".apple.com");
    if !allowed {
        bail!("developer log URL host is not an Apple notary log host")
    }
    Ok(url)
}

fn log_client(timeout: Duration) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(timeout)
        .build()
        .map_err(|_| anyhow!("unable to build developer log client"))
}

/// Downloads the log body (no auth headers, no cookies, no redirects).
pub async fn fetch_log(url: &Url, timeout: Duration) -> Result<Vec<u8>> {
    let client = log_client(timeout)?;
    let mut response = client.get(url.clone()).send().await.map_err(|e| {
        if e.is_timeout() {
            anyhow!("developer log download timed out")
        } else {
            anyhow!("developer log download failed")
        }
    })?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        bail!("developer log download returned HTTP {status}")
    }
    if response
        .content_length()
        .is_some_and(|n| n > MAX_LOG_DOWNLOAD_BYTES as u64)
    {
        bail!("developer log exceeds the 8 MiB limit")
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow!("developer log download was interrupted"))?
    {
        if chunk.len() > MAX_LOG_DOWNLOAD_BYTES - bytes.len() {
            bail!("developer log exceeds the 8 MiB limit")
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeveloperLogWire {
    log_format_version: Option<Value>,
    job_id: Option<String>,
    status: Option<String>,
    status_summary: Option<String>,
    status_code: Option<i64>,
    archive_filename: Option<String>,
    upload_date: Option<String>,
    sha256: Option<String>,
    #[serde(default)]
    issues: Option<Vec<Value>>,
    #[serde(default)]
    ticket_contents: Option<Vec<Value>>,
}

/// Redacts echoed secrets, then caps long strings.
fn truncate_strings(value: &Value) -> Value {
    cap_strings(&super::redact::redact_value(value))
}

fn cap_strings(value: &Value) -> Value {
    match value {
        Value::String(s) if s.chars().count() > MAX_ISSUE_STRING => Value::String(format!(
            "{}…",
            s.chars().take(MAX_ISSUE_STRING).collect::<String>()
        )),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), cap_strings(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(cap_strings).collect()),
        other => other.clone(),
    }
}

/// Issue summary attached to `submit_notarization` / `get_notarization_log`.
pub struct LogSummary {
    pub status: Option<String>,
    pub status_code: Option<i64>,
    pub status_summary: Option<String>,
    pub issue_count: usize,
    pub issues_truncated: bool,
    pub issues: Vec<Value>,
    /// Full (`<= 256 KiB`) or compacted log object.
    pub log: Value,
    pub log_truncated: bool,
    pub raw_log_bytes: usize,
}

impl LogSummary {
    pub fn summary_fields(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("status_code".into(), json!(self.status_code));
        map.insert("status_summary".into(), json!(self.status_summary));
        map.insert("issue_count".into(), json!(self.issue_count));
        map.insert("issues_truncated".into(), json!(self.issues_truncated));
        map.insert("issues".into(), Value::Array(self.issues.clone()));
        map
    }
}

pub fn summarize_log(raw: &[u8]) -> Result<LogSummary> {
    let wire: DeveloperLogWire =
        serde_json::from_slice(raw).map_err(|_| anyhow!("developer log is not valid JSON"))?;
    let issues = wire.issues.as_deref().unwrap_or_default();
    let preview: Vec<Value> = issues
        .iter()
        .take(MAX_PREVIEW_ISSUES)
        .map(truncate_strings)
        .collect();
    let log_truncated = raw.len() > MAX_INLINE_LOG_BYTES;
    let log = if log_truncated {
        super::redact::redact_value(&json!({
            "logFormatVersion": wire.log_format_version,
            "jobId": wire.job_id,
            "status": wire.status,
            "statusSummary": wire.status_summary,
            "statusCode": wire.status_code,
            "archiveFilename": wire.archive_filename,
            "uploadDate": wire.upload_date,
            "sha256": wire.sha256,
            "issues": issues.iter().take(MAX_COMPACT_ISSUES).map(truncate_strings).collect::<Vec<_>>(),
            "ticketContentsCount": wire.ticket_contents.as_ref().map_or(0, Vec::len),
        }))
    } else {
        let full: Value =
            serde_json::from_slice(raw).map_err(|_| anyhow!("developer log is not valid JSON"))?;
        super::redact::redact_value(&full)
    };
    Ok(LogSummary {
        status: wire.status.map(|s| super::redact::redact(&s, 64)),
        status_code: wire.status_code,
        status_summary: wire.status_summary.map(|s| super::redact::redact(&s, 1024)),
        issue_count: issues.len(),
        issues_truncated: issues.len() > MAX_PREVIEW_ISSUES,
        issues: preview,
        log,
        log_truncated,
        raw_log_bytes: raw.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_apple_log_hosts() {
        for ok in [
            "https://notary-artifacts-prod.s3.amazonaws.com/prod/x?X-Amz-Signature=abc",
            "https://notary-artifacts-prod.s3.us-west-2.amazonaws.com/x",
            "https://NOTARY-ARTIFACTS-PROD.s3-us-west-2.amazonaws.com/x",
            "https://logs.apple.com/x",
            "https://apple.com/x",
        ] {
            assert!(validate_developer_log_url(ok, false).is_ok(), "{ok}");
        }
        for bad in [
            "https://attacker-bucket.s3.amazonaws.com/x?X-Amz-Signature=SECRETSIG",
            "https://abc.execute-api.us-west-2.amazonaws.com/x?X-Amz-Signature=SECRETSIG",
            "http://notary-artifacts-prod.s3.amazonaws.com/x?X-Amz-Signature=SECRETSIG",
            "https://notary-artifacts-prod.s3.amazonaws.com:8443/x?X-Amz-Signature=SECRETSIG",
            "https://17.0.0.1/x?X-Amz-Signature=SECRETSIG",
            "https://user:pw@logs.apple.com/x?X-Amz-Signature=SECRETSIG",
            "https://logs.apple.com/x?X-Amz-Signature=SECRETSIG#frag",
            "https://evilapple.com/x?X-Amz-Signature=SECRETSIG",
            "https://apple.com.evil.test/x?X-Amz-Signature=SECRETSIG",
            "http://127.0.0.1:9/x?X-Amz-Signature=SECRETSIG",
            "not a url SECRETSIG",
        ] {
            let err = validate_developer_log_url(bad, false)
                .unwrap_err()
                .to_string();
            assert!(!err.contains("SECRETSIG"), "{bad}: {err}");
        }
        assert!(validate_developer_log_url("http://127.0.0.1:9/x", true).is_ok());
        assert!(validate_developer_log_url("http://10.0.0.1/x", true).is_err());
    }

    #[test]
    fn parses_null_issues_log() {
        let raw = br#"{"logFormatVersion":1,"jobId":"j","status":"Invalid","statusSummary":"Team is not yet configured for notarization","statusCode":7000,"issues":null,"ticketContents":null}"#;
        let s = summarize_log(raw).unwrap();
        assert_eq!(s.status_code, Some(7000));
        assert_eq!(s.issue_count, 0);
        assert!(!s.log_truncated);
        assert_eq!(s.log["statusCode"], 7000);
        assert!(s.issues.is_empty());
    }

    #[test]
    fn compacts_large_logs_and_caps_issues() {
        let issues: Vec<Value> = (0..30)
            .map(|i| json!({"severity":"error","message":"m".repeat(600),"path":format!("p{i}")}))
            .collect();
        let tickets: Vec<Value> = (0..3000)
            .map(|i| json!({"path":format!("Contents/MacOS/bin{i}"),"cdhash":"a".repeat(80)}))
            .collect();
        let raw = serde_json::to_vec(
            &json!({"status":"Invalid","statusCode":4000,"issues":issues,"ticketContents":tickets}),
        )
        .unwrap();
        assert!(raw.len() > MAX_INLINE_LOG_BYTES);
        let s = summarize_log(&raw).unwrap();
        assert!(s.log_truncated);
        assert_eq!(s.issue_count, 30);
        assert!(s.issues_truncated);
        assert_eq!(s.issues.len(), MAX_PREVIEW_ISSUES);
        assert!(s.issues[0]["message"].as_str().unwrap().chars().count() <= MAX_ISSUE_STRING + 1);
        assert_eq!(s.log["ticketContentsCount"], 3000);
        assert!(s.log.get("ticketContents").is_none());
        assert!(summarize_log(b"nope").is_err());
    }

    #[test]
    fn echoed_secrets_are_redacted_from_logs() {
        let leak = "https://notary-artifacts-prod.s3.amazonaws.com/x?X-Amz-Signature=SENTINELSIG&X-Amz-Security-Token=SENTINELSTS";
        let small = json!({"status":"Invalid","statusSummary":format!("see {leak}"),
            "issues":[{"message":format!("fetch {leak}"),"authorization":"Bearer SENTINELJWT"}],
            "ticketContents":[{"path":leak}]});
        let mut big = small.clone();
        big["padding"] = json!("p".repeat(MAX_INLINE_LOG_BYTES));
        for raw in [small, big] {
            let s = summarize_log(&serde_json::to_vec(&raw).unwrap()).unwrap();
            let fields = Value::Object(s.summary_fields()).to_string();
            let wire = format!("{fields}{}{:?}", s.log, s.status_summary);
            for secret in ["SENTINELSIG", "SENTINELSTS", "SENTINELJWT"] {
                assert!(!wire.contains(secret), "{secret}: {wire}");
            }
            assert!(wire.contains(super::super::redact::URL_MARK));
        }
    }
}
