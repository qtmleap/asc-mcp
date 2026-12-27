//! Cancellation over Streamable HTTP. `upload_build` makes two dependent Apple
//! requests; the first is delayed, so the second shows whether the call was
//! still running after the client gave up.
use asc_mcp::{
    client::ApiClient,
    http::{Options, router},
    protocol::Server,
};
use axum::{Router, body::Body, http::Request, response::Response};
use httpmock::{Method::POST, Mock, MockServer};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::{io::AsyncWriteExt, task::JoinHandle};
use tower::ServiceExt;

const APPLE_DELAY: Duration = Duration::from_millis(600);
/// Long enough for a surviving call to send its second request.
const SETTLE: Duration = Duration::from_millis(1100);

async fn apple(server: &MockServer) -> (Mock<'_>, Mock<'_>) {
    let create = server
        .mock_async(|when, then| {
            when.method(POST).path("/v1/buildUploads");
            then.status(201)
                .delay(APPLE_DELAY)
                .json_body(json!({"data":{"id":"UP1","type":"buildUploads"}}));
        })
        .await;
    let reserve = server
        .mock_async(|when, then| {
            when.method(POST).path("/v1/buildUploadFiles");
            then.status(400).json_body(json!({"errors":[]}));
        })
        .await;
    (create, reserve)
}
fn app(apple: &MockServer) -> Router {
    router(
        Arc::new(Server {
            api: Some(ApiClient::with_endpoint(&apple.base_url()).unwrap()),
            reviewer: None,
            developer: None,
        }),
        Options::default(),
    )
}
fn post(session: Option<&str>, body: &Value) -> Request<Body> {
    let mut request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("content-type", "application/json");
    if let Some(session) = session {
        request = request.header("mcp-session-id", session);
    }
    request.body(Body::from(body.to_string())).unwrap()
}
fn call(id: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{
        "name":"upload_build","arguments":{
            "app_id":"1","version":"1.0","build_number":"1",
            "file_name":"a.ipa","file_data_base64":"cGF5bG9hZA=="}}})
}
fn cancel(id: Value) -> Value {
    json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}})
}
async fn initialize(app: &Router) -> String {
    let body = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
        "protocolVersion":"2025-11-25","capabilities":{},
        "clientInfo":{"name":"test","version":"1"}}});
    let response = app.clone().oneshot(post(None, &body)).await.unwrap();
    response.headers()["mcp-session-id"]
        .to_str()
        .unwrap()
        .to_owned()
}
async fn read(response: Response) -> (u16, Vec<u8>) {
    let status = response.status().as_u16();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, body.to_vec())
}
fn start(app: &Router, session: &str, body: Value) -> JoinHandle<(u16, Vec<u8>)> {
    let (app, request) = (app.clone(), post(Some(session), &body));
    tokio::spawn(async move { read(app.oneshot(request).await.unwrap()).await })
}
async fn started(create: &Mock<'_>) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while create.calls_async().await == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the call never reached Apple");
}

#[tokio::test]
async fn cancelled_notification_stops_only_the_matching_request() {
    let server = MockServer::start_async().await;
    let (create, reserve) = apple(&server).await;
    let app = app(&server);
    let session = initialize(&app).await;
    let other = initialize(&app).await;
    let running = start(&app, &session, call(json!(7)));
    started(&create).await;
    // A string ID and another session's notification name different requests.
    for (session, id) in [(&session, json!("7")), (&other, json!(7))] {
        let response = app.clone().oneshot(post(Some(session), &cancel(id)));
        assert_eq!(response.await.unwrap().status(), 202);
    }
    assert!(!running.is_finished());
    let response = app.clone().oneshot(post(Some(&session), &cancel(json!(7))));
    assert_eq!(response.await.unwrap().status(), 202);
    assert_eq!(running.await.unwrap(), (202, Vec::new()));
    tokio::time::sleep(SETTLE).await;
    reserve.assert_calls_async(0).await;
}

