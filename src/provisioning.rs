//! Official App Store Connect provisioning tools not included in the legacy
//! upstream read-only catalogue: Bundle ID registration and Provisioning Profile
//! creation, inspection, and deletion.
use crate::{api_tools::resource_segment, client::ApiClient};
use anyhow::{Result, anyhow, bail, ensure};
use serde_json::{Map, Value, json};

pub const TOOLS_COUNT: usize = 4;

const PLATFORMS: &[&str] = &["IOS", "MAC_OS", "UNIVERSAL"];
const PROFILE_TYPES: &[&str] = &[
    "IOS_APP_DEVELOPMENT",
    "IOS_APP_STORE",
    "IOS_APP_ADHOC",
    "IOS_APP_INHOUSE",
    "MAC_APP_DEVELOPMENT",
    "MAC_APP_STORE",
    "MAC_APP_DIRECT",
    "TVOS_APP_DEVELOPMENT",
    "TVOS_APP_STORE",
    "TVOS_APP_ADHOC",
    "TVOS_APP_INHOUSE",
    "MAC_CATALYST_APP_DEVELOPMENT",
    "MAC_CATALYST_APP_STORE",
    "MAC_CATALYST_APP_DIRECT",
];
const PROFILE_INCLUDES: &[&str] = &["bundleId", "certificates", "devices"];

pub fn tools() -> Vec<Value> {
    vec![
        json!({
            "name": "create_bundle_id",
            "title": "Create Bundle ID",
            "description": "Register a new Bundle ID in App Store Connect (POST /v1/bundleIds).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 255,
                        "description": "Human-readable name for the Bundle ID (e.g. Shiori)."
                    },
                    "identifier": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 255,
                        "description": "Reverse-DNS Bundle ID identifier (e.g. jp.qleap.shiori)."
                    },
                    "platform": {
                        "type": "string",
                        "enum": PLATFORMS,
                        "default": "IOS",
                        "description": "Apple platform: IOS, MAC_OS, or UNIVERSAL."
                    }
                },
                "required": ["name", "identifier"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": true
            }
        }),
        json!({
            "name": "create_profile",
            "title": "Create Provisioning Profile",
            "description": "Create a new provisioning profile in App Store Connect (POST /v1/profiles). Returns profile metadata and base64 profileContent (.mobileprovision).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 255,
                        "description": "Display name for the provisioning profile (e.g. Shiori App Store)."
                    },
                    "profile_type": {
                        "type": "string",
                        "enum": PROFILE_TYPES,
                        "description": "Apple profile type (e.g. IOS_APP_STORE, TVOS_APP_STORE, IOS_APP_DEVELOPMENT)."
                    },
                    "bundle_id": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 128,
                        "description": "App Store Connect resource ID of the Bundle ID (from list_bundle_ids or create_bundle_id)."
                    },
                    "certificate_ids": {
                        "type": "array",
                        "minItems": 1,
                        "items": { "type": "string", "minLength": 1, "maxLength": 128 },
                        "description": "App Store Connect resource IDs of signing certificates (from list_certificates)."
                    },
                    "device_ids": {
                        "type": "array",
                        "items": { "type": "string", "minLength": 1, "maxLength": 128 },
                        "description": "Optional device resource IDs for development or ad-hoc profiles. Omit for App Store profiles."
                    }
                },
                "required": ["name", "profile_type", "bundle_id", "certificate_ids"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": true
            }
        }),
        json!({
            "name": "get_profile",
            "title": "Get Provisioning Profile",
            "description": "Fetch a single provisioning profile by ID (GET /v1/profiles/{profile_id}), including base64 profileContent (.mobileprovision).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile_id": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 128,
                        "description": "App Store Connect profile resource ID."
                    },
                    "include": {
                        "type": "array",
                        "items": { "type": "string", "enum": PROFILE_INCLUDES },
                        "description": "Optional relationships to include: bundleId, certificates, devices."
                    }
                },
                "required": ["profile_id"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": true
            }
        }),
        json!({
            "name": "delete_profile",
            "title": "Delete Provisioning Profile",
            "description": "Delete a provisioning profile by ID (DELETE /v1/profiles/{profile_id}).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile_id": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 128,
                        "description": "App Store Connect profile resource ID to delete."
                    }
                },
                "required": ["profile_id"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": true
            }
        }),
    ]
}

pub fn handles(name: &str) -> bool {
    matches!(
        name,
        "create_bundle_id" | "create_profile" | "get_profile" | "delete_profile"
    )
}

