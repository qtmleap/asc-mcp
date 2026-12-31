#![cfg(unix)]
//! `cancel_app_store_version_release`: tokens, unknown outcomes and replay.
mod cancel_common;
mod release_common;
use asc_mcp::{
    client::ApiClient,
    release::{self, cancel},
};
use cancel_common::*;
use httpmock::{Method::DELETE, MockServer};
use serde_json::{Value, json};
use std::time::Duration;

#[tokio::test]
async fn a_token_needs_its_own_target_and_works_once() {
    let server = MockServer::start_async().await;
    get(&server, held()).await;
    let write = delete(&server, 204).await;
    let root = tempfile::tempdir().unwrap();
    let client = client(&server);
    let unprepared = confirm_args(&"a".repeat(64));
    assert_eq!(
        error(&client, root.path(), &unprepared).await,
        "cancel_release_not_prepared"
    );
    let replaced = prepare(&client, root.path()).await;
    let token = prepare(&client, root.path()).await;
    for wrong in [replaced, "a".repeat(64)] {
        assert_eq!(
            error(&client, root.path(), &confirm_args(&wrong)).await,
            "cancel_release_token_invalid"
        );
    }
    for (key, value) in [("app_id", "app2"), ("expected_version_string", "1.2.4")] {
        let mut args = confirm_args(&token);
        args[key] = json!(value);
        assert_eq!(
            error(&client, root.path(), &args).await,
            "cancel_release_target_mismatch"
        );
    }
    // Another version or build has its own receipt.
    for (key, value) in [("version_id", "v2"), ("expected_build_id", "build2")] {
        let mut other = confirm_args(&token);
        other[key] = json!(value);
        assert_eq!(
            error(&client, root.path(), &other).await,
            "cancel_release_not_prepared"
        );
    }
    write.assert_calls_async(0).await;

    let args = confirm_args(&token);
    let done = cancel::call(&client, root.path(), &args).await.unwrap();
    assert_eq!(done["status"], "release_cancel_accepted");
    let again = cancel::call(&client, root.path(), &args).await.unwrap();
    assert_eq!(again["status"], "release_cancel_attempt_recorded");
    assert_eq!(again["last_outcome"]["status"], "release_cancel_accepted");
    write.assert_calls_async(1).await;
}

#[tokio::test]
async fn an_expired_token_or_damaged_receipt_sends_nothing() {
    let server = MockServer::start_async().await;
    let get = get(&server, held()).await;
    let write = any_write(&server).await;
    let root = tempfile::tempdir().unwrap();
    let client = client(&server);
    let token = prepare(&client, root.path()).await;
    edit_receipt(root.path(), |receipt| {
        receipt["issued_at"] = json!(0);
        receipt["expires_at"] = json!(900);
    });
    let args = confirm_args(&token);
    assert_eq!(
        error(&client, root.path(), &args).await,
        "cancel_release_token_expired"
    );
    let token = prepare(&client, root.path()).await;
    edit_receipt(root.path(), |receipt| {
        receipt["target"]["version_id"] = json!("v2");
    });
    assert_eq!(
        error(&client, root.path(), &confirm_args(&token)).await,
        "cancel_release_receipt_invalid"
    );
    get.assert_calls_async(2).await;
    write.assert_calls_async(0).await;
}

#[tokio::test]
async fn a_changed_submission_or_platform_ends_the_confirmation() {
    let submission = "/data/relationships/appStoreVersionSubmission/data/id";
    for body in [
        held_with(submission, json!("sub2")),
        held_with("/data/attributes/platform", json!("MAC_OS")),
    ] {
        let first = MockServer::start_async().await;
        get(&first, held()).await;
        let root = tempfile::tempdir().unwrap();
        let token = prepare(&client(&first), root.path()).await;
        let second = MockServer::start_async().await;
        get(&second, body).await;
        let write = any_write(&second).await;
        assert_eq!(
            error(&client(&second), root.path(), &confirm_args(&token)).await,
            "cancel_release_target_changed"
        );
        write.assert_calls_async(0).await;
    }
}

async fn assert_blocked(client: &ApiClient, root: &std::path::Path, token: &str) {
    for args in [confirm_args(token), preview_args()] {
        let value = cancel::call(client, root, &args).await.unwrap();
        assert_eq!(value["status"], "release_cancel_attempt_recorded");
        assert_eq!(value["last_outcome"]["status"], "outcome_unknown");
        assert_eq!(value["automatic_retry"], false);
        assert!(value.get("confirmation_token").is_none());
    }
}

