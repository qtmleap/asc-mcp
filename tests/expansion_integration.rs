//! Integration invariants that hold for every feature module, offline only.
use asc_mcp::{
    client::ApiClient,
    expansion,
    notary::LocalFilePolicy,
    protocol::{Context, Server, Session},
};
use httpmock::{Mock, MockServer};
use serde_json::{Value, json};
use std::collections::HashSet;

fn server(mock: &MockServer) -> Server {
    Server {
        api: Some(ApiClient::with_endpoint(&mock.base_url()).unwrap()),
        reviewer: None,
        developer: None,
    }
}
fn any(mock: &MockServer) -> Mock<'_> {
    mock.mock(|when, then| {
        when.any_request();
        then.status(200).json_body(json!({"data":[]}));
    })
}
fn names(tools: &[Value]) -> Vec<String> {
    tools
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}
async fn ready(server: &Server) -> Session {
    let session = Session::default();
    server
        .dispatch(
            &json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}),
            &session,
        )
        .await
        .unwrap();
    session
}
async fn call(server: &Server, name: &str, args: Value) -> Value {
    let session = ready(server).await;
    server
        .dispatch(
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}}),
            &session,
        )
        .await
        .unwrap()
}

#[test]
fn descriptors_are_complete_and_unique() {
    let mock = MockServer::start();
    let tools = server(&mock).tools();
    let mut seen = HashSet::new();
    for name in names(&tools) {
        assert!(seen.insert(name.clone()), "duplicate tool {name}");
    }
    for tool in expansion::tools() {
        let name = tool["name"].as_str().unwrap();
        assert!(seen.contains(name), "{name} is not listed");
        assert!(expansion::domain_of(name).is_some());
        assert!(
            tool["description"].as_str().is_some_and(|d| !d.is_empty()),
            "{name} has no description"
        );
        assert_eq!(tool["inputSchema"]["type"], "object", "{name}");
        assert!(tool["annotations"]["readOnlyHint"].is_boolean(), "{name}");
        if tool["annotations"]["readOnlyHint"] == false {
            assert!(
                tool["annotations"]["destructiveHint"].is_boolean(),
                "{name}"
            );
        }
    }
}

#[test]
fn enhancement_only_adds_to_existing_descriptors() {
    let before = asc_mcp::catalog::tools();
    let mut after = before.clone();
    expansion::enhance(&mut after);
    assert_eq!(names(&before), names(&after));
    // Apple's operations accept none of these, so sending them never worked.
    let withdrawn = |name: &Value, key: &str| match name.as_str() {
        Some("list_perf_power_metrics") => {
            ["cursor", "limit", "include", "fields", "sort"].contains(&key)
        }
        Some("list_diagnostic_logs") => {
            ["cursor", "filter", "include", "fields", "sort"].contains(&key)
        }
        _ => false,
    };
    for (old, new) in before.iter().zip(&after) {
        let name = &old["name"];
        for key in old["inputSchema"]["properties"].as_object().unwrap().keys() {
            assert!(
                new["inputSchema"]["properties"].get(key).is_some() || withdrawn(name, key),
                "{name} lost {key}"
            );
        }
        let none = vec![];
        let old_required = old["inputSchema"]["required"].as_array().unwrap_or(&none);
        for key in new["inputSchema"]["required"].as_array().unwrap_or(&none) {
            assert!(old_required.contains(key), "{name} newly requires {key}");
        }
    }
    // Partial lists are passed when only some surfaces are configured.
    expansion::enhance(&mut []);
}

#[tokio::test]
async fn every_domain_declines_unknown_names_without_requests() {
    let mock = MockServer::start();
    let requests = any(&mock);
    let client = ApiClient::with_endpoint(&mock.base_url()).unwrap();
    for (domain, _) in expansion::registry() {
        assert!(
            expansion::handle_in(domain, &client, "not_a_tool", &json!({}))
                .await
                .unwrap()
                .is_none(),
            "{domain}"
        );
    }
    let response = call(&server(&mock), "not_a_tool", json!({})).await;
    assert_eq!(response["error"]["code"], -32601);
    requests.assert_calls(0);
}

#[tokio::test]
async fn legacy_call_keeps_its_request_and_result() {
    let mock = MockServer::start();
    let app = json!({"data":{"type":"apps","id":"1","attributes":{"name":"Synthetic"}}});
    let get = mock.mock(|when, then| {
        when.method("GET").path("/v1/apps/1");
        then.status(200).json_body(app.clone());
    });
    let response = call(&server(&mock), "get_app", json!({"app_id":"1"})).await;
    let result = &response["result"];
    assert_eq!(result["isError"], false, "{response}");
    assert_eq!(result["structuredContent"]["data"], app["data"]);
    assert_eq!(result["content"][0]["type"], "text");
    get.assert_calls(1);
}

