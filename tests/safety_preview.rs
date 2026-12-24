//! Guarded writes through the server: previews only read, and a confirmation
//! sends exactly the previewed requests, once.
mod safety_common;
use asc_mcp::{
    protocol::{Server, Session},
    safety::GUARDED,
};
use safety_common::{accept, cases, confirmed, host};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

#[tokio::test]
async fn previews_send_only_reads_for_every_guarded_tool() {
    let host = host().await;
    let writes = host.writes().await;
    let names: Vec<_> = cases().iter().map(|(name, _)| *name).collect();
    assert_eq!(names, GUARDED);
    for (tool, args) in cases() {
        for dry_run in [Value::Null, json!(true)] {
            let mut args = args.clone();
            args["dry_run"] = dry_run;
            let preview = host.call(tool, &args).await.unwrap();
            assert_eq!(preview["status"], "preview", "{tool}");
            assert_eq!(preview["write_performed"], false);
            assert_eq!(preview["human_approval_attested"], false);
            assert_eq!(preview["confirmation_token"].as_str().unwrap().len(), 64);
            assert!(!preview["requests"].as_array().unwrap().is_empty());
            for key in ["target", "current_state", "proposed_change"] {
                assert!(preview[key].is_object(), "{tool} {key}");
            }
            assert!(
                !preview.to_string().contains("sentinel"),
                "{tool}: {preview}"
            );
        }
    }
    writes.assert_calls_async(0).await;
}

#[tokio::test]
async fn confirmation_sends_exactly_the_previewed_requests_once() {
    let mut all = cases();
    all.push(("create_user_invitation", json!({"email":"dev@example.com","first_name":"A","last_name":"B","roles":["DEVELOPER"],"visible_app_ids":["app1"]})));
    for (tool, args) in all {
        let host = host().await;
        let preview = host.call(tool, &args).await.unwrap();
        let mut accepted = Vec::new();
        for request in preview["requests"].as_array().unwrap() {
            accepted.push(accept(&host.mock, request).await);
        }
        let other = host.writes().await;
        let write = confirmed(&args, &preview);
        host.call(tool, &write)
            .await
            .unwrap_or_else(|error| panic!("{tool}: {error:#}"));
        let replay = host.call(tool, &write).await.unwrap_err().to_string();
        assert!(replay.contains("already used"), "{tool}: {replay}");
        for request in &accepted {
            request.assert_calls_async(1).await;
        }
        other.assert_calls_async(0).await;
    }
}

#[tokio::test]
async fn refused_confirmations_write_nothing() {
    let host = host().await;
    let writes = host.writes().await;
    let (tool, args) = (
        "create_customer_review_response",
        json!({"review_id":"r1","response_body":"Hi"}),
    );
    let preview = host.call(tool, &args).await.unwrap();
    let good = confirmed(&args, &preview);
    let with = |key: &str, value: Value| {
        let mut args = good.clone();
        args[key] = value;
        args
    };
    for (case, args, expected) in [
        (
            "no token",
            with("confirmation_token", Value::Null),
            "needs a confirmation_token",
        ),
        (
            "token on a dry run",
            with("dry_run", json!(true)),
            "needs dry_run=false",
        ),
        (
            "token without dry_run",
            with("dry_run", Value::Null),
            "needs dry_run=false",
        ),
        (
            "changed text",
            with("response_body", json!("Hi!")),
            "different arguments",
        ),
        (
            "changed target",
            with("review_id", json!("r2")),
            "different arguments",
        ),
        (
            "unknown token",
            with("confirmation_token", json!("0".repeat(64))),
            "unknown or already used",
        ),
        (
            "malformed token",
            with("confirmation_token", json!("Z".repeat(64))),
            "64-character",
        ),
    ] {
        let error = host.call(tool, &args).await.unwrap_err().to_string();
        assert!(error.contains(expected), "{case}: {error}");
    }
    let mut other = json!({"build_id":"b1"});
    other["dry_run"] = json!(false);
    other["confirmation_token"] = preview["confirmation_token"].clone();
    let error = host.call("create_beta_build_notification", &other).await;
    assert!(error.unwrap_err().to_string().contains("different tool"));
    writes.assert_calls_async(0).await;
}

#[tokio::test]
async fn a_failed_write_also_ends_the_token() {
    let host = host().await;
    let writes = host.writes().await;
    let args = json!({"build_id":"b1"});
    let tool = "create_beta_build_notification";
    let preview = host.call(tool, &args).await.unwrap();
    let write = confirmed(&args, &preview);
    let error = host.call(tool, &write).await.unwrap_err();
    assert!(format!("{error:#}").contains("outcome uncertain"));
    let error = host.call(tool, &write).await.unwrap_err().to_string();
    assert!(error.contains("already used"));
    writes.assert_calls_async(1).await;
}

#[tokio::test]
async fn mcp_response_carries_the_token_and_missing_credentials_fail() {
    let host = host().await;
    let session = Session::default();
    session.initialized.store(true, Ordering::Release);
    let (tool, args) = cases().remove(3);
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}});
    let reply = host.server.dispatch(&request, &session).await.unwrap();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let preview = &reply["result"]["structuredContent"];
    accept(&host.mock, &preview["requests"][0]).await;
    host.call(tool, &confirmed(&args, preview)).await.unwrap();
    let bare = Server {
        api: None,
        reviewer: None,
        developer: None,
    };
    let error = bare.call(tool, &args).await.unwrap_err().to_string();
    assert!(error.contains("credentials are not configured"));
}
