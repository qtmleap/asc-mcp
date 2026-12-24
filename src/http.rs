//! Streamable HTTP transport. Authentication and origin checks precede dispatch.
//! There is no standalone `GET` stream because the server emits no unsolicited
//! pushes; a call that asks for progress is answered with its own event stream.
mod build_upload;
mod rpc;
mod session;
mod sse;
#[cfg(test)]
mod tests;

use crate::{notary::LocalFilePolicy, output::progress, protocol::Server};
use anyhow::{Result, bail};
use axum::{
    Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::Value;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

#[derive(Clone)]
struct HttpState {
    server: Arc<Server>,
    sessions: session::Store,
    origins: Arc<Vec<String>>,
    tokens: Arc<Vec<String>>,
    requests: Arc<AtomicU64>,
    allow_local_uploads: bool,
    progress_interval: Duration,
    /// Policy for every tool that reads or writes a local file.
    notary_file_policy: Arc<LocalFilePolicy>,
}
#[derive(Clone, Default)]
pub struct Options {
    pub allowed_origins: Vec<String>,
    pub auth_tokens: Vec<String>,
    /// Local-file tool policy (`ASC_NOTARY_ALLOWED_DIRS` /
    /// `--notary-allowed-dirs`); `None` means `Disabled` on HTTP.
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

pub fn router(server: Arc<Server>, options: Options) -> Router {
    routes(state(server, options))
}

fn state(server: Arc<Server>, options: Options) -> HttpState {
    HttpState {
        server,
        sessions: session::Store::default(),
        origins: Arc::new(options.allowed_origins),
        tokens: Arc::new(options.auth_tokens),
        requests: Arc::new(AtomicU64::new(0)),
        allow_local_uploads: false,
        progress_interval: progress::DEFAULT_INTERVAL,
        notary_file_policy: Arc::new(
            options
                .notary_file_policy
                .unwrap_or(LocalFilePolicy::Disabled),
        ),
    }
}

fn routes(state: HttpState) -> Router {
    let mcp_route = post(rpc::rpc)
        .delete(rpc::delete)
        .get(|| async { StatusCode::METHOD_NOT_ALLOWED })
        .options(|| async { StatusCode::NO_CONTENT })
        .layer(DefaultBodyLimit::max(256 << 20));
    Router::new()
        .route("/mcp", mcp_route)
        // The handler bounds and reads its own body, after its checks.
        .route("/v1/builds/upload", post(build_upload::upload_build))
        .route("/healthz", get(|| async { (StatusCode::OK, "ok") }))
        .route("/metrics", get(metrics))
        .with_state(state)
}
fn socket_address(addr: &str, options: &Options) -> Result<std::net::SocketAddr> {
    let addr = if addr.starts_with(':') {
        format!("0.0.0.0{addr}")
    } else {
        addr.into()
    };
    let socket: std::net::SocketAddr = addr.parse()?;
    if !socket.ip().is_loopback() && options.auth_tokens.is_empty() {
        bail!("non-loopback HTTP listener requires --auth-tokens")
    }
    Ok(socket)
}
pub async fn serve(server: Arc<Server>, addr: &str, options: Options) -> Result<()> {
    let socket = socket_address(addr, &options)?;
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
    let socket = socket_address(addr, &options)?;
    // The TLS private key must never be uploadable through a local-file tool.
    crate::notary::denylist::register_credential_path(key.into());
    let config = axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key).await?;
    axum_server::bind_rustls(socket, config)
        .serve(router(server, options).into_make_service())
        .await?;
    Ok(())
}
