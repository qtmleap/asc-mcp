//! `submit_notarization` orchestration: hash, create submission, upload to S3,
//! then either read the status once or poll to completion.
use super::{
    POST_LOG_BUDGET, POST_STATUS_BUDGET, PREPARE_BUDGET, UPLOAD_BUDGET,
    api::{self, PollOutcome, SubmissionInfo},
    args::{self, SubmitPlan},
    files::{Denylist, OpenedArtifact, open_artifact},
    multipart::ABORT_TIMEOUT,
    policy::LocalFilePolicy,
    s3::{S3Session, S3Target, S3UploadConfig, UploadFailure, upload_artifact},
};
use crate::client::ApiClient;
use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value, json};
use std::time::{Duration, Instant};

/// Tunables for tests; production uses [`SubmitConfig::default`].
#[derive(Clone, Debug, Default)]
pub struct SubmitConfig {
    pub upload: S3UploadConfig,
    /// Overrides `poll_interval_seconds` (lets tests poll every few ms).
    pub poll_interval: Option<Duration>,
    /// Overrides `timeout_seconds` for the polling phase.
    pub poll_timeout: Option<Duration>,
}

/// Test hook: runs `submit_notarization` with explicit policy and tunables.
#[doc(hidden)]
pub async fn submit_notarization_with_config(
    client: &ApiClient,
    args: &Value,
    policy: &LocalFilePolicy,
    config: &SubmitConfig,
) -> Result<Value> {
    run(client, args::submit(args)?, policy, config).await
}

async fn open(policy: &LocalFilePolicy, path: &str, deadline: Instant) -> Result<OpenedArtifact> {
    let policy = policy.clone();
    let path = path.to_string();
    let task =
        tokio::task::spawn_blocking(move || open_artifact(&policy, &path, &Denylist::from_env()));
    let left = api::remaining_budget(deadline, "artifact hashing")?;
    match tokio::time::timeout(left, task).await {
        Ok(joined) => joined.map_err(|_| anyhow!("artifact hashing failed"))?,
        Err(_) => bail!("artifact hashing exceeded its time budget"),
    }
}

