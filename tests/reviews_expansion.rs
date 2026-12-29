//! Offline tests of the official-API review tools against a loopback mock.
use asc_mcp::{client::ApiClient, expansion::reviews};
use httpmock::{Method::GET, MockServer};
use serde_json::{Value, json};

const LIST: &str = "list_unanswered_customer_reviews";
const CONTEXT: &str = "get_review_submission_context";

async fn call(server: &MockServer, name: &str, args: Value) -> anyhow::Result<Value> {
    let client = ApiClient::with_endpoint(&server.base_url())?;
    Ok(reviews::handle(&client, name, &args).await?.unwrap())
}

#[tokio::test]
async fn unanswered_view_separates_unpublished_responses() {
    let server = MockServer::start();
    let next = format!(
        "{}/v1/apps/111/customerReviews?cursor=abc&exists%5BpublishedResponse%5D=false&include=response",
        server.base_url()
    );
    let first = server.mock(|w, t| {
        w.method(GET)
            .path("/v1/apps/111/customerReviews")
            .query_param("exists[publishedResponse]", "false")
            .query_param("include", "response")
            .query_param("filter[rating]", "1,2")
            .query_param("filter[territory]", "JPN")
            .query_param("sort", "createdDate")
            .query_param("limit", "2");
        t.json_body(json!({"data":[
            {"type":"customerReviews","id":"r1","attributes":{"rating":1,"title":"T","body":"B"},"relationships":{"response":{"links":{}}}},
            {"type":"customerReviews","id":"r2","attributes":{"rating":2},"relationships":{"response":{"data":{"type":"customerReviewResponses","id":"p1"}}}}],
            "included":[{"type":"customerReviewResponses","id":"p1","attributes":{"state":"PENDING_PUBLISH"}}],
            "links":{"next":next},"meta":{"paging":{"total":3}}}));
    });
    let second = server.mock(|w, t| {
        w.method(GET)
            .path("/v1/apps/111/customerReviews")
            .query_param("cursor", "abc");
        t.json_body(
            json!({"data":[{"type":"customerReviews","id":"r3","attributes":{"rating":1}}]}),
        );
    });
    let args = json!({"app_id":"111","ratings":[1,2],"territory":"JPN","limit":2});
    let page = call(&server, LIST, args).await.unwrap();
    first.assert_calls(1);
    assert_eq!(page["unanswered"][0]["review_id"], "r1");
    assert_eq!(page["unanswered_count"], 1);
    let pending = &page["response_not_published"][0];
    assert_eq!(pending["response_state"], "PENDING_PUBLISH");
    assert_eq!(page["complete"], false);
    assert_eq!(page["matching_total"], 3);
    let args = json!({"app_id":"111","cursor":page["next_cursor"]});
    let page = call(&server, LIST, args).await.unwrap();
    second.assert_calls(1);
    assert_eq!(page["unanswered"][0]["review_id"], "r3");
    assert_eq!(page["complete"], true);
}

#[tokio::test]
async fn invalid_arguments_and_foreign_cursors_send_nothing() {
    let server = MockServer::start();
    let any = server.mock(|w, t| {
        w.method(GET);
        t.json_body(json!({"data":[]}));
    });
    let cursor = |path: &str, query: &str| format!("{}{path}?{query}", server.base_url());
    let good = "exists%5BpublishedResponse%5D=false&include=response";
    let own = "/v1/apps/111/customerReviews";
    for args in [
        json!({}),
        json!({"app_id":"1/2"}),
        json!({"app_id":"111","rating":1}),
        json!({"app_id":"111","ratings":[6]}),
        json!({"app_id":"111","ratings":[]}),
        json!({"app_id":"111","territory":"jpn"}),
        json!({"app_id":"111","sort":"body"}),
        json!({"app_id":"111","limit":201}),
        json!({"app_id":"111","cursor":cursor("/v1/apps/222/customerReviews",good)}),
        json!({"app_id":"111","cursor":cursor(own,"include=response")}),
        json!({"app_id":"111","cursor":cursor(own,"exists%5BpublishedResponse%5D=true&include=response")}),
        json!({"app_id":"111","cursor":format!("https://evil.example{own}?{good}")}),
        json!({"app_id":"111","limit":5,"cursor":cursor(own,good)}),
    ] {
        assert!(call(&server, LIST, args.clone()).await.is_err(), "{args}");
    }
    any.assert_calls(0);
}

#[tokio::test]
async fn submission_context_reads_items_across_pages_and_missing_builds() {
    let server = MockServer::start();
    server.mock(|w, t| {
        w.method(GET).path("/v1/reviewSubmissions/s1");
        t.json_body(
            json!({"data":{"type":"reviewSubmissions","id":"s1","attributes":{"state":"COMPLETE"},
            "relationships":{"app":{"data":{"type":"apps","id":"111"}}}}}),
        );
    });
    let next = format!(
        "{}/v1/reviewSubmissions/s1/items?cursor=abc",
        server.base_url()
    );
    server.mock(|w, t| {
        w.method(GET)
            .path("/v1/reviewSubmissions/s1/items")
            .query_param("limit", "200");
        t.json_body(json!({"data":[{"type":"reviewSubmissionItems","id":"i1","attributes":{"state":"APPROVED"},
            "relationships":{"appStoreVersion":{"data":{"type":"appStoreVersions","id":"v1"}}}}],"links":{"next":next}}));
    });
    server.mock(|w, t| {
        w.method(GET)
            .path("/v1/reviewSubmissions/s1/items")
            .query_param("cursor", "abc");
        t.json_body(json!({"data":[{"type":"reviewSubmissionItems","id":"i2","attributes":{"state":"REJECTED"}}]}));
    });
    server.mock(|w, t| {
        w.method(GET).path("/v1/appStoreVersions/v1/build");
        t.json_body(json!({"data":null}));
    });
    let args = json!({"app_id":"111","review_submission_id":"s1"});
    let out = call(&server, CONTEXT, args).await.unwrap();
    assert_eq!(out["items"].as_array().unwrap().len(), 2);
    assert_eq!(out["items"][1]["target"], Value::Null);
    assert_eq!(out["builds"][0]["status"], "no_build");
    assert_eq!(out["complete"], false);
    assert!(
        out["incomplete_reasons"][0]
            .as_str()
            .unwrap()
            .starts_with("unknown_item_target")
    );
    let foreign = json!({"app_id":"222","review_submission_id":"s1"});
    assert!(call(&server, CONTEXT, foreign).await.is_err());
}

#[tokio::test]
async fn descriptors_are_read_only_and_unknown_names_pass_through() {
    let tools = reviews::tools();
    assert_eq!(tools.len(), 7);
    let write_tools = [
        "sync_customer_reviews",
        "check_all_customer_reviews",
        "acknowledge_customer_reviews",
    ];
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        let expected_ro = !write_tools.contains(&name);
        assert_eq!(tool["annotations"]["readOnlyHint"], expected_ro, "{name}");
        assert_eq!(tool["inputSchema"]["additionalProperties"], false, "{name}");
    }
    let client = ApiClient::with_endpoint("http://127.0.0.1:1").unwrap();
    let other = reviews::handle(&client, "list_apps", &json!({})).await;
    assert!(other.unwrap().is_none());
    let session: Vec<_> = reviews::session_tools()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        session,
        [
            "check_all_reviewer_updates",
            "download_review_attachment",
            "get_rejection_action_plan",
            "check_reviewer_api_drift"
        ]
    );
}
