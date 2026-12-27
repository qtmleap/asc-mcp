//! Discovery restrictions on `POST /v1/builds/upload`, which bypasses MCP
//! dispatch. The configuration is process-wide, so this file holds one test.
use asc_mcp::{
    client::ApiClient,
    http::{Options, router},
    protocol::Server,
};
use axum::{body::Body, http::Request};
use httpmock::MockServer;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

/// Installs the restriction the way startup does, with no credentials present.
fn install(home: &std::path::Path, setting: (&str, &str)) {
    let inherited: Vec<_> = std::env::vars_os()
        .map(|(key, _)| key)
        .filter(|key| key.to_string_lossy().starts_with("ASC_"))
        .collect();
    // SAFETY: the only test of this binary; its runtime is single-threaded and
    // idle here.
    unsafe {
        inherited.iter().for_each(|key| std::env::remove_var(key));
        std::env::set_var("HOME", home);
        std::env::set_var(setting.0, setting.1);
    }
    Server::from_env().unwrap();
}

async fn upload(apple: &MockServer, token: Option<&str>, query: &str) -> (u16, Value) {
    let app = router(
        Arc::new(Server {
            api: Some(ApiClient::with_endpoint(&apple.base_url()).unwrap()),
            reviewer: None,
            developer: None,
        }),
        Options {
            auth_tokens: vec!["secret-test".into()],
            ..Options::default()
        },
    );
    let mut request = Request::builder()
        .method("POST")
        .uri(format!("/v1/builds/upload?{query}"));
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let response = app
        .oneshot(request.body(Body::from("ipa-bytes")).unwrap())
        .await
        .unwrap();
    let status = response.status().as_u16();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&body).unwrap_or_default())
}

#[test]
fn raw_build_upload_obeys_read_only_and_app_allowlist() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let home = tempfile::tempdir().unwrap();
    let apple = MockServer::start();
    let any = apple.mock(|when, then| {
        when.any_request();
        then.status(500);
    });
    let token = Some("secret-test");
    let allowed_app = "app_id=1&version=1.0&build_number=1";

    install(home.path(), ("ASC_READ_ONLY", "true"));
    runtime.block_on(async {
        let (status, body) = upload(&apple, token, allowed_app).await;
        assert_eq!(status, 403, "{body}");
        assert!(body["error"].is_string(), "{body}");
        assert_eq!(upload(&apple, None, allowed_app).await.0, 401);
    });
    any.assert_calls(0);

    install(home.path(), ("ASC_APP_ALLOWLIST", "1"));
    runtime.block_on(async {
        for query in [
            "app_id=2&version=1.0&build_number=1",
            "build_upload_id=UP1",
            "app_id=1&build_upload_id=UP1",
            "version=1.0&build_number=1",
        ] {
            let (status, body) = upload(&apple, token, query).await;
            assert_eq!(status, 403, "{query}: {body}");
        }
    });
    any.assert_calls(0);
    // The listed app is let through to Apple (here a failing mock).
    runtime.block_on(async {
        assert_eq!(upload(&apple, token, allowed_app).await.0, 502);
    });
    any.assert_calls(1);
}
