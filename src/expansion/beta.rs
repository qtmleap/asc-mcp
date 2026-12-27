//! TestFlight management through the official App Store Connect API: beta
//! groups, group and build membership, build expiry and export compliance,
//! Beta App Review details, individual testers, usage metrics and recruitment
//! criteria. See `docs/features/beta.md`.
use crate::client::ApiClient;
use anyhow::Result;
use serde_json::Value;

mod args;
mod builds;
mod groups;
mod reads;
mod review;
mod schema;
#[cfg(test)]
mod tests;

pub fn tools() -> Vec<Value> {
    schema::tools()
}

/// Extend existing catalogue descriptors. Must run before any check that
/// rejects arguments missing from a tool's schema.
pub fn enhance(tools: &mut [Value]) {
    schema::enhance(tools);
}

pub async fn handle(client: &ApiClient, name: &str, arguments: &Value) -> Result<Option<Value>> {
    // Existing tool with added arguments: legacy rules for null and unknown keys.
    if name == groups::CREATE {
        return groups::create(client, arguments).await.map(Some);
    }
    let Some(tool) = tools().into_iter().find(|tool| tool["name"] == name) else {
        return Ok(None);
    };
    args::check(&tool["inputSchema"], arguments)?;
    let value = match name {
        "update_beta_group" => groups::update(client, arguments).await?,
        "remove_testers_from_group" | "remove_builds_from_beta_group" => {
            groups::remove(client, name, arguments).await?
        }
        "update_build" => builds::update(client, arguments).await?,
        "set_build_individual_testers" => builds::set_individual(client, arguments).await?,
        "list_build_individual_testers" => builds::list_individual(client, arguments).await?,
        "resend_beta_invitation" => builds::resend_invitation(client, arguments).await?,
        "get_beta_app_review_detail" => review::get(client, arguments).await?,
        "update_beta_app_review_detail" => review::update(client, arguments).await?,
        _ => reads::call(client, name, arguments).await?,
    };
    Ok(Some(value))
}
