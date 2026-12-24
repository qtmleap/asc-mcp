//! Build compliance/expiry, individual testers and invitation resends.
use super::args;
use crate::client::ApiClient;
use anyhow::{Result, ensure};
use serde_json::{Value, json};

const UPDATE_FIELDS: &[(&str, &str)] = &[
    ("expired", "expired"),
    ("uses_non_exempt_encryption", "usesNonExemptEncryption"),
];

pub async fn update(client: &ApiClient, arguments: &Value) -> Result<Value> {
    let build = args::segment(arguments, "build_id")?;
    let attributes = args::attributes(arguments, UPDATE_FIELDS);
    ensure!(
        !attributes.is_empty(),
        "pass expired or uses_non_exempt_encryption"
    );
    let body = json!({"data":{"type":"builds","id":args::id(arguments, "build_id")?,
        "attributes":attributes}});
    client
        .request(
            "PATCH",
            &format!("/v1/builds/{build}"),
            Vec::new(),
            Some(body),
        )
        .await
}

/// One POST or one DELETE, so a call never half-applies.
pub async fn set_individual(client: &ApiClient, arguments: &Value) -> Result<Value> {
    let build = args::segment(arguments, "build_id")?;
    let body = args::linkages("betaTesters", arguments, "tester_ids")?;
    let method = if arguments["action"] == "remove" {
        "DELETE"
    } else {
        "POST"
    };
    client
        .request(
            method,
            &format!("/v1/builds/{build}/relationships/individualTesters"),
            Vec::new(),
            Some(body),
        )
        .await?;
    Ok(
        json!({"status":"success","build_id":arguments["build_id"],"action":arguments["action"],
        "tester_ids":arguments["tester_ids"]}),
    )
}

pub async fn list_individual(client: &ApiClient, arguments: &Value) -> Result<Value> {
    let build = args::segment(arguments, "build_id")?;
    args::page(
        client,
        &format!("/v1/builds/{build}/individualTesters"),
        arguments,
        Vec::new(),
    )
    .await
}

pub async fn resend_invitation(client: &ApiClient, arguments: &Value) -> Result<Value> {
    let app = args::id(arguments, "app_id")?;
    let tester = args::id(arguments, "tester_id")?;
    let body = json!({"data":{"type":"betaTesterInvitations","relationships":{
        "app":{"data":{"type":"apps","id":app}},
        "betaTester":{"data":{"type":"betaTesters","id":tester}}}}});
    client
        .request("POST", "/v1/betaTesterInvitations", Vec::new(), Some(body))
        .await
}
