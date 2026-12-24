use super::*;
use crate::client::ApiClient;
use axum::{body::Body, http::Request};
use httpmock::{
    Method::{PATCH, POST, PUT},
    MockServer,
};
use serde_json::json;
use std::time::Duration;
use tower::ServiceExt;

fn options() -> Options {
    Options {
        allowed_origins: vec!["https://example.test".into()],
        auth_tokens: vec!["secret-test".into()],
        notary_file_policy: None,
    }
}
fn server(api: Option<ApiClient>) -> Arc<Server> {
    Arc::new(Server {
        api,
        reviewer: None,
        developer: None,
    })
}
fn app() -> Router {
    router(server(None), options())
}
fn upload_request(query: &str, body: &[u8]) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(format!("/v1/builds/upload?{query}"))
        .header("authorization", "Bearer secret-test")
        .header("content-type", "application/octet-stream")
        .body(Body::from(body.to_vec()))
        .unwrap()
}
async fn body_json(response: Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn denies_requests_without_token_or_with_wrong_origin() {
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(
        app().oneshot(req).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("authorization", "Bearer secret-test")
        .header("origin", "https://evil.test")
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(
        app().oneshot(req).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn initialize_assigns_session_and_get_is_unsupported() {
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-11-25","capabilities":{},
        "clientInfo":{"name":"test","version":"1"}}});
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("authorization", "Bearer secret-test")
        .header("content-type", "application/json")
        .body(Body::from(init.to_string()))
        .unwrap();
    let response = app().oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().contains_key("mcp-session-id"));
}

