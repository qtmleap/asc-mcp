//! The action expansion deadline, with a budget short enough to test.
use super::ci_diagnose::run_within;
use crate::client::ApiClient;
use httpmock::{Method::GET, MockServer};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const BUDGET: Duration = Duration::from_secs(3);
const STALL: Duration = Duration::from_secs(20);

async fn mock(server: &MockServer, path: &str, delay: Duration, body: Value) {
    let path = path.to_owned();
    server
        .mock_async(move |when, then| {
            when.method(GET).path(path);
            then.status(200).delay(delay).json_body(body);
        })
        .await;
}

async fn run_with_two_failed_actions(server: &MockServer) -> Value {
    mock(
        server,
        "/v1/ciBuildRuns/r",
        Duration::ZERO,
        json!({"data":{"id":"r","attributes":{}}}),
    )
    .await;
    mock(
        server,
        "/v1/ciBuildRuns/r/actions",
        Duration::ZERO,
        json!({"data":[
            {"id":"a","attributes":{"completionStatus":"FAILED"}},
            {"id":"b","attributes":{"completionStatus":"FAILED"}}
        ]}),
    )
    .await;
    mock(
        server,
        "/v1/ciBuildActions/a/testResults",
        Duration::ZERO,
        json!({"data":[{"attributes":{"name":"t","status":"FAILURE"}}]}),
    )
    .await;
    mock(
        server,
        "/v1/ciBuildActions/a/artifacts",
        Duration::ZERO,
        json!({"data":[]}),
    )
    .await;
    let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
    let started = Instant::now();
    let out = run_within(&client, &json!({"build_run_id":"r"}), BUDGET)
        .await
        .unwrap();
    assert!(started.elapsed() < STALL, "the deadline did not cancel");
    out
}

#[tokio::test]
async fn stalled_read_is_cancelled_and_partial_results_returned() {
    let server = MockServer::start_async().await;
    mock(
        &server,
        "/v1/ciBuildActions/a/issues",
        STALL,
        json!({"data":[]}),
    )
    .await;
    let out = run_with_two_failed_actions(&server).await;
    assert_eq!(out["timed_out"], true);
    assert_eq!(out["truncated"], true);
    assert_eq!(out["omitted_failing_actions"], 1);
    let action = &out["failing_actions"][0];
    assert!(action["issues"]["unavailable"].is_string());
    assert_eq!(action["failed_tests"]["items"][0]["name"], "t");
    assert_eq!(action["artifacts"]["matched"], 0);
}

#[tokio::test]
async fn deadline_between_pages_keeps_the_pages_already_read() {
    let server = MockServer::start_async().await;
    let next = format!("{}/v1/ciBuildActions/a/issues?cursor=2", server.base_url());
    server
        .mock_async(move |when, then| {
            when.method(GET)
                .path("/v1/ciBuildActions/a/issues")
                .query_param("limit", "200");
            then.status(200).json_body(json!({
                "data":[{"attributes":{"issueType":"ERROR","message":"first"}}],
                "links":{"next":next}
            }));
        })
        .await;
    server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/ciBuildActions/a/issues")
                .query_param("cursor", "2");
            then.status(200).delay(STALL).json_body(json!({"data":[]}));
        })
        .await;
    let out = run_with_two_failed_actions(&server).await;
    let issues = &out["failing_actions"][0]["issues"];
    assert_eq!(issues["items"][0]["message"], "first");
    assert_eq!(issues["timed_out"], true);
    assert_eq!(issues["truncated"], true);
}