#[tokio::test]
async fn deleting_the_session_cancels_its_calls() {
    let server = MockServer::start_async().await;
    let (create, reserve) = apple(&server).await;
    let app = app(&server);
    let session = initialize(&app).await;
    let running = start(&app, &session, call(json!(1)));
    started(&create).await;
    let delete = Request::builder()
        .method("DELETE")
        .uri("/mcp")
        .header("mcp-session-id", &session)
        .body(Body::empty())
        .unwrap();
    assert_eq!(app.clone().oneshot(delete).await.unwrap().status(), 204);
    assert_eq!(running.await.unwrap().0, 202);
    tokio::time::sleep(SETTLE).await;
    reserve.assert_calls_async(0).await;
}

#[tokio::test]
async fn duplicate_in_flight_id_is_refused_without_a_second_call() {
    let server = MockServer::start_async().await;
    let (create, _reserve) = apple(&server).await;
    let app = app(&server);
    let session = initialize(&app).await;
    let running = start(&app, &session, call(json!(3)));
    started(&create).await;
    let (status, body) = start(&app, &session, call(json!(3))).await.unwrap();
    assert_eq!(status, 200);
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["error"]["code"], -32600);
    assert_eq!(running.await.unwrap().0, 200);
    create.assert_calls_async(1).await;
    // The ID is free again once its call has ended.
    let (_, body) = start(&app, &session, call(json!(3))).await.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert!(body["result"].is_object(), "{body}");
}

/// Sends one request over a real socket, then closes it while Apple is slow.
async fn disconnect(app: Router, create: &Mock<'_>, headers: &str, body: &str) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: test\r\nContent-Type: application/json\r\n\
         {headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    started(create).await;
    drop(stream);
    tokio::time::sleep(SETTLE).await;
}

#[tokio::test]
async fn closing_a_sessionless_request_cancels_it() {
    let server = MockServer::start_async().await;
    let (create, reserve) = apple(&server).await;
    let mut body = call(json!(1));
    body["params"]["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion":"2026-07-28",
        "io.modelcontextprotocol/clientCapabilities":{}});
    let headers = "mcp-method: tools/call\r\nmcp-name: upload_build\r\n";
    disconnect(app(&server), &create, headers, &body.to_string()).await;
    reserve.assert_calls_async(0).await;
}

#[tokio::test]
async fn a_dropped_session_connection_does_not_cut_off_a_write() {
    let server = MockServer::start_async().await;
    let (create, reserve) = apple(&server).await;
    let app = app(&server);
    let headers = format!("mcp-session-id: {}\r\n", initialize(&app).await);
    disconnect(app, &create, &headers, &call(json!(1)).to_string()).await;
    reserve.assert_calls_async(1).await;
}

#[tokio::test]
async fn closing_a_sessionless_progress_stream_cancels_it() {
    let server = MockServer::start_async().await;
    let (create, reserve) = apple(&server).await;
    let mut body = call(json!(1));
    body["params"]["_meta"] = json!({
        "progressToken":1,
        "io.modelcontextprotocol/protocolVersion":"2026-07-28",
        "io.modelcontextprotocol/clientCapabilities":{}});
    let headers = "mcp-method: tools/call\r\nmcp-name: upload_build\r\n\
                   Accept: application/json, text/event-stream\r\n";
    disconnect(app(&server), &create, headers, &body.to_string()).await;
    reserve.assert_calls_async(0).await;
}

#[tokio::test]
async fn a_cancelled_progress_stream_ends_without_a_response() {
    let server = MockServer::start_async().await;
    let (create, reserve) = apple(&server).await;
    let app = app(&server);
    let session = initialize(&app).await;
    let mut body = call(json!(2));
    body["params"]["_meta"] = json!({"progressToken":"p"});
    let mut request = post(Some(&session), &body);
    let accept = "application/json, text/event-stream";
    request
        .headers_mut()
        .insert("accept", accept.parse().unwrap());
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let running = tokio::spawn(read(response));
    started(&create).await;
    let cancelled = app.clone().oneshot(post(Some(&session), &cancel(json!(2))));
    assert_eq!(cancelled.await.unwrap().status(), 202);
    assert_eq!(running.await.unwrap(), (200, Vec::new()));
    tokio::time::sleep(SETTLE).await;
    reserve.assert_calls_async(0).await;
}
