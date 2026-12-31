#![cfg(unix)]
//! The state read after a write is reported only when it is unambiguous and
//! belongs to the requested version.
mod cancel_common;
mod release_common;
use asc_mcp::release::{self, cancel};
use cancel_common::{confirm_args, held_with, preview_args, version};
use httpmock::MockServer;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// Version bodies that do not establish a state, with the reported reason.
fn unusable() -> Vec<(Value, &'static str)> {
    let state = "/data/attributes/appVersionState";
    let with_store_state = |value: Value| {
        let mut body = version("IOS", "DEVELOPER_REJECTED", "build1");
        body["data"]["attributes"]["appStoreState"] = value;
        body
    };
    let mut stateless = cancel_common::held();
    stateless["data"]["attributes"]
        .as_object_mut()
        .unwrap()
        .remove("appVersionState");
    vec![
        (
            held_with("/data/id", json!("v2")),
            "release_target_mismatch",
        ),
        (
            held_with("/data/id", Value::Null),
            "release_target_mismatch",
        ),
        (
            held_with("/data/type", json!("builds")),
            "release_target_mismatch",
        ),
        (json!({}), "release_target_mismatch"),
        (stateless, "release_state_missing"),
        (held_with(state, json!(7)), "release_state_invalid"),
        (held_with(state, Value::Null), "release_state_invalid"),
        (with_store_state(json!(["x"])), "release_state_invalid"),
        (
            with_store_state(json!("READY_FOR_SALE")),
            "release_state_conflict",
        ),
    ]
}

/// Cancels a held version; every read after the DELETE returns `after`.
async fn cancel_then_read(after: Value) -> [Value; 2] {
    let server = MockServer::start_async().await;
    let deleted = Arc::new(AtomicBool::new(false));
    let seen = deleted.clone();
    let write = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::DELETE);
            then.respond_with(move |_: &httpmock::HttpMockRequest| {
                seen.store(true, Ordering::SeqCst);
                httpmock::HttpMockResponse::builder().status(204).build()
            });
        })
        .await;
    server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/v1/appStoreVersions/v1");
            then.respond_with(move |_: &httpmock::HttpMockRequest| {
                let body = if deleted.load(Ordering::SeqCst) {
                    after.to_string()
                } else {
                    cancel_common::held().to_string()
                };
                httpmock::HttpMockResponse::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(body)
                    .build()
            });
        })
        .await;
    let root = tempfile::tempdir().unwrap();
    let client = cancel_common::client(&server);
    let token = cancel_common::prepare(&client, root.path()).await;
    let done = cancel::call(&client, root.path(), &confirm_args(&token)).await;
    let recorded = cancel::call(&client, root.path(), &preview_args()).await;
    write.assert_calls_async(1).await;
    [done.unwrap(), recorded.unwrap()]
}

#[tokio::test]
async fn an_unusable_read_back_keeps_the_acceptance_and_reports_no_state() {
    for (body, reason) in unusable() {
        let results = cancel_then_read(body.clone()).await;
        let statuses = ["release_cancel_accepted", "release_cancel_attempt_recorded"];
        for (result, status) in results.iter().zip(statuses) {
            assert_eq!(result["status"], status, "{body}");
            assert_eq!(result["observed_state"], Value::Null, "{body}");
            assert_eq!(result["observation_error"], reason, "{body}");
        }
    }
}

#[tokio::test]
async fn agreeing_states_are_reported() {
    let mut body = version("IOS", "DEVELOPER_REJECTED", "build1");
    body["data"]["attributes"]["appStoreState"] = json!("DEVELOPER_REJECTED");
    for result in cancel_then_read(body).await {
        assert_eq!(result["observed_state"], "DEVELOPER_REJECTED");
        assert!(result.get("observation_error").is_none());
    }
}

#[tokio::test]
async fn a_recorded_release_reports_no_unusable_state_either() {
    let server = MockServer::start_async().await;
    let first = release_common::get(&server, "v1", release_common::ready("v1")).await;
    release_common::post(&server, 201, Some(release_common::created())).await;
    let root = tempfile::tempdir().unwrap();
    let client = cancel_common::client(&server);
    let token = release_common::prepare(&client, root.path()).await;
    let done = release::call(&client, root.path(), &confirm_args(&token)).await;
    assert_eq!(done.unwrap()["status"], "release_request_created");
    first.delete_async().await;
    for (body, reason) in unusable() {
        let read = release_common::get(&server, "v1", body.clone()).await;
        let result = release::call(&client, root.path(), &preview_args())
            .await
            .unwrap();
        assert_eq!(result["status"], "release_attempt_recorded", "{body}");
        assert!(result.get("observed_state").is_none(), "{body}");
        assert_eq!(result["observation_error"], reason, "{body}");
        read.delete_async().await;
    }
}
