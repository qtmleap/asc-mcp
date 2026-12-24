//! Bundle ID capabilities (`/v1/bundleIdCapabilities`).
use super::{args, confirm, response};
use crate::client::ApiClient;
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

const WARNING: &str = "Existing provisioning profiles for this Bundle ID may become invalid; regenerate and reinstall them after capability changes.";

fn collection(bundle_id: &str) -> String {
    format!("/v1/bundleIds/{bundle_id}/bundleIdCapabilities")
}

pub async fn call(client: &ApiClient, name: &str, arguments: &Value) -> Result<Value> {
    match name {
        "list_bundle_id_capabilities" => {
            let bundle = args::resource_id(arguments, "bundle_id")?;
            response::list(client, &collection(&bundle), arguments, &[]).await
        }
        "enable_bundle_id_capability" => enable(client, arguments).await,
        "update_bundle_id_capability" => {
            let path = args::resource_id(arguments, "capability_id")?;
            let body = json!({"data":{
                "type":"bundleIdCapabilities",
                "id":args::string(arguments, "capability_id")?,
                "attributes":{"settings":arguments["settings"]}
            }});
            let mut value = client
                .request(
                    "PATCH",
                    &format!("/v1/bundleIdCapabilities/{path}"),
                    Vec::new(),
                    Some(body),
                )
                .await?;
            value["warning"] = json!(WARNING);
            Ok(value)
        }
        "disable_bundle_id_capability" => disable(client, arguments).await,
        _ => bail!("unknown capability tool: {name}"),
    }
}

async fn enable(client: &ApiClient, arguments: &Value) -> Result<Value> {
    args::resource_id(arguments, "bundle_id")?;
    let capability = args::string(arguments, "capability_type")?;
    let mut attributes = json!({"capabilityType":capability});
    if let Some(settings) = arguments.get("settings") {
        attributes["settings"] = settings.clone();
    }
    let body = json!({"data":{
        "type":"bundleIdCapabilities",
        "attributes":attributes,
        "relationships":{"bundleId":{"data":{
            "type":"bundleIds",
            "id":args::string(arguments, "bundle_id")?
        }}}
    }});
    let mut value = client
        .request("POST", "/v1/bundleIdCapabilities", Vec::new(), Some(body))
        .await?;
    value["warning"] = json!(WARNING);
    if capability == "APP_GROUPS" {
        value["next_step"] = json!(
            "Assign a specific App Group with associate_app_group (Developer Portal session), then create a new profile."
        );
    }
    Ok(value)
}

async fn disable(client: &ApiClient, arguments: &Value) -> Result<Value> {
    let bundle = args::resource_id(arguments, "bundle_id")?;
    let path = args::resource_id(arguments, "capability_id")?;
    let id = args::string(arguments, "capability_id")?;
    let current = response::list_all(client, &collection(&bundle), &[])
        .await?
        .into_iter()
        .find(|item| item["id"] == id)
        .ok_or_else(|| anyhow!("capability is not enabled on this Bundle ID"))?;
    let plan = confirm::Plan {
        tool: "disable_bundle_id_capability",
        target: json!({"bundle_id":arguments["bundle_id"],"capability_id":id}),
        current,
        method: "DELETE",
        path: format!("/v1/bundleIdCapabilities/{path}"),
        body: None,
        warning: WARNING,
    };
    confirm::run(client, arguments, plan).await
}
