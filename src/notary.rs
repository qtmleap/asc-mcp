//! Apple Notary API v2 tools: submit, list, status, developer log and staple.
//!
//! Local-file tools are authorized by [`LocalFilePolicy`]; read-only tools only
//! talk to Apple. Every handler runs against one monotonic deadline anchored at
//! entry, and [`dispatch_timeout_secs`] always exceeds that inner budget so a
//! created `submission_id` is never lost to the outer dispatch timeout.
pub mod api;
pub mod args;
pub mod denylist;
pub mod files;
pub mod logs;
pub mod multipart;
pub mod policy;
pub mod redact;
pub mod s3;
pub mod sigv4;
pub mod staple;
mod staple_target;
pub mod submit;
pub mod tools;
pub mod xml;

pub use files::{Denylist, MAX_NOTARY_FILE_SIZE};
pub use policy::{CanonicalDirs, LocalFilePolicy};
pub use s3::S3UploadConfig;
pub use submit::{SubmitConfig, submit_notarization_with_config};

use crate::client::ApiClient;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub const TOOLS_COUNT: usize = 5;
pub const SUBMIT_NAME: &str = "submit_notarization";
pub const LIST_NAME: &str = "list_notarizations";
pub const STATUS_NAME: &str = "get_notarization_status";
pub const LOG_NAME: &str = "get_notarization_log";
pub const STAPLE_NAME: &str = "staple_notarization";

/// Hashing the artifact and creating the submission.
pub const PREPARE_BUDGET: Duration = Duration::from_secs(120);
/// S3 upload including retries and multipart abort.
pub const UPLOAD_BUDGET: Duration = Duration::from_secs(600);
/// `wait: false` post-upload status read.
pub const POST_STATUS_BUDGET: Duration = Duration::from_secs(10);
/// `wait: true` log summary for `Invalid` / `Rejected`.
pub const POST_LOG_BUDGET: Duration = Duration::from_secs(20);
/// Read-only tools (list / status / log).
pub const READ_BUDGET: Duration = Duration::from_secs(120);
/// Outer-only margin for response formatting and scheduling slack.
pub const OUTER_DISPATCH_MARGIN_SECS: u64 = 60;
pub const APPLE_HISTORY_LIMIT: usize = 100;

pub fn tools() -> Vec<Value> {
    tools::tools()
}

pub fn handles(name: &str) -> bool {
    matches!(
        name,
        SUBMIT_NAME | LIST_NAME | STATUS_NAME | LOG_NAME | STAPLE_NAME
    )
}

/// Inner budget of `submit_notarization` (excluding the outer margin).
pub fn submit_inner_budget(wait: bool, poll_timeout: Duration) -> Duration {
    PREPARE_BUDGET
        + UPLOAD_BUDGET
        + if wait {
            poll_timeout + POST_LOG_BUDGET
        } else {
            POST_STATUS_BUDGET
        }
}

/// Outer `Server::dispatch` timeout; strictly greater than the inner budget.
pub fn dispatch_timeout_secs(name: &str, args: &Value) -> u64 {
    match name {
        SUBMIT_NAME => {
            let wait = args.get("wait").and_then(Value::as_bool).unwrap_or(false);
            let poll = args
                .get("timeout_seconds")
                .and_then(Value::as_u64)
                .unwrap_or(args::DEFAULT_TIMEOUT_SECS)
                .clamp(10, 3600);
            submit_inner_budget(wait, Duration::from_secs(poll)).as_secs()
                + OUTER_DISPATCH_MARGIN_SECS
        }
        // Three 60-second subprocess ceilings plus margin.
        STAPLE_NAME => 210,
        _ => READ_BUDGET.as_secs() + OUTER_DISPATCH_MARGIN_SECS,
    }
}

pub async fn call(client: &ApiClient, name: &str, args: &Value) -> Result<Value> {
    call_with_policy(client, name, args, None).await
}

