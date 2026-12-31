use asc_mcp::{client::ApiClient, protocol::Server};
use serde_json::json;

const RELEASE_TOOLS: [&str; 2] = [
    "release_app_store_version",
    "cancel_app_store_version_release",
];

fn names(server: &Server) -> Vec<String> {
    server
        .tools()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn release_tool_is_listed_only_with_api() {
    let bare = Server {
        api: None,
        reviewer: None,
        developer: None,
    };
    let catalogue = asc_mcp::catalog::tools().len();
    assert_eq!(bare.tools().len(), catalogue);
    for tool_name in RELEASE_TOOLS {
        assert!(!names(&bare).iter().any(|name| name == tool_name));
    }
    let api = Server {
        api: Some(ApiClient::with_endpoint("http://127.0.0.1:9").unwrap()),
        reviewer: None,
        developer: None,
    };
    let listed = names(&api);
    assert_eq!(
        listed.len(),
        catalogue
            + asc_mcp::provisioning::TOOLS_COUNT
            + 1
            + asc_mcp::notary::TOOLS_COUNT
            + 2 * usize::from(cfg!(unix))
            + asc_mcp::expansion::tools().len()
    );
    for tool_name in [
        "create_bundle_id",
        "create_profile",
        "get_profile",
        "delete_profile",
        "upload_build",
        "submit_notarization",
        "list_notarizations",
        "get_notarization_status",
        "get_notarization_log",
        "staple_notarization",
    ] {
        assert!(listed.iter().any(|name| name == tool_name), "{tool_name}");
        assert!(
            !names(&bare).iter().any(|name| name == tool_name),
            "bare server should not expose {tool_name}"
        );
    }
    for tool_name in RELEASE_TOOLS {
        assert_eq!(
            listed.iter().filter(|name| *name == tool_name).count(),
            usize::from(cfg!(unix)),
            "{tool_name}"
        );
    }
}

#[tokio::test]
async fn release_tool_rejects_invalid_arguments_before_network() {
    let api = Server {
        api: Some(ApiClient::with_endpoint("http://127.0.0.1:9").unwrap()),
        reviewer: None,
        developer: None,
    };
    for tool_name in RELEASE_TOOLS {
        assert!(api.call(tool_name, &json!({"app_id":"a"})).await.is_err());
    }
}
