//! Typed Apple Notary API v2 calls (`/notary/v2/submissions...`).
use super::{args::validate_submission_id, sigv4::StsCredentials};
use crate::client::{ApiClient, NotaryHttpResponse};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const MAX_ERROR_PARSE: usize = 16 * 1024;

fn zeroizing<'de, D: Deserializer<'de>>(d: D) -> Result<Zeroizing<String>, D::Error> {
    String::deserialize(d).map(Zeroizing::new)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewSubmissionAttributes {
    aws_access_key_id: String,
    #[serde(deserialize_with = "zeroizing")]
    aws_secret_access_key: Zeroizing<String>,
    #[serde(deserialize_with = "zeroizing")]
    aws_session_token: Zeroizing<String>,
    bucket: String,
    object: String,
}

#[derive(Deserialize)]
struct NewSubmissionData {
    attributes: NewSubmissionAttributes,
}

#[derive(Deserialize)]
struct NewSubmissionEnvelope {
    data: NewSubmissionData,
}

/// Only `data.id`, decoded first so a malformed credential block still
/// reports the created submission.
#[derive(Deserialize)]
struct IdOnlyData {
    id: String,
}

#[derive(Deserialize)]
struct IdOnlyEnvelope {
    data: IdOnlyData,
}

/// Result of `POST /notary/v2/submissions`.
pub struct NewSubmission {
    pub id: String,
    pub creds: StsCredentials,
    pub bucket: String,
    pub object: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubmissionAttributes {
    created_date: Option<String>,
    name: Option<String>,
    status: Option<String>,
}

#[derive(Deserialize)]
struct SubmissionData {
    id: String,
    #[serde(default)]
    attributes: SubmissionAttributes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotaryStatusClass {
    InProgress,
    Accepted,
    Invalid,
    Rejected,
    Unknown,
}

impl NotaryStatusClass {
    pub fn classify(status: Option<&str>) -> Self {
        match status {
            Some("In Progress") => Self::InProgress,
            Some("Accepted") => Self::Accepted,
            Some("Invalid") => Self::Invalid,
            Some("Rejected") => Self::Rejected,
            _ => Self::Unknown,
        }
    }
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Accepted | Self::Invalid | Self::Rejected)
    }
}

/// One submission as returned by the status/list endpoints.
#[derive(Clone, Debug, Serialize)]
pub struct SubmissionInfo {
    pub submission_id: String,
    pub name: Option<String>,
    pub status: Option<String>,
    pub created_date: Option<String>,
    pub is_terminal: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unknown_status: bool,
}

impl SubmissionInfo {
    fn from_data(data: SubmissionData) -> Result<Self> {
        let class = NotaryStatusClass::classify(data.attributes.status.as_deref());
        Ok(Self {
            submission_id: validate_submission_id(&data.id)
                .map_err(|_| anyhow!("Apple Notary API returned an invalid submission id"))?,
            name: data.attributes.name,
            status: data.attributes.status,
            created_date: data.attributes.created_date,
            is_terminal: class.is_terminal(),
            unknown_status: class == NotaryStatusClass::Unknown,
        })
    }
    pub fn class(&self) -> NotaryStatusClass {
        NotaryStatusClass::classify(self.status.as_deref())
    }
}

/// Bails when the monotonic deadline has passed; otherwise returns what is left.
pub fn remaining_budget(deadline: Instant, stage: &str) -> Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        bail!("{stage} exceeded its time budget")
    }
    Ok(left)
}

/// Removes control characters and caps length for error text from Apple.
pub fn sanitize(text: &str, max: usize) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max)
        .collect::<String>()
        .trim()
        .to_string()
}

/// `HTTP <status>` plus a sanitized JSON:API `errors[0]` code/detail.
pub fn api_error(resp: &NotaryHttpResponse) -> anyhow::Error {
    let status = resp.status;
    let detail = (resp.body.len() <= MAX_ERROR_PARSE)
        .then(|| serde_json::from_slice::<Value>(&resp.body).ok())
        .flatten()
        .and_then(|v| {
            let e = v.get("errors")?.get(0)?;
            let code = e.get("code").and_then(Value::as_str).unwrap_or("");
            let detail = e
                .get("detail")
                .or_else(|| e.get("title"))
                .and_then(Value::as_str)
                .unwrap_or("");
            Some(super::redact::redact(&format!("{code}: {detail}"), 240))
        });
    match detail {
        Some(d) if !d.is_empty() && d != ":" => {
            anyhow!("Apple Notary API returned HTTP {status} ({d})")
        }
        _ => anyhow!("Apple Notary API returned HTTP {status}"),
    }
}

fn ok(resp: NotaryHttpResponse) -> Result<NotaryHttpResponse> {
    if !(200..300).contains(&resp.status) {
        return Err(api_error(&resp));
    }
    Ok(resp)
}

pub async fn create_submission(
    client: &ApiClient,
    name: &str,
    sha256_hex: &str,
    timeout: Duration,
) -> Result<NewSubmission> {
    let body = json!({"submissionName": name, "sha256": sha256_hex});
    let resp = ok(client
        .notary_raw_request(
            "POST",
            "/notary/v2/submissions",
            &[],
            Some(&body),
            Some(timeout),
        )
        .await?)?;
    parse_new_submission(&resp.body)
}

