//! Bundle ID rename and deletion, and device inspection and updates.
use super::{args, confirm, response};
use crate::client::ApiClient;
use anyhow::{Result, bail, ensure};
use serde_json::{Map, Value, json};

const DELETE_WARNING: &str =
    "Deleting a Bundle ID cannot be undone and affects its capabilities and provisioning profiles.";
const DISABLE_WARNING: &str =
    "Provisioning profiles containing this device may need to be regenerated.";

pub async fn call(client: &ApiClient, name: &str, arguments: &Value) -> Result<Value> {
    match name {
        "update_bundle_id" => {
            let segment = args::resource_id(arguments, "bundle_id")?;
            let body = json!({"data":{
                "type":"bundleIds",
                "id":arguments["bundle_id"],
                "attributes":{"name":args::label(arguments, "name")?}
            }});
            client
                .request(
                    "PATCH",
                    &format!("/v1/bundleIds/{segment}"),
                    Vec::new(),
                    Some(body),
                )
                .await
        }
        "delete_bundle_id" => delete_bundle(client, arguments).await,
        "get_device" => {
            let segment = args::resource_id(arguments, "device_id")?;
            response::get(client, &format!("/v1/devices/{segment}"), Vec::new()).await
        }
        "update_device" => update_device(client, arguments).await,
        _ => bail!("unknown identifier tool: {name}"),
    }
}

async fn delete_bundle(client: &ApiClient, arguments: &Value) -> Result<Value> {
    let segment = args::resource_id(arguments, "bundle_id")?;
    let path = format!("/v1/bundleIds/{segment}");
    let mut current = response::get(client, &path, Vec::new()).await?;
    // Read the relations as collections: `include` stops at 50 of each.
    let mut included =
        response::list_all(client, &format!("{path}/bundleIdCapabilities"), &[]).await?;
    included.extend(
        response::list_all(
            client,
            &format!("{path}/profiles"),
            &[("fields[profiles]", "name,profileType,profileState")],
        )
        .await?,
    );
    let plan = confirm::Plan {
        tool: "delete_bundle_id",
        target: json!({"bundle_id":arguments["bundle_id"]}),
        current: json!({"data":current["data"].take(),"included":included}),
        method: "DELETE",
        path,
        body: None,
        warning: DELETE_WARNING,
    };
    confirm::run(client, arguments, plan).await
}

async fn update_device(client: &ApiClient, arguments: &Value) -> Result<Value> {
    let segment = args::resource_id(arguments, "device_id")?;
    let mut attributes = Map::new();
    if arguments.get("name").is_some() {
        attributes.insert("name".into(), json!(args::label(arguments, "name")?));
    }
    if let Some(status) = arguments.get("status") {
        attributes.insert("status".into(), status.clone());
    }
    ensure!(!attributes.is_empty(), "name or status is required");
    let disabling = arguments["status"] == "DISABLED";
    let body = json!({"data":{
        "type":"devices",
        "id":arguments["device_id"],
        "attributes":attributes
    }});
    let mut value = client
        .request(
            "PATCH",
            &format!("/v1/devices/{segment}"),
            Vec::new(),
            Some(body),
        )
        .await?;
    if disabling {
        value["warning"] = json!(DISABLE_WARNING);
    }
    Ok(value)
}