fn required_string<'a>(args: &'a Value, key: &str, max_len: usize) -> Result<&'a str> {
    let value = args
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("{key} is required"))?;
    ensure!(value.len() <= max_len, "{key} exceeds maximum length");
    ensure!(
        !value.chars().any(char::is_control),
        "{key} must not contain control characters"
    );
    Ok(value)
}

fn validate_resource_id(value: &str, key: &str) -> Result<String> {
    ensure!(
        !value.is_empty()
            && value.len() <= 128
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')),
        "invalid {key}"
    );
    resource_segment(value)
}

fn string_list(args: &Value, key: &str, required_nonempty: bool) -> Result<Vec<String>> {
    let Some(raw) = args.get(key) else {
        if required_nonempty {
            bail!("{key} is required");
        }
        return Ok(Vec::new());
    };
    let arr = raw
        .as_array()
        .ok_or_else(|| anyhow!("{key} must be an array"))?;
    if required_nonempty {
        ensure!(!arr.is_empty(), "{key} must contain at least one item");
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item
            .as_str()
            .map(str::trim)
            .ok_or_else(|| anyhow!("{key} entries must be strings"))?;
        out.push(validate_resource_id(s, key)?);
    }
    Ok(out)
}

fn mcp_result(value: Value) -> Value {
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": value
    })
}

