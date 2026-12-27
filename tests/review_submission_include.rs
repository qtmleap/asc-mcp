use asc_mcp::client::ApiClient;
use asc_mcp::protocol::{Server, Session};
use httpmock::prelude::*;
use serde_json::{Value, json};

fn call_tool(name: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": name,
            "arguments": arguments,
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {}
            }
        }
    })
}

fn assert_no_experiment_v2_collision(include: &str) {
    let items: Vec<&str> = include.split(',').collect();
    assert!(
        !(items.contains(&"appStoreVersionExperiment")
            && items.contains(&"appStoreVersionExperimentV2")),
        "include must not contain both appStoreVersionExperiment and appStoreVersionExperimentV2: {include}"
    );
}

#[tokio::test]
async fn submit_review_submission_preview_omits_conflicting_experiment_v2_include() {
    let host = MockServer::start_async().await;
    host.mock_async(|when, then| {
        when.method(GET)
            .path("/v1/reviewSubmissions/sub-1")
            .query_param("include", "app");
        then.status(200).json_body(json!({
            "data": {
                "type": "reviewSubmissions",
                "id": "sub-1",
                "attributes": { "platform": "IOS", "state": "READY_FOR_REVIEW" },
                "relationships": { "app": { "data": { "type": "apps", "id": "app-1" } } }
            },
            "included": [{
                "type": "apps",
                "id": "app-1",
                "attributes": { "name": "Kotatsu", "bundleId": "work.tkgstrator.jellyfin" }
            }]
        }));
    })
    .await;
    let items_mock = host
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/reviewSubmissions/sub-1/items")
                .is_true(|req| {
                    let include = req
                        .uri()
                        .query()
                        .and_then(|q| {
                            url::form_urlencoded::parse(q.as_bytes())
                                .find(|(k, _)| k == "include")
                                .map(|(_, v)| v.into_owned())
                        })
                        .unwrap_or_default();
                    assert_no_experiment_v2_collision(&include);
                    include.contains("appStoreVersion")
                        && include.contains("appStoreVersionExperiment")
                        && !include.contains("appStoreVersionExperimentV2")
                });
            then.status(200).json_body(json!({
                "data": [{
                    "type": "reviewSubmissionItems",
                    "id": "item-1",
                    "attributes": { "state": "READY_FOR_REVIEW" },
                    "relationships": {
                        "appStoreVersion": { "data": { "type": "appStoreVersions", "id": "ver-1" } }
                    }
                }],
                "included": [{
                    "type": "appStoreVersions",
                    "id": "ver-1",
                    "attributes": { "versionString": "1.4.1", "platform": "IOS" }
                }]
            }));
        })
        .await;

    let server = Server {
        api: Some(ApiClient::with_endpoint(&host.base_url()).unwrap()),
        reviewer: None,
        developer: None,
    };
    let reply = server
        .dispatch(
            &call_tool(
                "submit_review_submission",
                json!({ "review_submission_id": "sub-1", "dry_run": true }),
            ),
            &Session::default(),
        )
        .await
        .unwrap();
    let result = &reply["result"];
    assert_ne!(result["isError"], true, "unexpected error: {reply}");
    assert_eq!(result["structuredContent"]["status"], "preview");
    items_mock.assert_calls_async(1).await;
}
