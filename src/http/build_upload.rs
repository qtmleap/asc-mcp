//! `POST /v1/builds/upload`: the raw-bytes form of the `upload_build` tool.
//!
//! It does not pass through MCP dispatch, so it applies the same discovery
//! policy and output rendering itself. Every refusal happens before the body is
//! read and before any Apple request.
use super::{HttpState, allowed, json_response};
use crate::{
    api_error, output,
    uploads::{self, BuildBinaryUploadRequest},
};
use axum::{
    body::Body,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

/// Unknown parameters are refused: a misspelled or unsupported one (`dry_run`)
/// must not be dropped from a write.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BuildUploadQuery {
    build_upload_id: Option<String>,
    app_id: Option<String>,
    version: Option<String>,
    build_number: Option<String>,
    platform: Option<String>,
    file_name: Option<String>,
    uti: Option<String>,
    asset_type: Option<String>,
}

/// Trimmed, with blank treated as absent, so that the policy check and the
/// upload see the same identifiers.
fn present(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

fn failure(status: StatusCode, error: &anyhow::Error) -> Response {
    let (text, structured) = api_error::public_error(error);
    let rendered = output::render_error(uploads::UPLOAD_BUILD_NAME, text, structured);
    let mut body = json!({ "error": rendered["content"][0]["text"] });
    if let Some(details) = rendered.get("structuredContent") {
        body["details"] = details.clone();
    }
    json_response(status, body)
}

pub(super) async fn upload_build(
    State(state): State<HttpState>,
    headers: HeaderMap,
    query: Result<Query<BuildUploadQuery>, axum::extract::rejection::QueryRejection>,
    body: Body,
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
    let query = match query {
        Ok(Query(query)) => query,
        Err(rejection) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": rejection.body_text() }),
            );
        }
    };
    let request = BuildBinaryUploadRequest {
        build_upload_id: present(query.build_upload_id),
        app_id: present(query.app_id),
        version: query.version,
        build_number: query.build_number,
        platform: query.platform,
        file_name: query.file_name.unwrap_or_else(|| "app.ipa".into()),
        uti: query.uti,
        asset_type: query.asset_type,
    };
    let policy_args = json!({
        "app_id": request.app_id,
        "build_upload_id": request.build_upload_id,
    });
    // Before buffering up to MAX_UPLOAD_SIZE: a read-only or restricted server
    // does not accept the body at all.
    if let Err(err) = state
        .server
        .authorize(uploads::UPLOAD_BUILD_NAME, &policy_args)
        .await
    {
        return failure(StatusCode::FORBIDDEN, &err);
    }
    let Ok(body) = axum::body::to_bytes(body, uploads::MAX_UPLOAD_SIZE).await else {
        return json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "request body exceeds maximum upload size or was interrupted" }),
        );
    };
    if let Err(err) = uploads::validate_build_binary_request(&request, body.len()) {
        return failure(StatusCode::BAD_REQUEST, &err);
    }
    match uploads::upload_build_binary_inner(client, &request, &body, state.allow_local_uploads)
        .await
    {
        Ok(receipt) => {
            let options = output::Options::default();
            let rendered = output::render(uploads::UPLOAD_BUILD_NAME, &options, receipt);
            let receipt: Value = rendered["structuredContent"].clone();
            json_response(StatusCode::OK, receipt)
        }
        Err(err) => failure(StatusCode::BAD_GATEWAY, &err),
    }
}