#[tokio::test]
async fn an_unknown_outcome_blocks_every_retry() {
    for (status, reason) in [
        (500, "request_failed_or_rejected"),
        (503, "request_failed_or_rejected"),
        (409, "request_failed_or_rejected"),
        (202, "unexpected_status"),
    ] {
        let server = MockServer::start_async().await;
        get(&server, held()).await;
        let write = delete(&server, status).await;
        let root = tempfile::tempdir().unwrap();
        let client = client(&server);
        let token = prepare(&client, root.path()).await;
        let result = cancel::call(&client, root.path(), &confirm_args(&token))
            .await
            .unwrap();
        assert_eq!(result["status"], "outcome_unknown", "{status}");
        assert_eq!(result["reason"], reason, "{status}");
        assert_eq!(result["automatic_retry"], false);
        assert_blocked(&client, root.path(), &token).await;
        write.assert_calls_async(1).await;
    }
}

/// Answers every GET with a held version and drops the connection of a DELETE.
async fn dropping_server() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::{Arc, atomic::AtomicUsize, atomic::Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let deletes = Arc::new(AtomicUsize::new(0));
    let seen = deletes.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                match stream.read(&mut buffer).await {
                    Ok(count) if count > 0 => request.extend_from_slice(&buffer[..count]),
                    _ => break,
                }
            }
            if request.starts_with(b"DELETE") {
                seen.fetch_add(1, Ordering::SeqCst);
                continue;
            }
            let body = held().to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
        }
    });
    (url, deletes)
}