/// `policy` is the transport policy; when `None` the client's explicit policy
/// or the stdio environment default applies.
pub async fn call_with_policy(
    client: &ApiClient,
    name: &str,
    args: &Value,
    policy: Option<&LocalFilePolicy>,
) -> Result<Value> {
    let resolve = || -> Result<LocalFilePolicy> {
        match policy.or(client.notary_file_policy()) {
            Some(p) => Ok(p.clone()),
            None => LocalFilePolicy::from_env_stdio(),
        }
    };
    match name {
        SUBMIT_NAME => {
            let plan = args::submit(args)?;
            let policy = resolve()?;
            submit::run(client, plan, &policy, &SubmitConfig::default()).await
        }
        STAPLE_NAME => {
            let (path, verify) = args::staple(args)?;
            let policy = resolve()?;
            let outcome = staple::staple(&policy, &path, verify).await?;
            Ok(serde_json::to_value(outcome)?)
        }
        LIST_NAME => list(client, args).await,
        STATUS_NAME => {
            let id = args::submission_id(args)?;
            let info = api::get_submission(client, &id, READ_BUDGET).await?;
            Ok(serde_json::to_value(info)?)
        }
        LOG_NAME => {
            let id = args::submission_id(args)?;
            get_log(client, &id, Instant::now() + READ_BUDGET).await
        }
        _ => bail!("unknown notary tool"),
    }
}

async fn list(client: &ApiClient, args: &Value) -> Result<Value> {
    let filter = args::list(args)?;
    let all = api::list_submissions(client, READ_BUDGET).await?;
    let submissions: Vec<_> = all
        .into_iter()
        .filter(|s| filter.status.is_none() || s.status == filter.status)
        .take(filter.limit.map_or(APPLE_HISTORY_LIMIT, |l| l as usize))
        .collect();
    Ok(json!({
        "count": submissions.len(),
        "submissions": submissions,
        "apple_history_limit": APPLE_HISTORY_LIMIT,
    }))
}

/// Fetches and summarizes the developer log before `deadline`.
pub(crate) async fn fetch_log_summary(
    client: &ApiClient,
    id: &str,
    deadline: Instant,
) -> Result<logs::LogSummary> {
    let left = api::remaining_budget(deadline, "developer log retrieval")?;
    let raw_url = api::get_log_url(client, id, left).await?;
    let url = logs::validate_developer_log_url(&raw_url, client.is_offline_test())?;
    drop(raw_url);
    let left = api::remaining_budget(deadline, "developer log retrieval")?;
    let bytes = logs::fetch_log(&url, left).await?;
    logs::summarize_log(&bytes)
}

async fn get_log(client: &ApiClient, id: &str, deadline: Instant) -> Result<Value> {
    let summary = fetch_log_summary(client, id, deadline).await?;
    let mut out = summary.summary_fields();
    out.insert("submission_id".into(), json!(id));
    out.insert("status".into(), json!(summary.status));
    out.insert("log_truncated".into(), json!(summary.log_truncated));
    out.insert("raw_log_bytes".into(), json!(summary.raw_log_bytes));
    out.insert("log".into(), summary.log);
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_timeouts_exceed_inner_budgets() {
        let no_wait = dispatch_timeout_secs(SUBMIT_NAME, &json!({}));
        assert!(no_wait > submit_inner_budget(false, Duration::ZERO).as_secs());
        let wait = dispatch_timeout_secs(SUBMIT_NAME, &json!({"wait":true,"timeout_seconds":3600}));
        assert_eq!(
            wait,
            submit_inner_budget(true, Duration::from_secs(3600)).as_secs() + 60
        );
        let clamped =
            dispatch_timeout_secs(SUBMIT_NAME, &json!({"wait":true,"timeout_seconds":99999}));
        assert_eq!(clamped, wait);
        assert!(dispatch_timeout_secs(LIST_NAME, &json!({})) > READ_BUDGET.as_secs());
        assert_eq!(dispatch_timeout_secs(STAPLE_NAME, &json!({})), 210);
        assert!(handles(LOG_NAME) && !handles("list_apps"));
    }
}