pub async fn call(client: &ApiClient, name: &str, args: &Value) -> Result<Value> {
    match name {
        "create_bundle_id" => {
            let display_name = required_string(args, "name", 255)?;
            let identifier = required_string(args, "identifier", 255)?;
            ensure!(
                identifier
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'*')),
                "identifier contains unsupported characters"
            );
            let platform = args
                .get("platform")
                .and_then(Value::as_str)
                .unwrap_or("IOS");
            ensure!(
                PLATFORMS.contains(&platform),
                "platform must be one of IOS, MAC_OS, UNIVERSAL"
            );
            let body = json!({
                "data": {
                    "type": "bundleIds",
                    "attributes": {
                        "name": display_name,
                        "identifier": identifier,
                        "platform": platform
                    }
                }
            });
            let response = client
                .request("POST", "/v1/bundleIds", Vec::new(), Some(body))
                .await?;
            Ok(mcp_result(response))
        }
        "create_profile" => {
            let profile_name = required_string(args, "name", 255)?;
            let profile_type = required_string(args, "profile_type", 64)?;
            ensure!(
                PROFILE_TYPES.contains(&profile_type),
                "unsupported profile_type: {profile_type}"
            );
            let bundle_id =
                validate_resource_id(required_string(args, "bundle_id", 128)?, "bundle_id")?;
            let cert_ids = string_list(args, "certificate_ids", true)?;
            let device_ids = string_list(args, "device_ids", false)?;

            let mut relationships = Map::new();
            relationships.insert(
                "bundleId".into(),
                json!({ "data": { "type": "bundleIds", "id": bundle_id } }),
            );
            relationships.insert(
                "certificates".into(),
                json!({
                    "data": cert_ids
                        .into_iter()
                        .map(|id| json!({ "type": "certificates", "id": id }))
                        .collect::<Vec<_>>()
                }),
            );
            if !device_ids.is_empty() {
                relationships.insert(
                    "devices".into(),
                    json!({
                        "data": device_ids
                            .into_iter()
                            .map(|id| json!({ "type": "devices", "id": id }))
                            .collect::<Vec<_>>()
                    }),
                );
            }

            let body = json!({
                "data": {
                    "type": "profiles",
                    "attributes": {
                        "name": profile_name,
                        "profileType": profile_type
                    },
                    "relationships": Value::Object(relationships)
                }
            });
            let response = client
                .request("POST", "/v1/profiles", Vec::new(), Some(body))
                .await?;
            Ok(mcp_result(response))
        }
        "get_profile" => {
            let profile_id =
                validate_resource_id(required_string(args, "profile_id", 128)?, "profile_id")?;
            let mut query = Vec::new();
            if let Some(arr) = args.get("include").and_then(Value::as_array) {
                let mut valid = Vec::with_capacity(arr.len());
                for item in arr {
                    let s = item
                        .as_str()
                        .ok_or_else(|| anyhow!("include entries must be strings"))?;
                    ensure!(PROFILE_INCLUDES.contains(&s), "unsupported include: {s}");
                    valid.push(s);
                }
                if !valid.is_empty() {
                    query.push(("include".into(), valid.join(",")));
                }
            }
            let response = client
                .request("GET", &format!("/v1/profiles/{profile_id}"), query, None)
                .await?;
            Ok(mcp_result(response))
        }
        "delete_profile" => {
            let profile_id =
                validate_resource_id(required_string(args, "profile_id", 128)?, "profile_id")?;
            let response = client
                .request(
                    "DELETE",
                    &format!("/v1/profiles/{profile_id}"),
                    Vec::new(),
                    None,
                )
                .await?;
            Ok(mcp_result(response))
        }
        _ => bail!("unknown provisioning tool: {name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use httpmock::{
        Method::{DELETE, GET, POST},
        MockServer,
    };

    #[tokio::test]
    async fn create_bundle_id_posts_official_payload() {
        let mock = MockServer::start();
        let req = mock.mock(|when, then| {
            when.method(POST).path("/v1/bundleIds").json_body(json!({
                "data": {
                    "type": "bundleIds",
                    "attributes": {
                        "name": "Shiori",
                        "identifier": "jp.qleap.shiori",
                        "platform": "IOS"
                    }
                }
            }));
            then.status(201).json_body(json!({
                "data": { "id": "BID123", "type": "bundleIds" }
            }));
        });
        let client = ApiClient::with_endpoint(&mock.base_url()).unwrap();
        let res = call(
            &client,
            "create_bundle_id",
            &json!({ "name": "Shiori", "identifier": "jp.qleap.shiori" }),
        )
        .await
        .unwrap();
        req.assert_calls(1);
        assert_eq!(res["structuredContent"]["data"]["id"], "BID123");
    }

    #[tokio::test]
    async fn create_profile_omits_devices_for_app_store_profiles() {
        let mock = MockServer::start();
        let req = mock.mock(|when, then| {
            when.method(POST).path("/v1/profiles").json_body(json!({
                "data": {
                    "type": "profiles",
                    "attributes": {
                        "name": "Shiori App Store",
                        "profileType": "IOS_APP_STORE"
                    },
                    "relationships": {
                        "bundleId": { "data": { "type": "bundleIds", "id": "BID123" } },
                        "certificates": { "data": [{ "type": "certificates", "id": "CERT1" }] }
                    }
                }
            }));
            then.status(201).json_body(json!({
                "data": {
                    "id": "PROF1",
                    "type": "profiles",
                    "attributes": { "profileContent": "ZmFrZQ==" }
                }
            }));
        });
        let client = ApiClient::with_endpoint(&mock.base_url()).unwrap();
        let res = call(
            &client,
            "create_profile",
            &json!({
                "name": "Shiori App Store",
                "profile_type": "IOS_APP_STORE",
                "bundle_id": "BID123",
                "certificate_ids": ["CERT1"]
            }),
        )
        .await
        .unwrap();
        req.assert_calls(1);
        assert_eq!(res["structuredContent"]["data"]["id"], "PROF1");
    }

    #[tokio::test]
    async fn get_and_delete_profile_hit_expected_endpoints() {
        let mock = MockServer::start();
        let get_mock = mock.mock(|when, then| {
            when.method(GET)
                .path("/v1/profiles/PROF1")
                .query_param("include", "bundleId,certificates");
            then.status(200)
                .json_body(json!({ "data": { "id": "PROF1", "type": "profiles" } }));
        });
        let del_mock = mock.mock(|when, then| {
            when.method(DELETE).path("/v1/profiles/PROF1");
            then.status(204);
        });
        let client = ApiClient::with_endpoint(&mock.base_url()).unwrap();
        let got = call(
            &client,
            "get_profile",
            &json!({ "profile_id": "PROF1", "include": ["bundleId", "certificates"] }),
        )
        .await
        .unwrap();
        assert_eq!(got["structuredContent"]["data"]["id"], "PROF1");
        let deleted = call(&client, "delete_profile", &json!({ "profile_id": "PROF1" }))
            .await
            .unwrap();
        assert_eq!(deleted["structuredContent"]["status"], "success");
        get_mock.assert_calls(1);
        del_mock.assert_calls(1);
    }

    #[tokio::test]
    async fn rejects_bad_identifier_before_network() {
        let client = ApiClient::with_endpoint("http://127.0.0.1:9").unwrap();
        assert!(
            call(
                &client,
                "create_bundle_id",
                &json!({ "name": "Bad", "identifier": "jp.qleap/bad" })
            )
            .await
            .is_err()
        );
        assert!(
            call(&client, "delete_profile", &json!({ "profile_id": "../x" }))
                .await
                .is_err()
        );
    }
}
