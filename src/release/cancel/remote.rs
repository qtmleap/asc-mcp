use super::state::Outcome;
use crate::{
    api_tools::resource_segment,
    client::ApiClient,
    release::{identifier, remote as version},
};
use anyhow::{Result, anyhow, bail};
use serde_json::Value;
use std::time::Duration;

pub const ACCEPTED: &str = "release_cancel_accepted";
const KIND: &str = "appStoreVersionSubmissions";
const INCLUDE: &str = "app,build,appStoreVersionSubmission";
/// Keeps a slow read from discarding the result of an accepted request.
const READ_BACK_BUDGET: Duration = Duration::from_secs(30);

pub async fn fetch(client: &ApiClient, version_id: &str) -> Result<Value> {
    version::fetch_with(client, version_id, INCLUDE).await
}

pub async fn read_back(client: &ApiClient, version_id: &str) -> version::Observation {
    let body = tokio::time::timeout(READ_BACK_BUDGET, fetch(client, version_id))
        .await
        .unwrap_or_else(|_| Err(anyhow!("read_failed")));
    version::observation(body, version_id)
}

/// Apple names the submission in the version's relationship. It usually equals
/// the version ID, but that is not documented, so it is never assumed.
pub fn submission_id(body: &Value) -> Result<String> {
    let missing = || anyhow!("cancel_release_submission_missing");
    let linkage = &body["data"]["relationships"]["appStoreVersionSubmission"]["data"];
    if version::text(linkage, "type") != Some(KIND) {
        bail!(missing());
    }
    let id = version::text(linkage, "id").ok_or_else(missing)?;
    identifier(id).map_err(|_| missing())?;
    Ok(id.to_string())
}

pub fn path(submission_id: &str) -> Result<String> {
    Ok(format!("/v1/{KIND}/{}", resource_segment(submission_id)?))
}

fn unknown(reason: &str) -> Outcome {
    Outcome {
        status: "outcome_unknown".to_string(),
        reason: Some(reason.to_string()),
    }
}

/// Apple documents 204. A 200 also reports a completed deletion; any other
/// success status, such as 202, does not.
pub async fn send(client: &ApiClient, path: &str) -> Outcome {
    match client.raw_request("DELETE", path, Vec::new(), None).await {
        Err(_) => unknown("request_failed_or_rejected"),
        Ok(response) if matches!(response.status, 200 | 204) => Outcome {
            status: ACCEPTED.to_string(),
            reason: None,
        },
        Ok(_) => unknown("unexpected_status"),
    }
}
