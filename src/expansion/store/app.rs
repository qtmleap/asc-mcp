//! Review submission items, app attributes and App Info categories.
use super::{args, descriptors::CATEGORIES};
use crate::client::ApiClient;
use anyhow::{Result, ensure};
use serde_json::{Map, Value, json};
use url::Url;

pub async fn list_items(client: &ApiClient, args: &Value) -> Result<Value> {
    let submission = args::id(&args["review_submission_id"], "review_submission_id")?;
    let path = format!("/v1/reviewSubmissions/{submission}/items");
    if let Some(cursor) = args::present(args, "cursor").and_then(Value::as_str) {
        ensure!(
            Url::parse(cursor).is_ok_and(|url| url.path() == path),
            "cursor does not belong to this review submission"
        );
        // ApiClient additionally refuses any other origin.
        return client.request("GET", cursor, Vec::new(), None).await;
    }
    let mut query = Vec::new();
    if let Some(limit) = args::present(args, "limit") {
        query.push(("limit".into(), limit.to_string()));
    }
    if let Some(include) = args["include"].as_array().filter(|a| !a.is_empty()) {
        let names: Vec<_> = include.iter().filter_map(Value::as_str).collect();
        query.push(("include".into(), names.join(",")));
    }
    client.request("GET", &path, query, None).await
}

/// Item IDs are opaque base64-like strings that may contain `+`, `/` and `=`,
/// so `resource_segment` (which rejects `/`) cannot be used. Every reserved
/// byte is percent-encoded instead, keeping the ID within one path segment.
fn item_segment(value: &str) -> Result<String> {
    ensure!(
        value != "."
            && !value.contains("..")
            && !value.contains('\\')
            && !value.chars().any(|c| c.is_whitespace() || c.is_control()),
        "invalid item_id"
    );
    const ENCODE: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.');
    Ok(percent_encoding::utf8_percent_encode(value, ENCODE).to_string())
}

pub async fn update_item(client: &ApiClient, args: &Value) -> Result<Value> {
    let item = args["item_id"].as_str().unwrap_or_default();
    let segment = item_segment(item)?;
    let mut attributes = Map::new();
    for key in ["resolved", "removed"] {
        if let Some(value) = args::present(args, key) {
            attributes.insert(key.into(), value.clone());
        }
    }
    ensure!(!attributes.is_empty(), "provide resolved or removed");
    let body =
        json!({"data": {"type": "reviewSubmissionItems", "id": item, "attributes": attributes}});
    client
        .request(
            "PATCH",
            &format!("/v1/reviewSubmissionItems/{segment}"),
            Vec::new(),
            Some(body),
        )
        .await
}

pub async fn update_app_info(client: &ApiClient, args: &Value) -> Result<Value> {
    let segment = args::id(&args["app_info_id"], "app_info_id")?;
    let mut relationships = Map::new();
    for (argument, relationship) in CATEGORIES {
        if let Some(value) = args::present(args, argument) {
            relationships.insert(
                (*relationship).into(),
                args::to_one("appCategories", value, argument)?,
            );
        }
    }
    ensure!(
        !relationships.is_empty(),
        "provide at least one category ID"
    );
    let body = json!({"data": {"type": "appInfos", "id": args["app_info_id"], "relationships": relationships}});
    client
        .request(
            "PATCH",
            &format!("/v1/appInfos/{segment}"),
            Vec::new(),
            Some(body),
        )
        .await
}

pub async fn update_app(client: &ApiClient, args: &Value) -> Result<Value> {
    let segment = args::id(&args["app_id"], "app_id")?;
    let mut attributes = Map::new();
    for (argument, attribute) in [
        ("content_rights_declaration", "contentRightsDeclaration"),
        ("primary_locale", "primaryLocale"),
        ("bundle_id", "bundleId"),
    ] {
        if let Some(value) = args::present(args, argument) {
            attributes.insert(attribute.into(), value.clone());
        }
    }
    ensure!(!attributes.is_empty(), "provide at least one app attribute");
    let body = json!({"data": {"type": "apps", "id": args["app_id"], "attributes": attributes}});
    client
        .request(
            "PATCH",
            &format!("/v1/apps/{segment}"),
            Vec::new(),
            Some(body),
        )
        .await
}
