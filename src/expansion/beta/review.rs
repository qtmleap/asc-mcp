//! Beta App Review details. The demo password is write-only through MCP.
use super::args;
use crate::client::ApiClient;
use anyhow::{Result, ensure};
use serde_json::{Value, json};

const REDACTED: &str = "[redacted]";
const FIELDS: &[(&str, &str)] = &[
    ("contact_first_name", "contactFirstName"),
    ("contact_last_name", "contactLastName"),
    ("contact_phone", "contactPhone"),
    ("contact_email", "contactEmail"),
    ("demo_account_name", "demoAccountName"),
    ("demo_account_password", "demoAccountPassword"),
    ("demo_account_required", "demoAccountRequired"),
    ("notes", "notes"),
];

/// Hide non-empty `demoAccountPassword` values; empty and null stay visible so
/// a missing password can still be detected.
fn redact(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                if key == "demoAccountPassword"
                    && value.as_str().is_some_and(|text| !text.is_empty())
                {
                    *value = json!(REDACTED);
                } else {
                    redact(value);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact),
        _ => {}
    }
}

pub async fn get(client: &ApiClient, arguments: &Value) -> Result<Value> {
    let app = args::segment(arguments, "app_id")?;
    let mut response = client
        .request(
            "GET",
            &format!("/v1/apps/{app}/betaAppReviewDetail"),
            Vec::new(),
            None,
        )
        .await?;
    redact(&mut response);
    Ok(response)
}

pub async fn update(client: &ApiClient, arguments: &Value) -> Result<Value> {
    let detail = args::segment(arguments, "detail_id")?;
    ensure!(
        arguments["demo_account_password"] != REDACTED,
        "demo_account_password is the redaction placeholder; omit it to keep the current password"
    );
    let attributes = args::attributes(arguments, FIELDS);
    ensure!(!attributes.is_empty(), "pass at least one field to change");
    let body = json!({"data":{"type":"betaAppReviewDetails",
        "id":args::id(arguments, "detail_id")?,"attributes":attributes}});
    let mut response = client
        .request(
            "PATCH",
            &format!("/v1/betaAppReviewDetails/{detail}"),
            Vec::new(),
            Some(body),
        )
        .await?;
    redact(&mut response);
    Ok(response)
}
