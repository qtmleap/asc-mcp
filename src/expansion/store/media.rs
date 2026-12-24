//! Preview set creation and screenshot set maintenance.
use super::args;
use crate::client::ApiClient;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashSet;

pub async fn create_preview_set(client: &ApiClient, args: &Value) -> Result<Value> {
    let localization = args::to_one(
        "appStoreVersionLocalizations",
        &args["localization_id"],
        "localization_id",
    )?;
    let body = json!({"data": {
        "type": "appPreviewSets",
        "attributes": {"previewType": args["preview_type"]},
        "relationships": {"appStoreVersionLocalization": localization}
    }});
    client
        .request("POST", "/v1/appPreviewSets", Vec::new(), Some(body))
        .await
}

/// Apple replaces the whole relationship, so a partial list could detach
/// screenshots. Read the current members first and require a permutation.
pub async fn reorder_screenshots(client: &ApiClient, args: &Value) -> Result<Value> {
    let set = args::id(&args["screenshot_set_id"], "screenshot_set_id")?;
    let data = args::linkages("appScreenshots", &args["screenshot_ids"], "screenshot_ids")?;
    let path = format!("/v1/appScreenshotSets/{set}/relationships/appScreenshots");
    let current = client
        .request("GET", &path, vec![("limit".into(), "200".into())], None)
        .await?;
    ensure!(
        current["links"]["next"].is_null(),
        "screenshot set has more members than one page; nothing was changed"
    );
    let members = current["data"]
        .as_array()
        .context("screenshot set members are unreadable; nothing was changed")?
        .iter()
        .map(|item| item["id"].as_str())
        .collect::<Option<HashSet<_>>>()
        .context("screenshot set members are unreadable; nothing was changed")?;
    let requested: HashSet<_> = data.iter().filter_map(|item| item["id"].as_str()).collect();
    ensure!(
        requested == members,
        "screenshot_ids must list all {} screenshots currently in the set exactly once; nothing was changed",
        members.len()
    );
    client
        .request("PATCH", &path, Vec::new(), Some(json!({"data": data})))
        .await
}

pub async fn delete_screenshot_set(client: &ApiClient, args: &Value) -> Result<Value> {
    let set = args::id(&args["screenshot_set_id"], "screenshot_set_id")?;
    client
        .request(
            "DELETE",
            &format!("/v1/appScreenshotSets/{set}"),
            Vec::new(),
            None,
        )
        .await
}