#[tokio::test]
async fn binary_build_upload_rejects_unknown_and_invalid_parameters() {
    let apple = MockServer::start_async().await;
    let any = apple
        .mock_async(|when, then| {
            when.any_request();
            then.status(500);
        })
        .await;
    let router = router(
        server(Some(ApiClient::with_endpoint(&apple.base_url()).unwrap())),
        options(),
    );
    for (query, body) in [
        ("app_id=1&version=1&build_number=1&dry_run=true", "x"),
        ("app_id=1&version=1&build_number=1", ""),
        ("app_id=..&version=1&build_number=1", "x"),
        ("version=1&build_number=1", "x"),
    ] {
        let response = router
            .clone()
            .oneshot(upload_request(query, body.as_bytes()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
        assert!(body_json(response).await["error"].is_string(), "{query}");
    }
    any.assert_calls_async(0).await;
}

#[tokio::test]
async fn binary_build_upload_requires_auth_and_completes_one_shot_flow() {
    let unauth = Request::builder()
        .method("POST")
        .uri("/v1/builds/upload?app_id=1&version=0.0.1&build_number=1&file_name=Shiori.ipa")
        .body(Body::from("ipa-bytes"))
        .unwrap();
    assert_eq!(
        app().oneshot(unauth).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );

    let apple = MockServer::start_async().await;
    let create_upload = apple
        .mock_async(|when, then| {
            when.method(POST).path("/v1/buildUploads").json_body(json!({
                "data": {
                    "type": "buildUploads",
                    "attributes": {
                        "cfBundleShortVersionString": "0.0.1",
                        "cfBundleVersion": "1",
                        "platform": "IOS"
                    },
                    "relationships": {
                        "app": { "data": { "type": "apps", "id": "APP99" } }
                    }
                }
            }));
            then.status(201)
                .json_body(json!({ "data": { "id": "UP1", "type": "buildUploads" } }));
        })
        .await;
    let payload = b"shiori-ipa-binary-content";
    let expected_md5 = format!("{:x}", md5::compute(payload));
    let reserve = apple
        .mock_async(|when, then| {
            when.method(POST).path("/v1/buildUploadFiles");
            then.status(201).json_body(json!({
                "data": {
                    "id": "FILE1",
                    "type": "buildUploadFiles",
                    "attributes": {
                        "uploadOperations": [{
                            "method": "PUT",
                            "url": apple.url("/chunk"),
                            "offset": 0,
                            "length": payload.len()
                        }]
                    }
                }
            }));
        })
        .await;
    let chunk = apple
        .mock_async(|when, then| {
            when.method(PUT)
                .path("/chunk")
                .body("shiori-ipa-binary-content");
            then.status(200);
        })
        .await;
    let commit = apple
        .mock_async(|when, then| {
            when.method(PATCH)
                .path("/v1/buildUploadFiles/FILE1")
                .json_body(json!({
                    "data": {
                        "type": "buildUploadFiles",
                        "id": "FILE1",
                        "attributes": {
                            "uploaded": true,
                            "sourceFileChecksums": {
                                "file": { "hash": expected_md5, "algorithm": "MD5" }
                            }
                        }
                    }
                }));
            then.status(200)
                .json_body(json!({ "data": { "id": "FILE1", "type": "buildUploadFiles" } }));
        })
        .await;

    let mut state = state(
        server(Some(ApiClient::with_endpoint(&apple.base_url()).unwrap())),
        options(),
    );
    state.allow_local_uploads = true;
    let router = routes(state);
    let query = "app_id=APP99&version=0.0.1&build_number=1&platform=IOS&file_name=Shiori.ipa";
    let response = router
        .oneshot(upload_request(query, payload))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let receipt = body_json(response).await;
    assert_eq!(receipt["build_upload_id"], "UP1");
    assert_eq!(receipt["build_upload_file_id"], "FILE1");
    assert_eq!(receipt["file_name"], "Shiori.ipa");
    assert_eq!(receipt["bytes"], payload.len());
    assert_eq!(receipt["md5"], expected_md5);
    create_upload.assert_calls_async(1).await;
    reserve.assert_calls_async(1).await;
    chunk.assert_calls_async(1).await;
    commit.assert_calls_async(1).await;
}

/// Calls a tool whose Apple request is slow, with a short heartbeat.
async fn progress_call(accept: &str, modern: bool) -> (String, String) {
    let apple = MockServer::start_async().await;
    apple
        .mock_async(|when, then| {
            when.path("/v1/apps");
            then.delay(Duration::from_millis(300))
                .json_body(json!({"data":[]}));
        })
        .await;
    let mut state = state(
        server(Some(ApiClient::with_endpoint(&apple.base_url()).unwrap())),
        Options::default(),
    );
    state.progress_interval = Duration::from_millis(50);
    let router = routes(state);
    let post = |body: Value, extra: &[(&str, &str)]| {
        let mut request = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .header("accept", accept);
        for (name, value) in extra {
            request = request.header(*name, *value);
        }
        request.body(Body::from(body.to_string())).unwrap()
    };
    let mut call = json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{
        "name":"list_apps","arguments":{},"_meta":{"progressToken":"p1"}}});
    let response = if modern {
        call["params"]["_meta"][crate::protocol::META_VERSION] = json!("2026-07-28");
        call["params"]["_meta"][crate::protocol::META_CAPABILITIES] = json!({});
        let headers = [("mcp-method", "tools/call"), ("mcp-name", "list_apps")];
        router.clone().oneshot(post(call, &headers)).await.unwrap()
    } else {
        let init = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
            "protocolVersion":"2025-11-25","capabilities":{},
            "clientInfo":{"name":"test","version":"1"}}});
        let response = router.clone().oneshot(post(init, &[])).await.unwrap();
        let session = response.headers()["mcp-session-id"].clone();
        let headers = [("mcp-session-id", session.to_str().unwrap())];
        router.clone().oneshot(post(call, &headers)).await.unwrap()
    };
    let kind = response.headers()["content-type"].to_str().unwrap().into();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (kind, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn progress_token_streams_heartbeats_then_the_response() {
    for modern in [false, true] {
        let (kind, body) = progress_call("application/json, text/event-stream", modern).await;
        assert_eq!(kind, "text/event-stream");
        let events: Vec<Value> = body
            .split("\n\n")
            .filter(|event| !event.is_empty())
            .map(|event| {
                let data = event.strip_prefix("event: message\ndata: ").unwrap();
                serde_json::from_str(data).unwrap()
            })
            .collect();
        let (last, beats) = events.split_last().unwrap();
        assert!(!beats.is_empty(), "{body}");
        for beat in beats {
            assert_eq!(beat["method"], "notifications/progress");
            assert_eq!(beat["params"]["progressToken"], "p1");
        }
        assert_eq!(last["id"], 5);
        assert_eq!(last["result"]["isError"], false, "{body}");
    }
}

#[tokio::test]
async fn progress_without_event_stream_support_stays_json() {
    let (kind, body) = progress_call("application/json", false).await;
    assert_eq!(kind, "application/json");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["id"], 5);
}
