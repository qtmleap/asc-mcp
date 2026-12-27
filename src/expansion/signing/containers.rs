//! Merchant IDs and Pass Type IDs, which share one resource shape.
use super::{args, confirm, response};
use crate::client::ApiClient;
use anyhow::{Result, bail};
use serde_json::{Value, json};

struct Kind {
    noun: &'static str,
    resource: &'static str,
    delete_tool: &'static str,
    warning: &'static str,
}

const MERCHANT: Kind = Kind {
    noun: "merchant_id",
    resource: "merchantIds",
    delete_tool: "delete_merchant_id",
    warning: "Deleting a Merchant ID can stop Apple Pay payments that depend on it.",
};
const PASS_TYPE: Kind = Kind {
    noun: "pass_type_id",
    resource: "passTypeIds",
    delete_tool: "delete_pass_type_id",
    warning: "Deleting a Pass Type ID can stop issuing and updating passes that depend on it.",
};

/// Everything Apple returns for a certificate except its content.
const CERTIFICATE_FIELDS: &str =
    "name,certificateType,displayName,serialNumber,platform,expirationDate,activated,passTypeId";

fn shape(mut value: Value, arguments: &Value) -> Value {
    if !args::boolean(arguments, "include_certificate_content") {
        response::strip_content(&mut value);
    }
    value
}

pub async fn call(client: &ApiClient, name: &str, arguments: &Value) -> Result<Value> {
    let kind = if name.contains(MERCHANT.noun) {
        MERCHANT
    } else {
        PASS_TYPE
    };
    let collection = format!("/v1/{}", kind.resource);
    let Some(action) = name.split('_').next() else {
        bail!("unknown identifier tool: {name}");
    };
    if action == "create" {
        let body = json!({"data":{"type":kind.resource,"attributes":{
            "name":args::label(arguments, "name")?,
            "identifier":args::identifier(arguments, "identifier")?
        }}});
        return client
            .request("POST", &collection, Vec::new(), Some(body))
            .await;
    }
    if action == "list" && !name.ends_with("_certificates") {
        return response::list(
            client,
            &collection,
            arguments,
            &[
                ("name", "filter[name]"),
                ("identifier", "filter[identifier]"),
            ],
        )
        .await;
    }
    let path = format!("{collection}/{}", args::resource_id(arguments, kind.noun)?);
    match action {
        "list" => {
            let path = format!("{path}/certificates");
            let value = response::list(client, &path, arguments, &[]).await?;
            Ok(shape(value, arguments))
        }
        "get" => {
            let mut query = Vec::new();
            if args::boolean(arguments, "include_certificates")
                || args::boolean(arguments, "include_certificate_content")
            {
                query.push(("include".into(), "certificates".into()));
            }
            Ok(shape(response::get(client, &path, query).await?, arguments))
        }
        "update" => {
            let body = json!({"data":{
                "type":kind.resource,
                "id":arguments[kind.noun],
                "attributes":{"name":args::label(arguments, "name")?}
            }});
            client.request("PATCH", &path, Vec::new(), Some(body)).await
        }
        "delete" => {
            let mut current = response::get(client, &path, Vec::new()).await?;
            // Read as a collection: `include` stops at 50 certificates.
            let included = response::list_all(
                client,
                &format!("{path}/certificates"),
                &[("fields[certificates]", CERTIFICATE_FIELDS)],
            )
            .await?;
            let plan = confirm::Plan {
                tool: kind.delete_tool,
                target: json!({kind.noun:arguments[kind.noun]}),
                current: json!({"data":current["data"].take(),"included":included}),
                method: "DELETE",
                path,
                body: None,
                warning: kind.warning,
            };
            confirm::run(client, arguments, plan).await
        }
        _ => bail!("unknown identifier tool: {name}"),
    }
}
