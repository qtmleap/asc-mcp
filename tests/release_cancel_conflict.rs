#![cfg(unix)]
//! An attempted release blocks the cancellation of the same build and the
//! other way round.
mod cancel_common;
mod release_common;
use asc_mcp::release::{self, cancel};
use cancel_common::{confirm_args, preview_args};
use httpmock::MockServer;
use serde_json::json;

const RELEASE_BLOCKED: &str = "release_blocked_by_cancel_attempt";
const CANCEL_BLOCKED: &str = "cancel_release_blocked_by_release_attempt";

/// Both tools can read the held version `v1` with `build1`.
async fn held_server() -> MockServer {
    let server = MockServer::start_async().await;
    cancel_common::get(&server, cancel_common::held()).await;
    release_common::get(&server, "v1", release_common::ready("v1")).await;
    server
}

#[tokio::test]
async fn an_attempted_cancellation_blocks_the_release_of_the_same_build() {
    for (status, outcome) in [(500, "outcome_unknown"), (204, "release_cancel_accepted")] {
        let server = held_server().await;
        let delete = cancel_common::delete(&server, status).await;
        let post = release_common::post(&server, 201, Some(release_common::created())).await;
        let root = tempfile::tempdir().unwrap();
        let client = cancel_common::client(&server);
        let release_token = release_common::prepare(&client, root.path()).await;
        let cancel_token = cancel_common::prepare(&client, root.path()).await;
        let done = cancel::call(&client, root.path(), &confirm_args(&cancel_token)).await;
        assert_eq!(done.unwrap()["status"], outcome);
        for args in [confirm_args(&release_token), preview_args()] {
            let refused = release::call(&client, root.path(), &args).await;
            assert_eq!(refused.unwrap_err().to_string(), RELEASE_BLOCKED);
        }
        delete.assert_calls_async(1).await;
        post.assert_calls_async(0).await;
    }
}

#[tokio::test]
async fn an_attempted_release_blocks_the_cancellation_of_the_same_build() {
    let created = release_common::created();
    for (status, body, outcome) in [
        (500, None, "outcome_unknown"),
        (201, Some(created), "release_request_created"),
    ] {
        let server = held_server().await;
        let delete = cancel_common::delete(&server, 204).await;
        let post = release_common::post(&server, status, body).await;
        let root = tempfile::tempdir().unwrap();
        let client = cancel_common::client(&server);
        let release_token = release_common::prepare(&client, root.path()).await;
        let cancel_token = cancel_common::prepare(&client, root.path()).await;
        let done = release::call(&client, root.path(), &confirm_args(&release_token)).await;
        assert_eq!(done.unwrap()["status"], outcome);
        for args in [confirm_args(&cancel_token), preview_args()] {
            let refused = cancel_common::error(&client, root.path(), &args).await;
            assert_eq!(refused, CANCEL_BLOCKED);
        }
        post.assert_calls_async(1).await;
        delete.assert_calls_async(0).await;
    }
}

#[tokio::test]
async fn an_unreadable_opposing_receipt_blocks_the_release() {
    let server = held_server().await;
    let post = release_common::post(&server, 201, Some(release_common::created())).await;
    let root = tempfile::tempdir().unwrap();
    let client = cancel_common::client(&server);
    let release_token = release_common::prepare(&client, root.path()).await;
    cancel_common::prepare(&client, root.path()).await;
    std::fs::write(cancel_common::receipt_path(root.path()), b"{").unwrap();
    let refused = release::call(&client, root.path(), &confirm_args(&release_token)).await;
    assert_eq!(
        refused.unwrap_err().to_string(),
        "cancel_release_receipt_invalid"
    );
    post.assert_calls_async(0).await;
}

#[tokio::test]
async fn a_build_approved_after_a_cancellation_can_be_released() {
    let server = MockServer::start_async().await;
    cancel_common::get(&server, cancel_common::held()).await;
    let delete = cancel_common::delete(&server, 204).await;
    let post = release_common::post(&server, 201, Some(release_common::created())).await;
    let first = release_common::get(&server, "v1", release_common::ready("v1")).await;
    let root = tempfile::tempdir().unwrap();
    let client = cancel_common::client(&server);
    // An unused release preview of the first build must not get in the way.
    release_common::prepare(&client, root.path()).await;
    let token = cancel_common::prepare(&client, root.path()).await;
    let done = cancel::call(&client, root.path(), &confirm_args(&token)).await;
    assert_eq!(done.unwrap()["status"], "release_cancel_accepted");
    first.delete_async().await;

    let second = release_common::version_body(
        "v1",
        "IOS",
        "MANUAL",
        cancel_common::PENDING,
        Some("build2"),
    );
    release_common::get(&server, "v1", second).await;
    let mut args = preview_args();
    args["expected_build_id"] = json!("build2");
    let prepared = release::call(&client, root.path(), &args).await.unwrap();
    assert_eq!(prepared["status"], "prepared", "{prepared}");
    args["dry_run"] = json!(false);
    args["confirmation_token"] = prepared["confirmation_token"].clone();
    let released = release::call(&client, root.path(), &args).await.unwrap();
    assert_eq!(released["status"], "release_request_created");
    delete.assert_calls_async(1).await;
    post.assert_calls_async(1).await;
}
