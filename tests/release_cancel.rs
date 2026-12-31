#![cfg(unix)]
//! `cancel_app_store_version_release`: preview, target checks and success.
mod cancel_common;
use asc_mcp::release::{self, cancel};
use cancel_common::*;
use httpmock::MockServer;
use serde_json::{Value, json};

#[test]
fn schema_and_annotations_declare_the_contract() {
    let tool = cancel::tool();
    assert_eq!(tool["name"], "cancel_app_store_version_release");
    assert_eq!(
        tool["title"],
        "Cancel manually held App Store version release"
    );
    assert_eq!(tool["inputSchema"], release::tool()["inputSchema"]);
    assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    assert_eq!(
        tool["inputSchema"]["properties"]["dry_run"]["default"],
        true
    );
    assert_eq!(
        tool["annotations"],
        json!({"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":true})
    );
}

#[tokio::test]
async fn preview_reads_only_and_returns_the_exact_target() {
    let server = MockServer::start_async().await;
    let get = get(&server, held()).await;
    let write = any_write(&server).await;
    let root = tempfile::tempdir().unwrap();
    let mut explicit = preview_args();
    explicit["dry_run"] = json!(true);
    for args in [preview_args(), explicit] {
        let result = cancel::call(&client(&server), root.path(), &args)
            .await
            .unwrap();
        assert_eq!(result["status"], "prepared");
        assert_eq!(result["write_performed"], false);
        assert_eq!(
            result["target"],
            json!({"app_id":"app1","version_id":"v1","expected_version_string":"1.2.3",
                "expected_build_id":"build1","submission_id":SUBMISSION,"platform":"IOS"})
        );
        assert_eq!(result["observed_state"], PENDING);
        assert_eq!(result["proposed_change"]["from"], PENDING);
        assert_eq!(result["proposed_change"]["to"], "DEVELOPER_REJECTED");
        assert_eq!(
            result["requests"],
            json!([{"method":"DELETE","path":"/v1/appStoreVersionSubmissions/sub1"}])
        );
        let token = result["confirmation_token"].as_str().unwrap();
        assert!(token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(result["human_approval_attested"], false);
        let warning = result["warning"].as_str().unwrap();
        for part in [
            "App Review approval",
            "DEVELOPER_REJECTED",
            "new review submission",
            "not human approval",
        ] {
            assert!(warning.contains(part), "{part}");
        }
        // The token itself is never stored.
        let stored = std::fs::read_to_string(receipt_path(root.path())).unwrap();
        assert!(!stored.contains(token));
        let receipt: Value = serde_json::from_str(&stored).unwrap();
        let lifetime =
            receipt["expires_at"].as_u64().unwrap() - receipt["issued_at"].as_u64().unwrap();
        assert_eq!(lifetime, 900);
    }
    get.assert_calls_async(2).await;
    write.assert_calls_async(0).await;
}

#[tokio::test]
async fn confirmation_deletes_the_submission_and_reads_the_state_back() {
    for platform in ["IOS", "MAC_OS", "TV_OS", "VISION_OS"] {
        for status in [204, 200] {
            let server = MockServer::start_async().await;
            let first = get(&server, version(platform, PENDING, "build1")).await;
            let root = tempfile::tempdir().unwrap();
            let client = client(&server);
            let token = prepare(&client, root.path()).await;
            first.delete_async().await;

            // The state follows the DELETE, so a read-back made too early fails.
            let deleted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let seen = deleted.clone();
            let write = server
                .mock_async(|when, then| {
                    when.method(httpmock::Method::DELETE)
                        .path("/v1/appStoreVersionSubmissions/sub1");
                    then.respond_with(move |_: &httpmock::HttpMockRequest| {
                        seen.store(true, std::sync::atomic::Ordering::SeqCst);
                        httpmock::HttpMockResponse::builder().status(status).build()
                    });
                })
                .await;
            let platform_name = platform.to_owned();
            let reads = server
                .mock_async(|when, then| {
                    when.method(httpmock::Method::GET)
                        .path("/v1/appStoreVersions/v1");
                    then.respond_with(move |_: &httpmock::HttpMockRequest| {
                        let state = if deleted.load(std::sync::atomic::Ordering::SeqCst) {
                            "DEVELOPER_REJECTED"
                        } else {
                            PENDING
                        };
                        httpmock::HttpMockResponse::builder()
                            .status(200)
                            .header("content-type", "application/json")
                            .body(version(&platform_name, state, "build1").to_string())
                            .build()
                    });
                })
                .await;
            let result = cancel::call(&client, root.path(), &confirm_args(&token))
                .await
                .unwrap();
            assert_eq!(result["status"], "release_cancel_accepted", "{platform}");
            assert_eq!(result["observed_state"], "DEVELOPER_REJECTED");
            assert_eq!(result["target"]["platform"], platform);
            assert_eq!(result["target"]["submission_id"], SUBMISSION);
            reads.assert_calls_async(2).await;
            write.assert_calls_async(1).await;
        }
    }
}

#[tokio::test]
async fn a_failed_read_back_does_not_hide_the_accepted_cancellation() {
    let server = MockServer::start_async().await;
    let first = get(&server, held()).await;
    let root = tempfile::tempdir().unwrap();
    let client = client(&server);
    let token = prepare(&client, root.path()).await;
    first.delete_async().await;
    let deleted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = deleted.clone();
    let write = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::DELETE);
            then.respond_with(move |_: &httpmock::HttpMockRequest| {
                seen.store(true, std::sync::atomic::Ordering::SeqCst);
                httpmock::HttpMockResponse::builder().status(204).build()
            });
        })
        .await;
    server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET);
            then.respond_with(move |_: &httpmock::HttpMockRequest| {
                let response = httpmock::HttpMockResponse::builder();
                if deleted.load(std::sync::atomic::Ordering::SeqCst) {
                    return response.status(403).build();
                }
                response.status(200).body(held().to_string()).build()
            });
        })
        .await;
    let result = cancel::call(&client, root.path(), &confirm_args(&token))
        .await
        .unwrap();
    assert_eq!(result["status"], "release_cancel_accepted");
    assert_eq!(result["observed_state"], Value::Null);
    assert_eq!(result["observation_error"], "read_failed");
    write.assert_calls_async(1).await;
}

