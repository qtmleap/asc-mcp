//! Extra arguments on existing tools. The legacy request is still compiled by
//! `api_tools::prepare_request` wherever possible; only the new fields are added.
use super::{args, descriptors::CATEGORIES, descriptors::text};
use crate::{api_tools, catalog, client::ApiClient};
use anyhow::{Context, Result, bail, ensure};
use chrono::DateTime;
use serde_json::{Map, Value, json};

const BACKGROUND: &str = "background_asset_version_id";

/// The arguments this module adds to an existing tool.
fn additions(name: &str) -> Option<Map<String, Value>> {
    let date = || json!({"type": "string", "maxLength": 64, "description": "RFC 3339 date-time with offset, e.g. 2027-01-15T09:00:00+09:00. Only valid with release type SCHEDULED."});
    let apps = || json!({"type": "array", "minItems": 1, "maxItems": 200, "items": text("App ID."), "description": "Restrict access to exactly these apps. Sends allAppsVisible=false and replaces any previous list."});
    let mut fields = Map::new();
    match name {
        "create_app_store_version" => {
            fields.insert("earliest_release_date".into(), date());
        }
        "update_app_store_version" => {
            fields.insert("earliest_release_date".into(), date());
            fields.insert(
                "uses_idfa".into(),
                json!({"type": "boolean", "description": "usesIdfa (deprecated by Apple)."}),
            );
        }
        "update_app_info_categories" => {
            for (argument, relationship) in CATEGORIES {
                if argument.contains("subcategory") {
                    fields.insert(
                        (*argument).into(),
                        text(&format!("appCategories ID for {relationship}.")),
                    );
                }
            }
        }
        "add_review_submission_item" => {
            fields.insert(
                BACKGROUND.into(),
                text("A background asset version ID to attach."),
            );
        }
        "update_user" | "create_user_invitation" => {
            fields.insert("visible_app_ids".into(), apps());
        }
        _ => return None,
    }
    Some(fields)
}

pub fn enhance(tools: &mut [Value]) {
    for tool in tools {
        let Some(name) = tool["name"].as_str().map(str::to_owned) else {
            continue;
        };
        let Some(fields) = additions(&name) else {
            continue;
        };
        if let Some(properties) = tool["inputSchema"]["properties"].as_object_mut() {
            properties.extend(fields);
        }
        if name == "add_review_submission_item"
            && let Some(description) = tool["description"].as_str()
            && !description.contains(BACKGROUND)
        {
            tool["description"] = json!(format!(
                "{description} background_asset_version_id attaches a background asset version and counts as that one resource."
            ));
        }
    }
}

pub async fn handle(client: &ApiClient, name: &str, args: &Value) -> Result<Option<Value>> {
    let Some(fields) = additions(name) else {
        return Ok(None);
    };
    if name == "update_app_store_version" && args::present(args, "build_id").is_some() {
        bail!("build_id is not accepted here; use set_app_store_version_build");
    }
    if !fields.keys().any(|key| args::present(args, key).is_some()) {
        return Ok(None);
    }
    let legacy = &catalog::find(name).context("legacy tool")?["inputSchema"];
    let mut base = args
        .as_object()
        .context("arguments must be an object")?
        .clone();
    let mut extra = Map::new();
    for key in fields.keys() {
        if let Some(value) = base.remove(key) {
            extra.insert(key.clone(), value);
        }
    }
    // The legacy path tolerates unknown keys; do not extend that to new calls.
    if let Some(key) = base
        .keys()
        .find(|key| legacy["properties"].get(key.as_str()).is_none())
    {
        bail!("unknown argument: {key}");
    }
    let extra = Value::Object(extra);
    args::check(&json!({"properties": fields}), &extra)?;
    let base = Value::Object(base);
    if name == "add_review_submission_item" {
        return add_background_item(client, &base, &extra).await.map(Some);
    }
    let mut request = api_tools::prepare_request(name, &base)?;
    let data = &mut request.body.as_mut().context("request body")?["data"];
    match name {
        "create_app_store_version" | "update_app_store_version" => {
            release_fields(name, &base, &extra, data)?
        }
        "update_app_info_categories" => {
            for (argument, relationship) in CATEGORIES {
                if let Some(value) = args::present(&extra, argument) {
                    data["relationships"][*relationship] =
                        args::to_one("appCategories", value, argument)?;
                }
            }
        }
        _ => {
            ensure!(
                base["all_apps_visible"] != true,
                "all_apps_visible=true conflicts with visible_app_ids"
            );
            let apps = args::linkages("apps", &extra["visible_app_ids"], "visible_app_ids")?;
            data["relationships"]["visibleApps"] = json!({"data": apps});
            // Sent explicitly: the legacy invitation recipe omits `false`.
            data["attributes"]["allAppsVisible"] = json!(false);
        }
    }
    client
        .request(&request.method, &request.path, request.query, request.body)
        .await
        .map(Some)
}

fn release_fields(name: &str, base: &Value, extra: &Value, data: &mut Value) -> Result<()> {
    if let Some(value) = args::present(extra, "earliest_release_date") {
        let text = value.as_str().unwrap_or_default();
        DateTime::parse_from_rfc3339(text)
            .ok()
            .context("earliest_release_date must be an RFC 3339 date-time with offset")?;
        let release_type = base["release_type"].as_str().filter(|s| !s.is_empty());
        if name == "create_app_store_version" {
            ensure!(
                release_type == Some("SCHEDULED"),
                "earliest_release_date requires release_type SCHEDULED"
            );
        } else {
            ensure!(
                release_type.is_none_or(|kind| kind == "SCHEDULED"),
                "earliest_release_date conflicts with a release_type other than SCHEDULED"
            );
        }
        data["attributes"]["earliestReleaseDate"] = value.clone();
    }
    if let Some(value) = args::present(extra, "uses_idfa") {
        data["attributes"]["usesIdfa"] = value.clone();
    }
    Ok(())
}

/// The legacy "exactly one resource" rule cannot see the new argument, so this
/// request is built here.
async fn add_background_item(client: &ApiClient, base: &Value, extra: &Value) -> Result<Value> {
    catalog::validate("add_review_submission_item", base)?;
    let other = base
        .as_object()
        .context("arguments")?
        .iter()
        .any(|(k, v)| k != "review_submission_id" && !v.is_null() && v.as_str() != Some(""));
    ensure!(
        !other,
        "exactly one review submission item resource is required"
    );
    let body = json!({"data": {
        "type": "reviewSubmissionItems",
        "relationships": {
            "reviewSubmission": args::to_one("reviewSubmissions", &base["review_submission_id"], "review_submission_id")?,
            "backgroundAssetVersion": args::to_one("backgroundAssetVersions", &extra[BACKGROUND], BACKGROUND)?
        }
    }});
    client
        .request("POST", "/v1/reviewSubmissionItems", Vec::new(), Some(body))
        .await
}
