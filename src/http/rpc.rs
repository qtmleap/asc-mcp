//! `POST` and `DELETE /mcp`.
//!
//! Cancellation follows the protocol revision. A sessionless (2026-07-28)
//! client cancels by closing the request, which drops the dispatch future. A
//! session client must send `notifications/cancelled`; a dropped connection
//! does not cancel its call, so an Apple write is not cut off by a network
//! fault.
//!
//! A `tools/call` with a progress token from a client that accepts
//! `text/event-stream` is answered as an event stream with heartbeats.
use super::{
    HttpState, allowed, json_response,
    session::{Entry, Refused},
    sse,
};
use crate::{
    output::progress,
    protocol::{self, META_VERSION, Session},
};
use axum::{
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::Value;
use std::sync::{Arc, atomic::Ordering};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

const SESSION_HEADER: &str = "mcp-session-id";

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

pub(super) async fn rpc(
    State(state): State<HttpState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !allowed(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    state.requests.fetch_add(1, Ordering::Relaxed);
    if !header(&headers, "content-type").is_some_and(|v| v.starts_with("application/json")) {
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
    drop(body);
    let method = request["method"].as_str().unwrap_or("");
    let modern = request
        .pointer("/params/_meta")
        .and_then(|m| m.get(META_VERSION))
        .is_some()
        || method == "server/discover";
    if modern {
        if header(&headers, "mcp-method") != Some(method) {
            return StatusCode::BAD_REQUEST.into_response();
        }
        if method == "tools/call"
            && header(&headers, "mcp-name")
                != request.pointer("/params/name").and_then(Value::as_str)
        {
            return StatusCode::BAD_REQUEST.into_response();
        }
        let session = Arc::new(Session::default());
        return match progress_token(&headers, &request) {
            None => respond(dispatch(&state, &request, &session).await),
            Some(token) => {
                let (sink, notifications) = unbounded_channel();
                let call = tracked(state, request, session, token, sink);
                sse::response(Box::pin(call), notifications)
            }
        };
    }
    if method == "initialize" {
        let Some((id, entry)) = state.sessions.create() else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let mut response = respond(dispatch(&state, &request, &entry.session).await);
        if let Ok(value) = HeaderValue::from_str(&id) {
            response.headers_mut().insert(SESSION_HEADER, value);
        }
        return response;
    }
    let Some(id) = header(&headers, SESSION_HEADER) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(entry) = state.sessions.get(id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if method == "notifications/cancelled"
        && request.get("id").is_none()
        && let Some(target) = request.pointer("/params/requestId")
    {
        entry.in_flight.cancel(target);
    }
    if method == "tools/call" && request.get("id").is_some() {
        let token = progress_token(&headers, &request);
        return session_call(state, entry, request, token).await;
    }
    respond(dispatch(&state, &request, &entry.session).await)
}

/// The progress token of a tool call whose client can read an event stream.
fn progress_token(headers: &HeaderMap, request: &Value) -> Option<Value> {
    let call = request["method"] == "tools/call" && request.get("id").is_some();
    let streams = header(headers, "accept").is_some_and(|v| v.contains("text/event-stream"));
    (call && streams)
        .then(|| progress::token(&request["params"]))
        .flatten()
}

/// [`dispatch`] with progress heartbeats sent to `sink`.
async fn tracked(
    state: HttpState,
    request: Value,
    session: Arc<Session>,
    token: Value,
    sink: UnboundedSender<Value>,
) -> Option<Value> {
    let every = state.progress_interval;
    let call = dispatch(&state, &request, &session);
    progress::with_heartbeat(Some(token), sink, every, call).await
}

async fn dispatch(state: &HttpState, request: &Value, session: &Session) -> Option<Value> {
    state
        .server
        .dispatch_with_file_policy(request, session, Some(&state.notary_file_policy))
        .await
}

fn respond(dispatched: Option<Value>) -> Response {
    match dispatched {
        Some(value) => json_response(StatusCode::OK, value),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// Runs a session tool call in its own task, so that only an explicit
/// cancellation or `DELETE` stops it. A cancelled call gets no JSON-RPC
/// response: `202 Accepted` with an empty body, or a stream that just ends.
async fn session_call(
    state: HttpState,
    entry: Entry,
    request: Value,
    token: Option<Value>,
) -> Response {
    let id = request["id"].clone();
    let registration = match entry.in_flight.register(&id) {
        Ok(registration) => registration,
        Err(refused) => {
            let (code, message) = match refused {
                Refused::Duplicate => (-32600, "Duplicate in-flight request ID"),
                Refused::TooMany => (-32000, "Too many concurrent tool calls"),
            };
            return json_response(StatusCode::OK, protocol::error(id, code, message));
        }
    };
    let session = entry.session;
    let (sink, notifications) = unbounded_channel();
    let streaming = token.is_some();
    let task = tokio::spawn(async move {
        let call = async {
            match token {
                Some(token) => tracked(state, request, session, token, sink).await,
                None => dispatch(&state, &request, &session).await,
            }
        };
        tokio::select! {
            biased;
            _ = registration.token.cancelled() => None,
            value = call => value,
        }
    });
    if streaming {
        // A panicked task ends the stream without a response.
        let call = async { task.await.ok().flatten() };
        return sse::response(Box::pin(call), notifications);
    }
    match task.await {
        Ok(value) => respond(value),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub(super) async fn delete(State(state): State<HttpState>, headers: HeaderMap) -> Response {
    if !allowed(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(id) = header(&headers, SESSION_HEADER) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if state.sessions.remove(id) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}
