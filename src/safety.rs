//! Preview and confirmation for writes that reach customers, testers, team
//! members or App Review.
//!
//! A guarded tool called without `dry_run: false` never writes. It reads the
//! current state with GET requests and returns the resolved target, the
//! proposed change, the exact requests and a single-use token. The write needs
//! that token, unchanged arguments and unchanged remote state. A token proves
//! that a preview was made. It does not prove that a person approved it.
use crate::client::ApiClient;
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

pub mod annotations;
mod beta;
mod people;
mod plan;
mod pricing;
mod review;
#[cfg(test)]
mod tests;
mod vault;

pub use vault::TOKEN_TTL_SECONDS;

/// Tools that need a preview token before they write.
pub const GUARDED: &[&str] = &[
    "submit_app_for_review",
    "submit_review_submission",
    "create_beta_build_notification",
    "invite_beta_tester",
    "create_customer_review_response",
    "create_user_invitation",
    "create_app_availability",
    "set_app_price_schedule",
];
const CONTROLS: [&str; 2] = ["dry_run", "confirmation_token"];
const HOW: &str = " Two steps: a call without dry_run=false only reads, and returns the target, current state, proposed change, exact requests and a confirmation_token. Repeat the same arguments with dry_run=false and that token to write. The token is single-use, expires after 15 minutes, and is refused if the arguments or the remote state changed. It proves a preview, not human approval.";

pub enum Prepared {
    /// Dispatch the tool with these arguments (safety-only keys removed).
    Proceed(Value),
    /// Answer with this value. Nothing was written.
    Respond(Value),
}

/// Adds the preview arguments and the reviewed `destructiveHint` values.
pub fn enhance(tools: &mut [Value]) {
    for tool in tools {
        let name = tool["name"].as_str().unwrap_or_default().to_owned();
        if let Some(effect) = annotations::effect(&name) {
            tool["annotations"]["destructiveHint"] = json!(effect.destructive());
        }
        if !GUARDED.contains(&name.as_str()) {
            continue;
        }
        if let Some(properties) = tool["inputSchema"]["properties"].as_object_mut() {
            // An owner's own declaration of a control is left alone.
            properties.entry("dry_run").or_insert_with(|| json!({"type":"boolean","default":true,"description":"true (default) previews without writing. false writes and requires confirmation_token."}));
            properties.entry("confirmation_token").or_insert_with(|| json!({"type":"string","minLength":64,"maxLength":64,"description":"Token from the preview of these exact arguments. Only with dry_run=false."}));
        }
        let description = tool["description"].as_str().unwrap_or_default();
        if !description.ends_with(HOW) {
            tool["description"] = json!(format!("{description}{HOW}"));
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// Runs before dispatch. Tools outside [`GUARDED`] pass through unchanged.
pub async fn prepare(client: Option<&ApiClient>, name: &str, args: &Value) -> Result<Prepared> {
    prepare_with(client, name, args, vault::shared(), &now).await
}

async fn prepare_with(
    client: Option<&ApiClient>,
    name: &str,
    args: &Value,
    vault: &vault::Vault,
    clock: &(dyn Fn() -> u64 + Sync),
) -> Result<Prepared> {
    if !GUARDED.contains(&name) {
        return Ok(Prepared::Proceed(args.clone()));
    }
    let mut clean = args
        .as_object()
        .ok_or_else(|| anyhow!("arguments must be an object"))?
        .clone();
    let [dry_run, token] = CONTROLS.map(|key| clean.remove(key).filter(|v| !v.is_null()));
    clean.retain(|_, value| !value.is_null());
    let clean = Value::Object(clean);
    let dry_run = match dry_run {
        None => true,
        Some(Value::Bool(value)) => value,
        Some(_) => bail!("dry_run must be a boolean"),
    };
    let token = match token {
        None => None,
        Some(Value::String(value)) if vault::well_formed(&value) => Some(value),
        Some(_) => bail!("confirmation_token must be the 64-character token from a preview"),
    };
    let token = match (dry_run, token) {
        (true, None) => None,
        (false, Some(token)) => Some(token),
        (true, Some(_)) => bail!(
            "confirmation_token needs dry_run=false; nothing was sent. Omit the token to preview again"
        ),
        (false, None) => bail!(
            "{name} needs a confirmation_token; nothing was sent. Call it without dry_run to preview first"
        ),
    };
    let client = client.ok_or_else(|| anyhow!("public API credentials are not configured"))?;
    let binding = vault::fingerprint(&json!([name, clean]));
    if let Some(token) = &token {
        // Refuse a bad token before any request.
        vault.check(token, &binding, clock())?;
    }
    let plan = plan::build(client, name, &clean).await?;
    let state = plan.fingerprint();
    match token {
        Some(token) => {
            // Removing the entry under the lock lets only one caller proceed.
            vault.redeem(&token, &binding, &state, clock())?;
            Ok(Prepared::Proceed(clean))
        }
        None => {
            let (token, expires_at) = vault.issue(binding, state, clock())?;
            Ok(Prepared::Respond(plan.preview(name, &token, expires_at)))
        }
    }
}
