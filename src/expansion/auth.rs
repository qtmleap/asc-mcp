//! Public API authentication tool (`docs/features/auth.md`). Key loading,
//! profile selection and probing live in `crate::client`.
use crate::client::{ApiClient, ConnectionCheck};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

const STATUS: &str = "get_api_connection_status";

pub fn tools() -> Vec<Value> {
    vec![json!({
        "name": STATUS,
        "title": "Get API connection status",
        "description": "Diagnose the configured public App Store Connect API key with at most one GET per check. Reports the server profile, key type and, per check, a status (ok, authentication_failed, forbidden, agreement_required, rate_limited, apple_server_error, network_error, timeout, invalid_private_key, unsupported_for_key_type, unexpected_status, skipped) with a next step. Never returns key IDs, issuer IDs, tokens or account data. Unrelated to the Apple ID reviewer session.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "checks": {
                    "type": "array",
                    "items": {"type": "string", "enum": ["apps", "users", "provisioning"]},
                    "description": "Checks to run; apps (basic authentication) always runs. Default: all."
                }
            },
            "additionalProperties": false
        },
        "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true}
    })]
}

pub async fn handle(client: &ApiClient, name: &str, args: &Value) -> Result<Option<Value>> {
    if name != STATUS {
        return Ok(None);
    }
    let checks = parse_checks(args)?;
    Ok(Some(client.connection_status(&checks).await))
}

fn parse_checks(args: &Value) -> Result<Vec<ConnectionCheck>> {
    let object = args
        .as_object()
        .ok_or_else(|| anyhow!("arguments must be an object"))?;
    if object.keys().any(|key| key != "checks") {
        bail!("unknown argument; {STATUS} accepts only checks")
    }
    let Some(value) = object.get("checks") else {
        return Ok(ConnectionCheck::ALL.to_vec());
    };
    value
        .as_array()
        .ok_or_else(|| anyhow!("checks must be an array"))?
        .iter()
        .map(|item| {
            ConnectionCheck::ALL
                .into_iter()
                .find(|check| item.as_str() == Some(check.as_str()))
                .ok_or_else(|| anyhow!("checks items must be apps, users or provisioning"))
        })
        .collect()
}

/// Name the selected profile on a finished MCP result of a write tool, success
/// or failure. `tool` is its descriptor; anything not marked read-only counts
/// as a write. Call after any step that replaces `_meta`, and only for calls
/// served by the public API client: reviewer and Portal tools use other
/// credentials.
pub fn annotate_write(client: &ApiClient, tool: &Value, result: &mut Value) {
    let Some(profile) = client.profile_name() else {
        return;
    };
    if tool["annotations"]["readOnlyHint"] == true {
        return;
    }
    if !result["_meta"].is_object() {
        result["_meta"] = json!({});
    }
    result["_meta"]["asc-mcp/profile"] = json!(profile);
    if let Some(content) = result["content"].as_array_mut() {
        content.push(
            json!({"type": "text", "text": format!("App Store Connect server profile: {profile}")}),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_bad_arguments_and_ignores_other_names_without_http() {
        let server = httpmock::MockServer::start();
        let any = server.mock(|_, then| {
            then.status(200);
        });
        let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
        assert!(
            handle(&client, "list_apps", &json!({}))
                .await
                .unwrap()
                .is_none()
        );
        for args in [
            json!([]),
            json!({"path":"/v1/users"}),
            json!({"checks":"apps"}),
            json!({"checks":["sales"]}),
        ] {
            assert!(handle(&client, STATUS, &args).await.is_err(), "{args}");
        }
        any.assert_calls(0);
        let report = handle(&client, STATUS, &json!({"checks":[]}))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(report["status"], "ok");
        any.assert_calls(1);
    }

    #[test]
    fn descriptor_is_read_only_and_unprofiled_results_are_untouched() {
        let tool = &tools()[0];
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        let client = ApiClient::with_endpoint("http://127.0.0.1:1").unwrap();
        let mut result = json!({"content":[]});
        annotate_write(&client, &json!({}), &mut result);
        assert_eq!(result, json!({"content":[]}));
    }

    #[test]
    fn profiled_writes_name_the_profile_and_reads_do_not() {
        use p256::pkcs8::EncodePrivateKey;
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("key.p8");
        let pem = p256::SecretKey::random(&mut rand_core::OsRng)
            .to_pkcs8_pem(Default::default())
            .unwrap();
        std::fs::write(&key, pem.as_bytes()).unwrap();
        let profiles = dir.path().join("profiles.json");
        let body = json!({"profiles":{"acme":{"key_type":"individual","key_id":"k","private_key_path":key}}});
        std::fs::write(&profiles, body.to_string()).unwrap();
        let client = ApiClient::from_lookup(|name| match name {
            "ASC_PROFILES_PATH" => Some(profiles.to_str().unwrap().into()),
            "ASC_PROFILE" => Some("acme".into()),
            _ => None,
        })
        .unwrap()
        .unwrap();

        let write = json!({"annotations":{"readOnlyHint":false}});
        for is_error in [false, true] {
            let mut result = json!({"content":[{"type":"text","text":"x"}],"isError":is_error});
            annotate_write(&client, &write, &mut result);
            assert_eq!(result["_meta"]["asc-mcp/profile"], "acme");
            assert!(
                result["content"][1]["text"]
                    .as_str()
                    .unwrap()
                    .ends_with("acme")
            );
            assert_eq!(result["isError"], is_error);
        }
        let mut result = json!({"content":[]});
        let read = json!({"annotations":{"readOnlyHint":true}});
        annotate_write(&client, &read, &mut result);
        assert_eq!(result, json!({"content":[]}));
    }
}