fn parse_new_submission(body: &[u8]) -> Result<NewSubmission> {
    let unexpected = "Apple Notary API returned an unexpected submission response";
    let id_env: IdOnlyEnvelope =
        serde_json::from_slice(body).map_err(|_| anyhow!("{unexpected}"))?;
    let id = validate_submission_id(&id_env.data.id)
        .map_err(|_| anyhow!("Apple Notary API returned an invalid submission id"))?;
    let env: NewSubmissionEnvelope = serde_json::from_slice(body).map_err(|_| {
        anyhow!(
            "notarization submission {id} was created, but Apple returned unusable upload credentials ({unexpected}); check get_notarization_status for {id} before re-submitting"
        )
    })?;
    let attrs = env.data.attributes;
    Ok(NewSubmission {
        id,
        creds: StsCredentials {
            access_key_id: attrs.aws_access_key_id,
            secret_access_key: attrs.aws_secret_access_key,
            session_token: attrs.aws_session_token,
        },
        bucket: attrs.bucket,
        object: attrs.object,
    })
}

fn status_request(
    client: &ApiClient,
    id: &str,
    timeout: Duration,
) -> impl Future<Output = Result<NotaryHttpResponse>> {
    let path = format!("/notary/v2/submissions/{id}");
    async move {
        client
            .notary_raw_request("GET", &path, &[], None, Some(timeout))
            .await
    }
}

/// Parses a status response and requires it to describe `requested`.
fn parse_submission(resp: NotaryHttpResponse, requested: &str) -> Result<SubmissionInfo> {
    let resp = ok(resp)?;
    #[derive(Deserialize)]
    struct Env {
        data: SubmissionData,
    }
    let env: Env = serde_json::from_slice(&resp.body)
        .map_err(|_| anyhow!("Apple Notary API returned an unexpected status response"))?;
    let info = SubmissionInfo::from_data(env.data)?;
    let requested = validate_submission_id(requested)?;
    if info.submission_id != requested {
        bail!(
            "Apple Notary API returned submission {} for requested submission {requested}",
            info.submission_id
        )
    }
    Ok(info)
}

pub async fn get_submission(
    client: &ApiClient,
    id: &str,
    timeout: Duration,
) -> Result<SubmissionInfo> {
    parse_submission(status_request(client, id, timeout).await?, id)
}

/// Apple returns at most the 100 most recent submissions; an empty team
/// history is reported as HTTP 404.
pub async fn list_submissions(
    client: &ApiClient,
    timeout: Duration,
) -> Result<Vec<SubmissionInfo>> {
    let resp = client
        .notary_raw_request("GET", "/notary/v2/submissions", &[], None, Some(timeout))
        .await?;
    if resp.status == 404 {
        return Ok(Vec::new());
    }
    let resp = ok(resp)?;
    #[derive(Deserialize)]
    struct Env {
        #[serde(default)]
        data: Vec<SubmissionData>,
    }
    let env: Env = serde_json::from_slice(&resp.body)
        .map_err(|_| anyhow!("Apple Notary API returned an unexpected list response"))?;
    env.data
        .into_iter()
        .map(SubmissionInfo::from_data)
        .collect()
}

/// Presigned developer log URL (treated as a secret; never returned to clients).
pub async fn get_log_url(
    client: &ApiClient,
    id: &str,
    timeout: Duration,
) -> Result<Zeroizing<String>> {
    let path = format!("/notary/v2/submissions/{id}/logs");
    let resp = ok(client
        .notary_raw_request("GET", &path, &[], None, Some(timeout))
        .await?)?;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Attrs {
        #[serde(deserialize_with = "zeroizing")]
        developer_log_url: Zeroizing<String>,
    }
    #[derive(Deserialize)]
    struct Data {
        attributes: Attrs,
    }
    #[derive(Deserialize)]
    struct Env {
        data: Data,
    }
    let env: Env = serde_json::from_slice(&resp.body)
        .map_err(|_| anyhow!("Apple Notary API log response has no developer log URL"))?;
    Ok(env.data.attributes.developer_log_url)
}

pub enum PollOutcome {
    /// Terminal (`Accepted` / `Invalid` / `Rejected`) or unrecognized status.
    Finished(SubmissionInfo),
    TimedOut(Option<SubmissionInfo>),
}

pub struct PollResult {
    pub outcome: PollOutcome,
    pub polls: u32,
    pub last_error: Option<String>,
}

/// Polls until a terminal or unrecognized status, or until `deadline`.
/// Transient failures (transport, 429, 5xx) keep polling; other HTTP errors stop.
pub async fn poll_until_complete(
    client: &ApiClient,
    id: &str,
    interval: Duration,
    deadline: Instant,
) -> Result<PollResult> {
    let mut polls = 0u32;
    let mut last = None;
    let mut last_error = None;
    loop {
        let Ok(left) = remaining_budget(deadline, "notarization polling") else {
            break;
        };
        polls += 1;
        let response = status_request(client, id, left.min(Duration::from_secs(30))).await;
        match response {
            Ok(resp) if resp.status == 429 || resp.status >= 500 => {
                last_error = Some(api_error(&resp).to_string());
            }
            Ok(resp) => {
                let info = parse_submission(resp, id)?;
                if info.is_terminal || info.unknown_status {
                    return Ok(PollResult {
                        outcome: PollOutcome::Finished(info),
                        polls,
                        last_error: None,
                    });
                }
                last_error = None;
                last = Some(info);
            }
            Err(e) => last_error = Some(e.to_string()),
        }
        let wait = interval.min(deadline.saturating_duration_since(Instant::now()));
        if wait.is_zero() {
            break;
        }
        tokio::time::sleep(wait).await;
    }
    Ok(PollResult {
        outcome: PollOutcome::TimedOut(last),
        polls,
        last_error,
    })
}

#[cfg(test)]
#[path = "api_tests.rs"]
mod tests;