#[tokio::test]
async fn a_transport_failure_after_sending_blocks_every_retry() {
    let (url, deletes) = dropping_server().await;
    let client = ApiClient::with_endpoint(&url).unwrap();
    let root = tempfile::tempdir().unwrap();
    let token = prepare(&client, root.path()).await;
    let result = cancel::call(&client, root.path(), &confirm_args(&token))
        .await
        .unwrap();
    assert_eq!(result["status"], "outcome_unknown");
    assert_blocked(&client, root.path(), &token).await;
    assert_eq!(deletes.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_interrupted_call_holds_the_version_and_then_blocks_replay() {
    let server = MockServer::start_async().await;
    get(&server, held()).await;
    let write = server
        .mock_async(|when, then| {
            when.method(DELETE);
            then.status(204).delay(Duration::from_secs(3));
        })
        .await;
    let root = tempfile::tempdir().unwrap();
    let client = client(&server);
    let token = prepare(&client, root.path()).await;
    let (task_client, task_root, args) = (
        client.clone(),
        root.path().to_path_buf(),
        confirm_args(&token),
    );
    let task = tokio::spawn(async move { cancel::call(&task_client, &task_root, &args).await });
    tokio::time::timeout(Duration::from_secs(2), async {
        while write.calls_async().await == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    // While the request is in flight, neither action may start on the version.
    assert_eq!(
        error(&client, root.path(), &preview_args()).await,
        "cancel_release_busy"
    );
    let release = release::call(&client, root.path(), &preview_args()).await;
    assert_eq!(release.unwrap_err().to_string(), "release_busy");
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_blocked(&client, root.path(), &token).await;
    write.assert_calls_async(1).await;
}

#[tokio::test]
async fn a_recorded_attempt_is_still_reported_when_the_read_fails() {
    let server = MockServer::start_async().await;
    let read = get(&server, held()).await;
    delete(&server, 500).await;
    let root = tempfile::tempdir().unwrap();
    let client = client(&server);
    let token = prepare(&client, root.path()).await;
    cancel::call(&client, root.path(), &confirm_args(&token))
        .await
        .unwrap();
    read.delete_async().await;
    let value = cancel::call(&client, root.path(), &preview_args())
        .await
        .unwrap();
    assert_eq!(value["status"], "release_cancel_attempt_recorded");
    assert_eq!(value["observation_error"], "read_failed");
}

/// The version keeps its ID after a cancellation, so a fixed build that was
/// approved later must be cancellable, without forgetting the first attempt.
#[tokio::test]
async fn another_held_build_starts_afresh_and_keeps_the_first_guard() {
    for (status, outcome) in [(204, "release_cancel_accepted"), (500, "outcome_unknown")] {
        let server = MockServer::start_async().await;
        let first = get(&server, held()).await;
        let write = delete(&server, status).await;
        let root = tempfile::tempdir().unwrap();
        let client = client(&server);
        let token = prepare(&client, root.path()).await;
        let done = cancel::call(&client, root.path(), &confirm_args(&token)).await;
        assert_eq!(done.unwrap()["status"], outcome);

        let mut next = preview_args();
        next["expected_build_id"] = json!("build2");
        // Naming another build is not enough: Apple must report it as held.
        assert_eq!(
            error(&client, root.path(), &next).await,
            "release_relationship_mismatch"
        );
        first.delete_async().await;
        let waiting = get(&server, version("IOS", "WAITING_FOR_REVIEW", "build2")).await;
        assert_eq!(
            error(&client, root.path(), &next).await,
            "release_state_not_pending"
        );
        waiting.delete_async().await;

        let second = get(&server, version("IOS", PENDING, "build2")).await;
        let prepared = cancel::call(&client, root.path(), &next).await.unwrap();
        assert_eq!(prepared["status"], "prepared", "{prepared}");
        second.delete_async().await;

        // Apple reports the first build as held again: it stays blocked.
        let again = get(&server, held()).await;
        for args in [preview_args(), confirm_args(&token)] {
            let value = cancel::call(&client, root.path(), &args).await.unwrap();
            assert_eq!(value["status"], "release_cancel_attempt_recorded");
            assert_eq!(value["last_outcome"]["status"], outcome);
            assert!(value.get("confirmation_token").is_none());
        }
        write.assert_calls_async(1).await;
        again.delete_async().await;

        // That left the preview of the second build usable.
        get(&server, version("IOS", PENDING, "build2")).await;
        next["dry_run"] = json!(false);
        next["confirmation_token"] = prepared["confirmation_token"].clone();
        let done = cancel::call(&client, root.path(), &next).await.unwrap();
        assert_eq!(done["status"], outcome);
        write.assert_calls_async(2).await;
    }
}

#[tokio::test]
async fn release_and_cancellation_never_share_a_token_or_receipt() {
    let server = MockServer::start_async().await;
    get(&server, held()).await;
    release_common::get(&server, "v1", release_common::ready("v1")).await;
    let write = any_write(&server).await;
    let root = tempfile::tempdir().unwrap();
    let client = client(&server);
    let cancel_token = prepare(&client, root.path()).await;
    // Without a release preview, the cancellation receipt is not visible to it.
    let error = |result: anyhow::Result<Value>| result.unwrap_err().to_string();
    let args = confirm_args(&cancel_token);
    assert_eq!(
        error(release::call(&client, root.path(), &args).await),
        "release_not_prepared"
    );
    let release_token = release_common::prepare(&client, root.path()).await;
    assert_eq!(
        error(release::call(&client, root.path(), &args).await),
        "release_token_invalid"
    );
    let args = confirm_args(&release_token);
    assert_eq!(
        error(cancel::call(&client, root.path(), &args).await),
        "cancel_release_token_invalid"
    );
    write.assert_calls_async(0).await;
    // The release preview left the cancellation token usable.
    let args = confirm_args(&cancel_token);
    let done = cancel::call(&client, root.path(), &args).await.unwrap();
    assert_eq!(done["status"], "release_cancel_accepted");
    write.assert_calls_async(1).await;
}

#[tokio::test]
async fn concurrent_confirmations_send_one_request() {
    let server = MockServer::start_async().await;
    get(&server, held()).await;
    let write = delete(&server, 204).await;
    let root = tempfile::tempdir().unwrap();
    let client = client(&server);
    let args = confirm_args(&prepare(&client, root.path()).await);
    let tasks: Vec<_> = (0..8)
        .map(|_| {
            let (client, root, args) = (client.clone(), root.path().to_path_buf(), args.clone());
            tokio::spawn(async move { cancel::call(&client, &root, &args).await })
        })
        .collect();
    let mut accepted = 0;
    for task in tasks {
        match task.await.unwrap() {
            Ok(value) if value["status"] == "release_cancel_accepted" => accepted += 1,
            Ok(value) => assert_eq!(value["status"], "release_cancel_attempt_recorded"),
            Err(error) => assert_eq!(error.to_string(), "cancel_release_busy"),
        }
    }
    assert_eq!(accepted, 1);
    write.assert_calls_async(1).await;
}
