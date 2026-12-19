//! Streamable HTTP transport. Authentication and origin checks precede dispatch;
//! no optional SSE channel is advertised because the server emits no pushes.
use crate::{
    notary::LocalFilePolicy,
    protocol::{self, META_VERSION, Server, Session},
    uploads::{self, BuildBinaryUploadRequest},
};
use anyhow::{Result, bail};
use axum::{
    Router,
    extract::{DefaultBodyLimit, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
type SessionStore = Arc<Mutex<HashMap<String, (Arc<Session>, Instant)>>>;

#[derive(Clone)]
struct HttpState {
    server: Arc<Server>,
    sessions: SessionStore,
    origins: Arc<Vec<String>>,
    tokens: Arc<Vec<String>>,
    requests: Arc<AtomicU64>,
    allow_local_uploads: bool,
    notary_file_policy: Arc<LocalFilePolicy>,
}
#[derive(Clone, Default)]
pub struct Options {
    pub allowed_origins: Vec<String>,
    pub auth_tokens: Vec<String>,
    /// Local-file notary tool policy; `None` means `Disabled` on HTTP.
    pub notary_file_policy: Option<LocalFilePolicy>,
}
fn valid_token(given: &str, expected: &str) -> bool {
    if given.len() != expected.len() {
        return false;
    }
    given
        .bytes()
        .zip(expected.bytes())
        .fold(0u8, |a, (b, c)| a | (b ^ c))
        == 0
}
fn allowed(state: &HttpState, headers: &HeaderMap) -> bool {
    if let Some(origin) = headers.get("origin")
        && !state
            .origins
            .iter()
            .any(|s| Some(s.as_str()) == origin.to_str().ok())
    {
        return false;
    }
    if !state.tokens.is_empty() {
        let Some(value) = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "))
        else {
            return false;
        };
        if !state.tokens.iter().any(|token| valid_token(value, token)) {
            return false;
        }
    }
    true
}
fn json_response(status: StatusCode, value: Value) -> Response {
    (
        status,
        [("content-type", "application/json")],
        serde_json::to_string(&value).unwrap_or_default(),
    )
        .into_response()
}
async fn rpc(
    State(state): State<HttpState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !allowed(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    state.requests.fetch_add(1, Ordering::Relaxed);
    if !headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"))
    {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    let request: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                protocol::error(Value::Null, -32700, "Parse error"),
            );
        }
    };
    let method = request["method"].as_str().unwrap_or("");
    let modern = request
        .pointer("/params/_meta")
        .and_then(|m| m.get(META_VERSION))
        .is_some()
        || method == "server/discover";
    if modern {
        if headers.get("mcp-method").and_then(|v| v.to_str().ok()) != Some(method) {
            return StatusCode::BAD_REQUEST.into_response();
        }
        if method == "tools/call"
            && headers.get("mcp-name").and_then(|v| v.to_str().ok())
                != request.pointer("/params/name").and_then(Value::as_str)
        {
            return StatusCode::BAD_REQUEST.into_response();
        }
    }
    let mut sessions = state.sessions.lock().await;
    sessions.retain(|_, (_, last)| last.elapsed() < Duration::from_secs(3600));
    let (id, session) = if modern {
        (None, Arc::new(Session::default()))
    } else if method == "initialize" {
        if sessions.len() >= 1024 {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        let id = uuid::Uuid::new_v4().to_string();
        let session = Arc::new(Session::default());
        sessions.insert(id.clone(), (session.clone(), Instant::now()));
        (Some(id), session)
    } else {
        let Some(id) = headers.get("mcp-session-id").and_then(|v| v.to_str().ok()) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let Some((session, last)) = sessions.get_mut(id) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        *last = Instant::now();
        (None, session.clone())
    };
    drop(sessions);
    let dispatched = state
        .server
        .dispatch_with_file_policy(&request, &session, Some(&state.notary_file_policy))
        .await;
    let mut response = match dispatched {
        Some(value) => json_response(StatusCode::OK, value),
        None => StatusCode::ACCEPTED.into_response(),
    };
    if let Some(id) = id {
        response
            .headers_mut()
            .insert("mcp-session-id", HeaderValue::from_str(&id).unwrap());
    }
    response
}
async fn delete(State(state): State<HttpState>, headers: HeaderMap) -> Response {
    if !allowed(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(id) = headers.get("mcp-session-id").and_then(|v| v.to_str().ok()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if state.sessions.lock().await.remove(id).is_some() {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}
async fn metrics(State(state): State<HttpState>, headers: HeaderMap) -> Response {
    if !allowed(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    format!(
        "# TYPE asc_mcp_requests_total counter\nasc_mcp_requests_total {}\n",
        state.requests.load(Ordering::Relaxed)
    )
    .into_response()
}
#[derive(Deserialize)]
struct BuildUploadQuery {
    build_upload_id: Option<String>,
    app_id: Option<String>,
    version: Option<String>,
    build_number: Option<String>,
    platform: Option<String>,
    file_name: Option<String>,
    uti: Option<String>,
    asset_type: Option<String>,
}

async fn upload_build(
    State(state): State<HttpState>,
    headers: HeaderMap,
    Query(query): Query<BuildUploadQuery>,
    body: axum::body::Bytes,
) -> Response {
    if !allowed(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    state.requests.fetch_add(1, Ordering::Relaxed);
    let Some(client) = state.server.api.as_ref() else {
        return json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "public API credentials are not configured" }),
        );
    };
    let request = BuildBinaryUploadRequest {
        build_upload_id: query.build_upload_id,
        app_id: query.app_id,
        version: query.version,
        build_number: query.build_number,
        platform: query.platform,
        file_name: query.file_name.unwrap_or_else(|| "app.ipa".into()),
        uti: query.uti,
        asset_type: query.asset_type,
    };
    if let Err(err) = uploads::validate_build_binary_request(&request, body.len()) {
        return json_response(StatusCode::BAD_REQUEST, json!({ "error": err.to_string() }));
    }
    match uploads::upload_build_binary_inner(client, &request, &body, state.allow_local_uploads)
        .await
    {
        Ok(receipt) => json_response(StatusCode::OK, receipt),
        Err(err) => json_response(StatusCode::BAD_GATEWAY, json!({ "error": err.to_string() })),
    }
}

pub fn router(server: Arc<Server>, options: Options) -> Router {
    router_with_local_uploads(server, options, false)
}

fn router_with_local_uploads(
    server: Arc<Server>,
    options: Options,
    allow_local_uploads: bool,
) -> Router {
    let state = HttpState {
        server,
        sessions: Arc::new(Mutex::new(HashMap::new())),
        origins: Arc::new(options.allowed_origins),
        tokens: Arc::new(options.auth_tokens),
        requests: Arc::new(AtomicU64::new(0)),
        allow_local_uploads,
        notary_file_policy: Arc::new(
            options
                .notary_file_policy
                .unwrap_or(LocalFilePolicy::Disabled),
        ),
    };
    let mcp_route = post(rpc)
        .delete(delete)
        .get(|| async { StatusCode::METHOD_NOT_ALLOWED })
        .options(|| async { StatusCode::NO_CONTENT })
        .layer(DefaultBodyLimit::max(256 << 20));
    let build_upload_route =
        post(upload_build).layer(DefaultBodyLimit::max(uploads::MAX_UPLOAD_SIZE));
    Router::new()
        .route("/mcp", mcp_route)
        .route("/v1/builds/upload", build_upload_route)
        .route("/healthz", get(|| async { (StatusCode::OK, "ok") }))
        .route("/metrics", get(metrics))
        .with_state(state)
}
pub async fn serve(server: Arc<Server>, addr: &str, options: Options) -> Result<()> {
    let addr = if addr.starts_with(':') {
        format!("0.0.0.0{addr}")
    } else {
        addr.into()
    };
    let socket: std::net::SocketAddr = addr.parse()?;
    if !socket.ip().is_loopback() && options.auth_tokens.is_empty() {
        bail!("non-loopback HTTP listener requires --auth-tokens")
    }
    let listener = tokio::net::TcpListener::bind(socket).await?;
    axum::serve(listener, router(server, options))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
/// Native TLS listener; certificates stay local and are never tool arguments.
pub async fn serve_tls(
    server: Arc<Server>,
    addr: &str,
    options: Options,
    cert: &str,
    key: &str,
) -> Result<()> {
    let addr = if addr.starts_with(':') {
        format!("0.0.0.0{addr}")
    } else {
        addr.into()
    };
    let socket: std::net::SocketAddr = addr.parse()?;
    if !socket.ip().is_loopback() && options.auth_tokens.is_empty() {
        bail!("non-loopback HTTP listener requires --auth-tokens")
    }
    let config = axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key).await?;
    axum_server::bind_rustls(socket, config)
        .serve(router(server, options).into_make_service())
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;
    fn app() -> Router {
        router(
            Arc::new(Server {
                api: None,
                reviewer: None,
                developer: None,
            }),
            Options {
                allowed_origins: vec!["https://example.test".into()],
                auth_tokens: vec!["secret-test".into()],
                notary_file_policy: None,
            },
        )
    }
    #[tokio::test]
    async fn denies_requests_without_token_or_with_wrong_origin() {
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap();
        assert_eq!(
            app().oneshot(req).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        let req = axum::http::Request::builder()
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
        let req=axum::http::Request::builder().method("POST").uri("/mcp").header("authorization","Bearer secret-test").header("content-type","application/json").body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#)).unwrap();
        let response = app().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().contains_key("mcp-session-id"));
    }

    #[tokio::test]
    async fn binary_build_upload_requires_auth_and_completes_one_shot_flow() {
        use crate::client::ApiClient;
        use httpmock::{
            Method::{PATCH, POST, PUT},
            MockServer,
        };

        let unauth = axum::http::Request::builder()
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

        let router = router_with_local_uploads(
            Arc::new(Server {
                api: Some(ApiClient::with_endpoint(&apple.base_url()).unwrap()),
                reviewer: None,
                developer: None,
            }),
            Options {
                allowed_origins: Vec::new(),
                auth_tokens: vec!["secret-test".into()],
                notary_file_policy: None,
            },
            true,
        );
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/builds/upload?app_id=APP99&version=0.0.1&build_number=1&platform=IOS&file_name=Shiori.ipa")
            .header("authorization", "Bearer secret-test")
            .header("content-type", "application/octet-stream")
            .body(Body::from(payload.as_slice()))
            .unwrap();
        let response = router.oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let receipt: Value = serde_json::from_slice(&bytes).unwrap();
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
}
