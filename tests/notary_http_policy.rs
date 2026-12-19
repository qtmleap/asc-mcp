//! Streamable HTTP transport policy for the local-file notary tools.
mod notary_common;
use asc_mcp::{
    client::ApiClient,
    http::{Options, router},
    notary::LocalFilePolicy,
};
use axum::{Router, body::Body};
use httpmock::{
    Method::{GET, PUT},
    MockServer,
};
use notary_common::*;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

fn app(notary: &MockServer, s3: &MockServer, policy: Option<LocalFilePolicy>) -> Router {
    let client = ApiClient::with_endpoint(&notary.base_url())
        .unwrap()
        .with_s3_endpoint(&s3.base_url())
        .unwrap();
    router(
        Arc::new(server(client)),
        Options {
            allowed_origins: Vec::new(),
            auth_tokens: Vec::new(),
            notary_file_policy: policy,
        },
    )
}

/// Stateless (2026-07-28) `tools/call` through `/mcp`; returns the result.
async fn call(app: &Router, tool: &str, args: Value) -> Value {
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
    "name": tool, "arguments": args,
    "_meta": {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}
    }}});
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("content-type", "application/json")
        .header("mcp-method", "tools/call")
        .header("mcp-name", tool)
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), 200);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    serde_json::from_slice::<Value>(&bytes).unwrap()["result"].clone()
}

fn text(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap()
}

#[tokio::test]
async fn default_http_policy_disables_local_file_tools_only() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let path = fx.write("App.dmg", b"payload");
    let app = app(&notary, &s3, None);
    let s3_any = no_calls(&s3).await;
    let create = notary
        .mock_async(|when, then| {
            when.method(httpmock::Method::POST)
                .path("/notary/v2/submissions");
            then.status(200);
        })
        .await;
    for tool in ["submit_notarization", "staple_notarization"] {
        let result = call(&app, tool, json!({"file_path": path})).await;
        assert_eq!(result["isError"], true, "{tool}: {result}");
        let msg = text(&result);
        assert!(
            msg.contains("ASC_NOTARY_ALLOWED_DIRS") && msg.contains("--notary-allowed-dirs"),
            "{msg}"
        );
    }
    create.assert_calls_async(0).await;
    s3_any.assert_calls_async(0).await;
    // Read-only tools keep working.
    let list = notary
        .mock_async(|when, then| {
            when.method(GET).path("/notary/v2/submissions");
            then.status(200).json_body(json!({"data": []}));
        })
        .await;
    let status = status_mock(&notary, 200, "Accepted").await;
    let logs = MockServer::start_async().await;
    let (url, _) = log_file(&logs, invalid_log()).await;
    logs_mock(&notary, &url).await;
    let listed = call(&app, "list_notarizations", json!({})).await;
    assert_eq!(
        (
            listed["isError"].clone(),
            listed["structuredContent"]["count"].clone()
        ),
        (json!(false), json!(0))
    );
    let state = call(
        &app,
        "get_notarization_status",
        json!({"submission_id": ID}),
    )
    .await;
    assert_eq!(state["structuredContent"]["status"], "Accepted");
    let log = call(&app, "get_notarization_log", json!({"submission_id": ID})).await;
    assert_eq!(log["isError"], false, "{log}");
    assert_eq!(log["structuredContent"]["status_code"], 4000);
    assert!(!log.to_string().contains(TOKEN));
    list.assert_calls_async(1).await;
    status.assert_calls_async(1).await;
}

#[tokio::test]
async fn configured_allowed_dirs_gate_submit_over_http() {
    let (notary, s3, fx) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
        Fixture::new(),
    );
    let allowed = fx.root.join("allowed");
    std::fs::create_dir(&allowed).unwrap();
    let policy = LocalFilePolicy::allowed_dirs(std::slice::from_ref(&allowed)).unwrap();
    let app = app(&notary, &s3, Some(policy));
    let inside = fx.write("allowed/App.dmg", b"inside-bytes");
    let outside = fx.write("Outside.dmg", b"outside-bytes");
    let escape = format!("{}/../Outside.dmg", allowed.display());
    let create = create_mock(&notary, "App.dmg", &sha(b"inside-bytes"), OBJECT).await;
    let put = s3
        .mock_async(|when, then| {
            when.method(PUT)
                .path("/notary-submissions-test/submissions/team/id/App.dmg");
            then.status(200);
        })
        .await;
    status_mock(&notary, 200, "In Progress").await;
    let ok = call(&app, "submit_notarization", json!({"file_path": inside})).await;
    assert_eq!(ok["isError"], false, "{ok}");
    assert_eq!(ok["structuredContent"]["submission_id"], ID);
    create.assert_calls_async(1).await;
    put.assert_calls_async(1).await;
    for path in [outside, escape] {
        let denied = call(&app, "submit_notarization", json!({"file_path": path})).await;
        assert_eq!(denied["isError"], true, "{denied}");
        assert!(
            text(&denied).contains("ASC_NOTARY_ALLOWED_DIRS"),
            "{}",
            text(&denied)
        );
    }
    create.assert_calls_async(1).await;
    put.assert_calls_async(1).await;
}

#[cfg(unix)]
#[test]
fn cli_override_wins_over_malformed_env_but_stdio_fails_fast() {
    use std::process::{Command, Stdio};
    let home = tempfile::tempdir().unwrap();
    let allowed = tempfile::tempdir().unwrap();
    let base = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_asc-mcp"));
        cmd.env_clear()
            .env("HOME", home.path())
            .env("PATH", "/usr/bin:/bin")
            .env("ASC_NOTARY_ALLOWED_DIRS", "relative/not-absolute")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        cmd
    };
    let stdio = base().arg("validate").output().unwrap();
    assert!(!stdio.status.success());
    let stderr = String::from_utf8_lossy(&stdio.stderr);
    assert!(stderr.contains("ASC_NOTARY_ALLOWED_DIRS"), "{stderr}");
    let mut http = base()
        .args([
            "serve-http",
            "--addr",
            "127.0.0.1:0",
            "--notary-allowed-dirs",
        ])
        .arg(allowed.path())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(800));
    let exited = http.try_wait().unwrap();
    let _ = http.kill();
    let output = http.wait_with_output().unwrap();
    assert!(
        exited.is_none(),
        "serve-http exited early: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
