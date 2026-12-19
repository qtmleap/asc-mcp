//! List, status and submit-and-wait flows.
mod notary_common;
use asc_mcp::notary::submit_notarization_with_config;
use httpmock::{Method::GET, MockServer};
use notary_common::*;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn structured(result: &Value) -> &Value {
    assert_eq!(result["isError"], false, "{result}");
    &result["structuredContent"]
}

fn entry(id: &str, status: &str) -> Value {
    json!({"id":id,"type":"submissions","attributes":{"status":status,"name":"x.zip","createdDate":"2026-01-01T00:00:00.000Z"}})
}

#[tokio::test]
async fn list_filters_limits_and_maps_404_to_empty() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let server = fx.server(&notary, &s3);
    let list = notary
        .mock_async(|when, then| {
            when.method(GET)
                .path("/notary/v2/submissions")
                .header("authorization", "Bearer offline-test-token");
            then.status(200).json_body(json!({"data":[
                entry("00000000-0000-4000-8000-000000000001", "Accepted"),
                entry("00000000-0000-4000-8000-000000000002", "Invalid"),
                entry("00000000-0000-4000-8000-000000000003", "Accepted"),
                entry("00000000-0000-4000-8000-000000000004", "Accepted")]}));
        })
        .await;
    let all = dispatch_tool(&server, "list_notarizations", json!({})).await;
    let all = structured(&all);
    assert_eq!(
        (all["count"].as_u64(), all["apple_history_limit"].as_u64()),
        (Some(4), Some(100))
    );
    let some = dispatch_tool(
        &server,
        "list_notarizations",
        json!({"status":"Accepted","limit":2}),
    )
    .await;
    let some = structured(&some);
    assert_eq!(some["count"], 2);
    assert!(
        some["submissions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["status"] == "Accepted")
    );
    assert_eq!(
        some["submissions"][1]["submission_id"],
        "00000000-0000-4000-8000-000000000003"
    );
    let bad = dispatch_tool(&server, "list_notarizations", json!({"status":"Bogus"})).await;
    assert_eq!(bad["isError"], true);
    list.delete_async().await;
    notary
        .mock_async(|when, then| {
            when.method(GET).path("/notary/v2/submissions");
            then.status(404)
                .json_body(json!({"errors":[{"code":"NOT_FOUND","detail":"none"}]}));
        })
        .await;
    let empty = dispatch_tool(&server, "list_notarizations", json!({})).await;
    assert_eq!(structured(&empty)["submissions"], json!([]));
}

#[tokio::test]
async fn status_accepts_uppercase_uuid() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let status = status_mock(&notary, 200, "Accepted").await;
    let server = fx.server(&notary, &s3);
    let out = dispatch_tool(
        &server,
        "get_notarization_status",
        json!({"submission_id": ID.to_uppercase()}),
    )
    .await;
    let out = structured(&out);
    assert_eq!(
        (
            out["submission_id"].as_str(),
            out["status"].as_str(),
            out["is_terminal"].as_bool()
        ),
        (Some(ID), Some("Accepted"), Some(true))
    );
    status.assert_calls_async(1).await;
}

#[tokio::test]
async fn wait_false_status_failure_keeps_submission_without_fabricating_status() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let path = upload_ok(&fx, &notary, &s3).await;
    let status = status_mock(&notary, 500, "ignored").await;
    let client = fx.client(&notary, &s3);
    let out =
        submit_notarization_with_config(&client, &json!({"file_path": path}), &fx.policy, &fast())
            .await
            .unwrap();
    assert_eq!(out["submission_id"], ID);
    assert!(out["status"].is_null(), "{out}");
    assert!(out["status_warning"].as_str().unwrap().contains(ID));
    status.assert_calls_async(3).await;
}

#[tokio::test]
async fn wait_polls_until_accepted() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let path = upload_ok(&fx, &notary, &s3).await;
    let seq = Sequence::start(
        &notary,
        vec![
            (200, status_body("In Progress")),
            (200, status_body("In Progress")),
            (200, status_body("Accepted")),
        ],
    )
    .await;
    let client = fx.client(&notary, &s3);
    let args = json!({"file_path": path, "wait": true});
    let cfg = fast();
    let (out, _) = tokio::join!(
        submit_notarization_with_config(&client, &args, &fx.policy, &cfg),
        seq.drive()
    );
    let out = out.unwrap();
    assert_eq!(
        (
            out["status"].as_str(),
            out["timed_out"].as_bool(),
            out["is_terminal"].as_bool()
        ),
        (Some("Accepted"), Some(false), Some(true))
    );
    assert!(out["polls"].as_u64().unwrap() >= 3);
    assert!(out.get("issues").is_none());
}

