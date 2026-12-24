//! S5 + L3 through the real MCP pipeline, against a local mock only.
use asc_mcp::{
    client::ApiClient,
    protocol::{Server, Session},
};
use httpmock::{Method::GET, Method::PATCH, MockServer};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

fn server(mock: &MockServer) -> Server {
    Server {
        api: Some(ApiClient::with_endpoint(&mock.base_url()).unwrap()),
        reviewer: None,
        developer: None,
    }
}

async fn call(server: &Server, name: &str, arguments: Value) -> Value {
    let session = Session::default();
    session.initialized.store(true, Ordering::Release);
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":name,"arguments":arguments}});
    server.dispatch(&request, &session).await.unwrap()["result"].clone()
}

#[tokio::test]
async fn review_detail_password_never_reaches_reads_or_updates() {
    let mock = MockServer::start();
    let body = json!({"data":{"type":"appStoreReviewDetails","id":"D1",
        "attributes":{"demoAccountName":"demo","demoAccountPassword":"SENTINELpw"}}});
    let reply = body.clone();
    mock.mock(|when, then| {
        when.method(GET);
        then.status(200).json_body(reply);
    });
    let patch = mock.mock(|when, then| {
        when.method(PATCH).body_includes("SENTINELnew");
        then.status(200).json_body(body);
    });
    let server = server(&mock);
    let read = call(
        &server,
        "get_app_store_review_detail",
        json!({"version_id":"V1"}),
    )
    .await;
    let update = call(
        &server,
        "update_app_store_review_detail",
        json!({"detail_id":"D1","demo_account_password":"SENTINELnew"}),
    )
    .await;
    patch.assert();
    for result in [read, update] {
        assert_eq!(result["isError"], false, "{result}");
        assert!(!result.to_string().contains("SENTINEL"), "{result}");
    }
}

#[tokio::test]
async fn a_large_app_list_is_delivered_completely_in_bounded_chunks() {
    let mock = MockServer::start();
    let apps: Vec<Value> = (0..60)
        .map(
            |i| json!({"type":"apps","id":format!("A{i}"),"attributes":{"name":"n".repeat(1_500)}}),
        )
        .collect();
    let next = format!("{}/v1/apps?cursor=next", mock.base_url());
    let page = json!({"data":apps,"links":{
        "self":format!("{}/v1/apps?limit=60", mock.base_url()),"next":next}});
    let upstream = mock.mock(|when, then| {
        when.method(GET).path("/v1/apps");
        then.status(200).json_body(page);
    });
    let server = server(&mock);
    let mut arguments = json!({"limit":60});
    let mut seen = Vec::new();
    let mut calls = 0;
    loop {
        let result = call(&server, "list_apps", arguments.clone()).await;
        calls += 1;
        assert_eq!(result["isError"], false, "{result}");
        let data = &result["structuredContent"];
        assert!(data.to_string().len() <= asc_mcp::output::DEFAULT_MAX_BYTES);
        for app in data["data"].as_array().unwrap() {
            seen.push(app["id"].as_str().unwrap().to_owned());
        }
        if data["truncated"] != true {
            assert_eq!(data["next_cursor"], next);
            break;
        }
        arguments = json!({"cursor":data["next_cursor"]});
        assert!(calls < 10);
    }
    let expected: Vec<String> = (0..60).map(|i| format!("A{i}")).collect();
    assert_eq!(seen, expected);
    assert!(calls > 1);
    upstream.assert_calls(calls);
}

#[tokio::test]
async fn trimmed_unanswered_reviews_resume_through_the_pipeline() {
    let mock = MockServer::start();
    let reviews: Vec<Value> = (0..50)
        .map(|i| {
            json!({"type":"customerReviews","id":format!("R{i}"),
                "attributes":{"rating":1,"body":"b".repeat(1_500)}})
        })
        .collect();
    let upstream = mock.mock(|when, then| {
        when.method(GET)
            .path("/v1/apps/1/customerReviews")
            .query_param("limit", "50");
        then.status(200)
            .json_body(json!({"data":reviews,"links":{}}));
    });
    let server = server(&mock);
    let mut arguments = json!({"app_id":"1","limit":50});
    let (mut seen, mut calls) = (Vec::new(), 0);
    loop {
        let result = call(
            &server,
            "list_unanswered_customer_reviews",
            arguments.clone(),
        )
        .await;
        calls += 1;
        assert_eq!(result["isError"], false, "{result}");
        let data = &result["structuredContent"];
        let items = data["unanswered"].as_array().unwrap();
        assert_eq!(data["unanswered_count"], items.len());
        seen.extend(
            items
                .iter()
                .map(|r| r["review_id"].as_str().unwrap().to_owned()),
        );
        if data["complete"] == true {
            break;
        }
        arguments = json!({"app_id":"1","cursor":data["next_cursor"]});
        assert!(calls < 10);
    }
    let expected: Vec<String> = (0..50).map(|i| format!("R{i}")).collect();
    assert_eq!(seen, expected);
    assert!(calls > 1);
    upstream.assert_calls(calls);
}