#[tokio::test]
async fn api_failure_is_one_bounded_tool_error() {
    let mock = MockServer::start();
    mock.mock(|when, then| {
        when.any_request();
        then.status(404).json_body(
            json!({"errors":[{"code":"NOT_FOUND","title":"Missing","detail":"No app"}]}),
        );
    });
    let response = call(&server(&mock), "get_app", json!({"app_id":"1"})).await;
    let result = &response["result"];
    assert_eq!(result["isError"], true);
    assert_eq!(result["structuredContent"]["status"], 404);
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("HTTP 404")
    );
}

#[tokio::test]
async fn invalid_arguments_fail_before_http() {
    let mock = MockServer::start();
    let requests = any(&mock);
    let server = server(&mock);
    for (name, args) in [
        ("get_app", json!({})),
        ("get_app", json!({"app_id":""})),
        ("get_app", json!({"app_id":null})),
        ("get_app", json!({"app_id":1})),
        ("list_apps", json!({"limit":1.5})),
        ("create_profile", json!({})),
    ] {
        let response = call(&server, name, args.clone()).await;
        assert_eq!(response["result"]["isError"], true, "{name} {args}");
    }
    requests.assert_calls(0);
}

#[tokio::test]
async fn unknown_argument_is_rejected_when_the_schema_is_closed() {
    let mock = MockServer::start();
    let requests = any(&mock);
    let server = server(&mock);
    let closed: Vec<Value> = server
        .tools()
        .into_iter()
        .filter(|t| t["inputSchema"]["additionalProperties"] == false)
        .collect();
    for tool in closed {
        let name = tool["name"].as_str().unwrap();
        let mut args = json!({"zz_not_an_argument":true});
        for key in tool["inputSchema"]["required"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let spec = &tool["inputSchema"]["properties"][key.as_str().unwrap()];
            args[key.as_str().unwrap()] = match spec["type"].as_str() {
                Some("integer" | "number") => json!(1),
                Some("boolean") => json!(true),
                Some("array") => json!([]),
                Some("object") => json!({}),
                _ => spec["enum"].get(0).cloned().unwrap_or(json!("1")),
            };
        }
        let error = server.call(name, &args).await.unwrap_err().to_string();
        assert!(error.contains("zz_not_an_argument"), "{name}: {error}");
    }
    requests.assert_calls(0);
}

#[tokio::test]
async fn transport_policy_reaches_local_file_tools() {
    let mock = MockServer::start();
    let requests = any(&mock);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("App.dmg");
    std::fs::write(&file, b"synthetic").unwrap();
    // The transport policy must win over a permissive client policy.
    let server = Server {
        api: Some(
            ApiClient::with_endpoint(&mock.base_url())
                .unwrap()
                .with_notary_file_policy(LocalFilePolicy::Unrestricted),
        ),
        reviewer: None,
        developer: None,
    };
    let context = Context::for_transport(Some(&LocalFilePolicy::Disabled));
    let error = server
        .call_in("submit_notarization", &json!({"file_path":file}), &context)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("disabled"), "{error}");
    requests.assert_calls(0);
}

#[test]
fn feature_tools_need_their_credential() {
    let bare = Server {
        api: None,
        reviewer: None,
        developer: None,
    };
    let listed = names(&bare.tools());
    for tool in expansion::tools() {
        let name = tool["name"].as_str().unwrap();
        assert!(!listed.iter().any(|n| n == name), "{name}");
    }
    for tool in expansion::reviews::session_tools() {
        let name = tool["name"].as_str().unwrap();
        assert!(!listed.iter().any(|n| n == name), "{name}");
    }
}

#[tokio::test]
async fn initialize_reports_version_and_instructions() {
    let mock = MockServer::start();
    let response = server(&mock)
        .dispatch(
            &json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}),
            &Session::default(),
        )
        .await
        .unwrap();
    let result = &response["result"];
    assert_eq!(
        result["serverInfo"]["version"],
        asc_mcp::protocol::version()
    );
    assert!(
        asc_mcp::protocol::version().starts_with(env!("CARGO_PKG_VERSION")),
        "{response}"
    );
    assert!(
        result["instructions"]
            .as_str()
            .unwrap()
            .contains("untrusted")
    );
}