pub(crate) async fn run(
    client: &ApiClient,
    plan: SubmitPlan,
    policy: &LocalFilePolicy,
    config: &SubmitConfig,
) -> Result<Value> {
    let start = Instant::now();
    policy.ensure_enabled()?;
    let prepare_deadline = start + PREPARE_BUDGET;
    let artifact = open(policy, &plan.file_path, prepare_deadline).await?;
    let name = plan
        .submission_name
        .clone()
        .unwrap_or_else(|| artifact.file_name.clone());
    args::validate_submission_name(&name)?;
    let left = api::remaining_budget(prepare_deadline, "notarization submission")?;
    let created = api::create_submission(client, &name, &artifact.sha256_hex, left).await?;
    let id = created.id.clone();
    let target = S3Target {
        bucket: created.bucket,
        object: created.object,
        endpoint: client.s3_endpoint().cloned(),
    };
    let upload_deadline = start + PREPARE_BUDGET + UPLOAD_BUDGET;
    let receipt = match S3Session::new(created.creds, target) {
        Ok(session) => {
            // Safety net: the upload enforces `upload_deadline` itself (and then
            // awaits a bounded multipart abort); this outer bound guarantees the
            // submission_id is reported before the dispatch timeout.
            let grace = ABORT_TIMEOUT + Duration::from_secs(5);
            let upload = upload_artifact(&session, &artifact, &config.upload, upload_deadline);
            match tokio::time::timeout_at((upload_deadline + grace).into(), upload).await {
                Ok(result) => result,
                Err(_) => Err(UploadFailure::Ambiguous {
                    reason: "S3 upload exceeded its time budget; any multipart upload is aborted in the background".into(),
                }),
            }
        }
        Err(e) => Err(UploadFailure::Confirmed {
            reason: e.to_string(),
            multipart_aborted: false,
        }),
    };
    let receipt = receipt.map_err(|failure| upload_error(&id, failure))?;
    let mut out = Map::new();
    out.insert("submission_id".into(), json!(id));
    out.insert("sha256".into(), json!(artifact.sha256_hex));
    out.insert("bytes".into(), json!(artifact.expected_size));
    out.insert("upload_mode".into(), json!(receipt.mode));
    out.insert("parts_uploaded".into(), json!(receipt.parts_uploaded));
    out.insert("waited".into(), json!(plan.wait));
    if !plan.wait {
        let status_deadline = upload_deadline.min(Instant::now()) + POST_STATUS_BUDGET;
        let status = match api::remaining_budget(status_deadline, "status read") {
            Ok(left) => api::get_submission(client, &id, left).await,
            Err(e) => Err(e),
        };
        match status {
            Ok(info) => insert_info(&mut out, &info, &name),
            Err(e) => {
                insert_info(&mut out, &unknown_info(&id, &name), &name);
                out.insert(
                    "status_warning".into(),
                    json!(format!(
                        "S3 upload completed for submission {id}, but initial status read failed: {e}"
                    )),
                );
            }
        }
        return Ok(Value::Object(out));
    }
    let poll_timeout = config
        .poll_timeout
        .unwrap_or(Duration::from_secs(plan.timeout_seconds));
    let interval = config
        .poll_interval
        .unwrap_or(Duration::from_secs(plan.poll_interval_seconds));
    let poll_deadline = Instant::now().min(upload_deadline) + poll_timeout;
    let polled = api::poll_until_complete(client, &id, interval, poll_deadline).await;
    let polled = match polled {
        Ok(p) => p,
        Err(e) => bail!(
            "notarization submission {id} was uploaded, but status polling failed: {e} — check get_notarization_status for {id}"
        ),
    };
    out.insert("polls".into(), json!(polled.polls));
    if let Some(err) = &polled.last_error {
        out.insert("last_poll_error".into(), json!(err));
    }
    match polled.outcome {
        PollOutcome::TimedOut(last) => {
            insert_info(
                &mut out,
                &last.unwrap_or_else(|| unknown_info(&id, &name)),
                &name,
            );
            out.insert("timed_out".into(), json!(true));
            out.insert("message".into(), json!(format!(
                "Polling timed out; notarization continues at Apple. Use get_notarization_status for {id} instead of re-submitting"
            )));
        }
        PollOutcome::Finished(info) => {
            insert_info(&mut out, &info, &name);
            out.insert("timed_out".into(), json!(false));
            if info.unknown_status {
                out.insert(
                    "message".into(),
                    json!(format!(
                        "Apple Notary API returned unrecognized status '{}'; stopped polling",
                        api::sanitize(info.status.as_deref().unwrap_or(""), 64)
                    )),
                );
            } else if matches!(info.status.as_deref(), Some("Invalid" | "Rejected")) {
                let log_deadline = Instant::now() + POST_LOG_BUDGET;
                match super::fetch_log_summary(client, &id, log_deadline).await {
                    Ok(summary) => out.extend(summary.summary_fields()),
                    Err(e) => {
                        out.insert("log_fetch_warning".into(), json!(format!(
                            "developer log not available yet ({e}); use get_notarization_log for {id}"
                        )));
                    }
                }
            }
        }
    }
    Ok(Value::Object(out))
}

fn unknown_info(id: &str, name: &str) -> SubmissionInfo {
    SubmissionInfo {
        submission_id: id.to_string(),
        name: Some(name.to_string()),
        status: None,
        created_date: None,
        is_terminal: false,
        unknown_status: false,
    }
}

/// `name` falls back to the submitted name when Apple omits it.
fn insert_info(out: &mut Map<String, Value>, info: &SubmissionInfo, submitted: &str) {
    out.insert("status".into(), json!(info.status));
    out.insert("is_terminal".into(), json!(info.is_terminal));
    out.insert("created_date".into(), json!(info.created_date));
    out.insert(
        "name".into(),
        json!(info.name.as_deref().unwrap_or(submitted)),
    );
    if info.unknown_status {
        out.insert("unknown_status".into(), json!(true));
    }
}

fn upload_error(id: &str, failure: UploadFailure) -> anyhow::Error {
    match failure {
        UploadFailure::Confirmed {
            reason,
            multipart_aborted,
        } => anyhow!(
            "notarization submission {id} created, but S3 upload failed (outcome=upload_failed, multipart_aborted={multipart_aborted}): {reason}"
        ),
        UploadFailure::Ambiguous { reason } => anyhow!(
            "notarization submission {id} created, but S3 upload outcome is ambiguous (outcome=upload_outcome_ambiguous): {reason} — check get_notarization_status for {id} before re-submitting"
        ),
    }
}