#[tokio::test]
async fn invalid_fetches_log_summary_without_leaking_log_url() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let path = upload_ok(&fx, &notary, &s3).await;
    let logs = MockServer::start_async().await;
    let (url, file) = log_file(&logs, invalid_log()).await;
    logs_mock(&notary, &url).await;
    let seq = Sequence::start(
        &notary,
        vec![
            (200, status_body("In Progress")),
            (200, status_body("Invalid")),
        ],
    )
    .await;
    let client = fx.client(&notary, &s3);
    let args = json!({"file_path": path, "wait": true});
    let cfg = fast();
    let (out, _) = tokio::join!(
        submit_notarization_with_config(&client, &args, &fx.policy, &cfg),
        seq.drive()
    );
    let out = out.unwrap();
    assert_eq!(out["status"], "Invalid");
    assert_eq!(
        (out["status_code"].as_i64(), out["issue_count"].as_u64()),
        (Some(4000), Some(1))
    );
    assert!(
        out["issues"][0]["message"]
            .as_str()
            .unwrap()
            .contains("Developer ID")
    );
    assert!(out.get("developer_log_url").is_none() && out.get("log_fetch_warning").is_none());
    let text = out.to_string();
    assert!(
        !text.contains(TOKEN) && !text.contains("dev-log.json"),
        "{text}"
    );
    file.assert_calls_async(1).await;
}

#[tokio::test]
async fn invalid_with_failing_logs_endpoint_reports_warning() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let path = upload_ok(&fx, &notary, &s3).await;
    let logs = notary
        .mock_async(|when, then| {
            when.method(GET)
                .path(format!("/notary/v2/submissions/{ID}/logs"));
            then.status(500);
        })
        .await;
    let seq = Sequence::start(
        &notary,
        vec![
            (200, status_body("In Progress")),
            (200, status_body("Invalid")),
        ],
    )
    .await;
    let client = fx.client(&notary, &s3);
    let args = json!({"file_path": path, "wait": true});
    let cfg = fast();
    let (out, _) = tokio::join!(
        submit_notarization_with_config(&client, &args, &fx.policy, &cfg),
        seq.drive()
    );
    let out = out.unwrap();
    assert_eq!(out["status"], "Invalid");
    assert!(
        out["log_fetch_warning"].as_str().unwrap().contains(ID),
        "{out}"
    );
    assert!(out.get("issues").is_none());
    logs.assert_calls_async(3).await;
}

#[tokio::test]
async fn unknown_status_stops_polling_promptly() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let path = upload_ok(&fx, &notary, &s3).await;
    let status = status_mock(&notary, 200, "NeedsManualReview").await;
    let client = fx.client(&notary, &s3);
    let started = Instant::now();
    let out = submit_notarization_with_config(
        &client,
        &json!({"file_path": path, "wait": true}),
        &fx.policy,
        &fast(),
    )
    .await
    .unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(
        (
            out["status"].as_str(),
            out["unknown_status"].as_bool(),
            out["timed_out"].as_bool()
        ),
        (Some("NeedsManualReview"), Some(true), Some(false))
    );
    assert!(out["message"].as_str().unwrap().contains("unrecognized"));
    status.assert_calls_async(1).await;
}

#[tokio::test]
async fn polling_timeout_returns_structured_result() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let path = upload_ok(&fx, &notary, &s3).await;
    status_mock(&notary, 200, "In Progress").await;
    let client = fx.client(&notary, &s3);
    let cfg = asc_mcp::notary::SubmitConfig {
        poll_interval: Some(Duration::from_millis(30)),
        poll_timeout: Some(Duration::from_millis(250)),
        ..Default::default()
    };
    let out = submit_notarization_with_config(
        &client,
        &json!({"file_path": path, "wait": true}),
        &fx.policy,
        &cfg,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            out["timed_out"].as_bool(),
            out["submission_id"].as_str(),
            out["status"].as_str()
        ),
        (Some(true), Some(ID), Some("In Progress"))
    );
    assert!(
        out["message"]
            .as_str()
            .unwrap()
            .contains("get_notarization_status")
    );
}
