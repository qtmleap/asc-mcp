//! Beta group create/update and group-level membership removal.
use super::{args, schema};
use crate::client::ApiClient;
use anyhow::{Result, ensure};
use serde_json::{Value, json};

pub const CREATE: &str = "create_beta_group";

const NEW_FIELDS: &[(&str, &str)] = &[
    ("is_internal_group", "isInternalGroup"),
    ("has_access_to_all_builds", "hasAccessToAllBuilds"),
    ("public_link_limit_enabled", "publicLinkLimitEnabled"),
    ("public_link_limit", "publicLinkLimit"),
];
const UPDATE_FIELDS: &[(&str, &str)] = &[
    ("name", "name"),
    ("public_link_enabled", "publicLinkEnabled"),
    ("public_link_limit_enabled", "publicLinkLimitEnabled"),
    ("public_link_limit", "publicLinkLimit"),
    ("feedback_enabled", "feedbackEnabled"),
    (
        "ios_builds_available_for_apple_silicon_mac",
        "iosBuildsAvailableForAppleSiliconMac",
    ),
    (
        "ios_builds_available_for_apple_vision",
        "iosBuildsAvailableForAppleVision",
    ),
];

/// The legacy request, plus the added fields. Unlike the legacy recipe, an
/// explicit `false` is sent rather than dropped.
pub async fn create(client: &ApiClient, arguments: &Value) -> Result<Value> {
    // Checked here, not with `catalog::validate`: that only knows the legacy
    // descriptor and may reject the added arguments.
    let app_id = args::id(arguments, "app_id")?;
    let name = arguments["name"].as_str().unwrap_or_default();
    ensure!(!name.trim().is_empty(), "name is required");
    let legacy =
        ["feedback_enabled", "public_link_enabled"].map(|key| (key, json!({"type":"boolean"})));
    for (key, property) in legacy.into_iter().chain(schema::create_additions()) {
        if let Some(value) = arguments.get(key).filter(|value| !value.is_null()) {
            args::check_value(key, &property, value)?;
        }
    }
    if arguments["is_internal_group"] == true {
        ensure!(
            arguments["public_link_enabled"] != true
                && arguments["public_link_limit_enabled"] != true
                && arguments
                    .get("public_link_limit")
                    .is_none_or(Value::is_null),
            "internal groups cannot have a public link"
        );
    }
    let mut attributes = args::attributes(arguments, NEW_FIELDS);
    attributes.insert("name".into(), json!(name));
    attributes.insert(
        "feedbackEnabled".into(),
        json!(arguments["feedback_enabled"].as_bool().unwrap_or(true)),
    );
    if let Some(value) = arguments["public_link_enabled"].as_bool() {
        attributes.insert("publicLinkEnabled".into(), json!(value));
    }
    let body = json!({"data":{"type":"betaGroups","attributes":attributes,
        "relationships":{"app":{"data":{"type":"apps","id":app_id}}}}});
    client
        .request("POST", "/v1/betaGroups", Vec::new(), Some(body))
        .await
}

pub async fn update(client: &ApiClient, arguments: &Value) -> Result<Value> {
    let group = args::segment(arguments, "beta_group_id")?;
    let attributes = args::attributes(arguments, UPDATE_FIELDS);
    ensure!(!attributes.is_empty(), "pass at least one field to change");
    let body = json!({"data":{"type":"betaGroups","id":args::id(arguments, "beta_group_id")?,
        "attributes":attributes}});
    client
        .request(
            "PATCH",
            &format!("/v1/betaGroups/{group}"),
            Vec::new(),
            Some(body),
        )
        .await
}

/// DELETE on a group relationship: never touches the tester or build itself.
pub async fn remove(client: &ApiClient, name: &str, arguments: &Value) -> Result<Value> {
    let group = args::segment(arguments, "beta_group_id")?;
    let (relationship, key, removed) = if name == "remove_testers_from_group" {
        ("betaTesters", "tester_ids", "removed_tester_ids")
    } else {
        ("builds", "build_ids", "removed_build_ids")
    };
    let body = args::linkages(relationship, arguments, key)?;
    client
        .request(
            "DELETE",
            &format!("/v1/betaGroups/{group}/relationships/{relationship}"),
            Vec::new(),
            Some(body),
        )
        .await?;
    let mut result = json!({"status":"success","beta_group_id":arguments["beta_group_id"]});
    result[removed] = arguments[key].clone();
    Ok(result)
}
