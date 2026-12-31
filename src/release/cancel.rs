//! Two-step cancellation of an approved version that waits for a manual
//! release. It shares the argument and version checks with the release tool,
//! but keeps its own receipts and tokens.
use super::{Args, TOKEN_TTL_SECONDS, new_token, now, remote as version, token_hash};
use crate::client::ApiClient;
use anyhow::{Result, anyhow, bail};
use remote::ACCEPTED;
use serde_json::{Value, json};
use state::{Outcome, Receipt, Store};
use std::path::Path;
use version::Observation;

mod remote;
mod state;
pub(super) use state::Target;

pub const NAME: &str = "cancel_app_store_version_release";
const CANCELLED: &str = "DEVELOPER_REJECTED";
const WARNING: &str = "Cancelling gives up the App Review approval: the version goes back to DEVELOPER_REJECTED and needs a new review submission before it can be released. The confirmation token proves a preview, not human approval.";

pub fn tool() -> Value {
    // Same target arguments as the release tool.
    let input = super::tool()["inputSchema"].take();
    json!({
        "name": NAME,
        "title": "Cancel manually held App Store version release",
        "description": "Two-step cancellation (Developer Reject) of one approved iOS, macOS, tvOS or visionOS App Store version in PENDING_DEVELOPER_RELEASE with manual release. The App Review approval is lost: the version goes back to DEVELOPER_REJECTED, so another build can be attached and submitted for a new review. Call with dry_run=true (default) to validate the exact target and obtain a single-use confirmation_token valid for 15 minutes, then call with dry_run=false and that token. At most one request is sent per approved build; an unknown outcome blocks another attempt. The token proves a preview, not human approval. To withdraw a version still in review use cancel_review_submission.",
        "inputSchema": input,
        "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": true}
    })
}

/// Checks the version like a release would, then resolves its submission.
fn resolve(body: &Value, expected: &super::Target) -> Result<Target> {
    version::validate(body, expected)?;
    Ok(Target {
        app_id: expected.app_id.clone(),
        version_id: expected.version_id.clone(),
        expected_version_string: expected.expected_version_string.clone(),
        expected_build_id: expected.expected_build_id.clone(),
        submission_id: remote::submission_id(body)?,
        platform: version::text(&body["data"]["attributes"], "platform")
            .unwrap_or_default()
            .to_string(),
    })
}

fn observe(value: &mut Value, observation: Observation) {
    match observation {
        Ok(state) => value["observed_state"] = json!(state),
        Err(reason) => {
            value["observed_state"] = Value::Null;
            value["observation_error"] = json!(reason);
        }
    }
}

fn recorded(receipt: &Receipt) -> Value {
    let last = receipt.outcome.as_ref().map_or_else(
        || json!({"status": "outcome_unknown"}),
        |outcome| json!(outcome),
    );
    json!({
        "status": "release_cancel_attempt_recorded",
        "target": receipt.target,
        "last_outcome": last,
        "automatic_retry": false,
        "message": "A cancellation was already attempted for this approved build. No further request will be sent for it by this tool; inspect App Store Connect for the real state.",
    })
}

fn unknown(reason: &str) -> Value {
    json!({
        "status": "outcome_unknown",
        "reason": reason,
        "automatic_retry": false,
        "message": "The cancellation outcome is unknown. Do not retry automatically; read the version state (for example with dry_run=true) before any manual action.",
    })
}

async fn preview(client: &ApiClient, store: &Store, expected: &super::Target) -> Result<Value> {
    // Receipts are kept per build, so a build approved later starts afresh.
    let attempt = store.load()?.filter(|receipt| receipt.attempted);
    let body = remote::fetch(client, &expected.version_id).await;
    if let Some(receipt) = attempt {
        let mut value = recorded(&receipt);
        observe(&mut value, version::observation(body, &expected.version_id));
        return Ok(value);
    }
    let target = resolve(&body?, expected)?;
    let token = new_token();
    let issued_at = now();
    let receipt = Receipt {
        schema: 1,
        target,
        token_sha256: token_hash(&token),
        issued_at,
        expires_at: issued_at + TOKEN_TTL_SECONDS,
        attempted: false,
        outcome: None,
    };
    store.save(&receipt)?;
    Ok(json!({
        "status": "prepared",
        "write_performed": false,
        "target": receipt.target,
        "observed_state": version::PENDING,
        "proposed_change": {"from": version::PENDING, "to": CANCELLED, "app_review_approval_lost": true},
        "requests": [{"method": "DELETE", "path": remote::path(&receipt.target.submission_id)?}],
        "confirmation_token": token,
        "expires_at": receipt.expires_at,
        "human_approval_attested": false,
        "warning": WARNING,
    }))
}

async fn confirm(
    client: &ApiClient,
    store: &Store,
    expected: &super::Target,
    token: &str,
) -> Result<Value> {
    let mut receipt = store
        .load()?
        .ok_or_else(|| anyhow!("cancel_release_not_prepared"))?;
    if receipt.attempted {
        return Ok(recorded(&receipt));
    }
    if !receipt.target.matches(expected) {
        bail!("cancel_release_target_mismatch");
    }
    if receipt.token_sha256 != token_hash(token) {
        bail!("cancel_release_token_invalid");
    }
    if now() >= receipt.expires_at {
        bail!("cancel_release_token_expired");
    }
    let body = remote::fetch(client, &expected.version_id).await?;
    if resolve(&body, expected)? != receipt.target {
        bail!("cancel_release_target_changed");
    }
    if now() >= receipt.expires_at {
        bail!("cancel_release_token_expired");
    }
    let path = remote::path(&receipt.target.submission_id)?;
    receipt.attempted = true;
    store.save(&receipt)?;
    let outcome = remote::send(client, &path).await;
    let accepted = outcome.status == ACCEPTED;
    receipt.outcome = Some(outcome.clone());
    if store.save(&receipt).is_err() {
        let mut result = unknown("outcome_not_persisted");
        if accepted {
            result["acceptance_observed"] = json!(true);
        }
        return Ok(result);
    }
    if !accepted {
        let Outcome { reason, .. } = outcome;
        return Ok(unknown(reason.as_deref().unwrap_or("unknown")));
    }
    let mut result = json!({
        "status": ACCEPTED,
        "target": receipt.target,
        "message": "Apple accepted the cancellation. observed_state is the version state read afterwards; if it is not DEVELOPER_REJECTED yet, read the version again. A new review submission is needed to release this version.",
    });
    observe(
        &mut result,
        remote::read_back(client, &expected.version_id).await,
    );
    Ok(result)
}

pub async fn call(client: &ApiClient, root: &Path, args: &Value) -> Result<Value> {
    let Args { target, token } = Args::parse(args)?;
    let store = Store::open(root, &target.version_id, &target.expected_build_id)?;
    // Whatever its outcome, a release of this build may have taken effect.
    if store.attempted::<super::Target>()? {
        bail!("cancel_release_blocked_by_release_attempt");
    }
    match token {
        None => preview(client, &store, &target).await,
        Some(token) => confirm(client, &store, &target, &token).await,
    }
}
