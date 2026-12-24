//! Storefront release tools: preview sets, screenshot set maintenance, review
//! submission items, app and App Info changes, and extra arguments on existing
//! version, review item and user tools.
use crate::client::ApiClient;
use anyhow::Result;
use serde_json::Value;

#[path = "store/app.rs"]
mod app;
#[path = "store/args.rs"]
mod args;
#[path = "store/descriptors.rs"]
mod descriptors;
#[path = "store/enhance.rs"]
mod enhanced;
#[path = "store/media.rs"]
mod media;

pub fn tools() -> Vec<Value> {
    descriptors::tools()
}

/// Adds the new arguments to existing tool descriptors.
pub fn enhance(tools: &mut [Value]) {
    enhanced::enhance(tools)
}

/// `Ok(None)` for unrelated names, and for existing tools called without any of
/// the arguments added here, so that the legacy handler runs unchanged.
pub async fn handle(client: &ApiClient, name: &str, args: &Value) -> Result<Option<Value>> {
    let Some(tool) = tools().into_iter().find(|t| t["name"] == name) else {
        return enhanced::handle(client, name, args).await;
    };
    args::check(&tool["inputSchema"], args)?;
    let value = match name {
        "create_preview_set" => media::create_preview_set(client, args).await?,
        "reorder_screenshots" => media::reorder_screenshots(client, args).await?,
        "delete_screenshot_set" => media::delete_screenshot_set(client, args).await?,
        "list_review_submission_items" => app::list_items(client, args).await?,
        "update_review_submission_item" => app::update_item(client, args).await?,
        "update_app_info" => app::update_app_info(client, args).await?,
        "update_app" => app::update_app(client, args).await?,
        _ => return Ok(None),
    };
    Ok(Some(value))
}
