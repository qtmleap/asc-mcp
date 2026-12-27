//! Signing and identifier management through the official App Store Connect
//! API: Bundle ID capabilities, certificates, Bundle ID and device updates,
//! Merchant IDs and Pass Type IDs. See `docs/features/signing.md`.
use crate::client::ApiClient;
use anyhow::{Result, ensure};
use serde_json::Value;

mod args;
mod capabilities;
mod certificates;
mod confirm;
mod containers;
mod identifiers;
mod response;
mod schema;
#[cfg(test)]
mod tests;

pub fn tools() -> Vec<Value> {
    schema::tools()
}

pub async fn handle(client: &ApiClient, name: &str, arguments: &Value) -> Result<Option<Value>> {
    let Some(tool) = tools().into_iter().find(|tool| tool["name"] == name) else {
        return Ok(None);
    };
    let input = &tool["inputSchema"];
    args::check(input, arguments, "arguments")?;
    if input["properties"].get("dry_run").is_some() {
        ensure!(
            arguments["dry_run"].as_bool().unwrap_or(true)
                == arguments.get("confirmation_token").is_none(),
            "use dry_run=true without a token, or dry_run=false with confirmation_token"
        );
    }
    let value = match name {
        "list_bundle_id_capabilities"
        | "enable_bundle_id_capability"
        | "update_bundle_id_capability"
        | "disable_bundle_id_capability" => capabilities::call(client, name, arguments).await?,
        "create_certificate" | "get_certificate" | "update_certificate" | "revoke_certificate" => {
            certificates::call(client, name, arguments).await?
        }
        "update_bundle_id" | "delete_bundle_id" | "get_device" | "update_device" => {
            identifiers::call(client, name, arguments).await?
        }
        _ => containers::call(client, name, arguments).await?,
    };
    Ok(Some(value))
}