#[tokio::test]
async fn every_target_mismatch_stops_both_steps() {
    let attribute =
        |name: &str, value: &str| held_with(&format!("/data/attributes/{name}"), json!(value));
    let relationship =
        |name: &str, value: Value| held_with(&format!("/data/relationships/{name}/data"), value);
    let submission = |value: Value| relationship("appStoreVersionSubmission", value);
    let mut unlinked = held();
    unlinked["data"]["relationships"]
        .as_object_mut()
        .unwrap()
        .remove("appStoreVersionSubmission");
    let mut conflicting = held();
    conflicting["data"]["attributes"]["appStoreState"] = json!("READY_FOR_SALE");

    let missing = "cancel_release_submission_missing";
    let not_pending = "release_state_not_pending";
    let mismatch = "release_target_mismatch";
    let unrelated = "release_relationship_mismatch";
    let cases = [
        (attribute("appVersionState", "READY_FOR_SALE"), not_pending),
        (
            attribute("appVersionState", "WAITING_FOR_REVIEW"),
            not_pending,
        ),
        (
            attribute("appVersionState", "DEVELOPER_REJECTED"),
            not_pending,
        ),
        (conflicting, "release_state_conflict"),
        (attribute("platform", "WATCH_OS"), mismatch),
        (attribute("releaseType", "AFTER_APPROVAL"), mismatch),
        (attribute("versionString", "9.9.9"), mismatch),
        (held_with("/data/id", json!("v2")), mismatch),
        (held_with("/data/type", json!("apps")), mismatch),
        (
            relationship("app", json!({"type":"apps","id":"app2"})),
            unrelated,
        ),
        (
            relationship("build", json!({"type":"builds","id":"build2"})),
            unrelated,
        ),
        (relationship("build", Value::Null), unrelated),
        (unlinked, missing),
        (submission(Value::Null), missing),
        (
            submission(json!({"type":"reviewSubmissions","id":"sub1"})),
            missing,
        ),
        (
            submission(json!({"type":"appStoreVersionSubmissions"})),
            missing,
        ),
        (
            submission(json!({"type":"appStoreVersionSubmissions","id":""})),
            missing,
        ),
        (
            submission(json!({"type":"appStoreVersionSubmissions","id":7})),
            missing,
        ),
        (
            submission(json!({"type":"appStoreVersionSubmissions","id":"../apps/app1"})),
            missing,
        ),
        (
            submission(json!({"type":"appStoreVersionSubmissions","id":".."})),
            missing,
        ),
    ];
    let ready = MockServer::start_async().await;
    get(&ready, held()).await;
    for (body, expected) in cases {
        let server = MockServer::start_async().await;
        get(&server, body.clone()).await;
        let write = any_write(&server).await;
        let root = tempfile::tempdir().unwrap();
        let client = client(&server);
        let preview = error(&client, root.path(), &preview_args()).await;
        assert_eq!(preview, expected, "{body}");
        // The same drift after a good preview stops the confirmation.
        let token = prepare(&cancel_common::client(&ready), root.path()).await;
        let confirm = error(&client, root.path(), &confirm_args(&token)).await;
        assert_eq!(confirm, expected, "{body}");
        write.assert_calls_async(0).await;
    }
}

#[tokio::test]
async fn wrong_expectations_and_malformed_arguments_send_no_write() {
    let server = MockServer::start_async().await;
    let get = get(&server, held()).await;
    let write = any_write(&server).await;
    let root = tempfile::tempdir().unwrap();
    let client = client(&server);
    for (key, value) in [
        ("app_id", "app2"),
        ("expected_build_id", "build2"),
        ("expected_version_string", "1.2.4"),
    ] {
        let mut args = preview_args();
        args[key] = json!(value);
        error(&client, root.path(), &args).await;
    }
    get.assert_calls_async(3).await;

    // Refused before any request.
    let mut bad = vec![
        json!([]),
        confirm_args("short"),
        confirm_args(&"Z".repeat(64)),
    ];
    let mut token_without_confirm = confirm_args(&"a".repeat(64));
    token_without_confirm["dry_run"] = json!(true);
    bad.push(token_without_confirm.clone());
    token_without_confirm
        .as_object_mut()
        .unwrap()
        .remove("dry_run");
    bad.push(token_without_confirm);
    for (key, value) in [
        ("dry_run", json!(false)),
        ("dry_run", json!("false")),
        ("confirmation_token", Value::Null),
        ("extra", json!(1)),
        ("version_id", json!("../v1")),
        ("app_id", json!("")),
    ] {
        let mut args = preview_args();
        args[key] = value;
        bad.push(args);
    }
    for args in bad {
        error(&client, root.path(), &args).await;
    }
    get.assert_calls_async(3).await;
    write.assert_calls_async(0).await;
}
