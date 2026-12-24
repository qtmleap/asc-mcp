//! Local-file policy of every upload tool on stdio and Streamable HTTP. Each
//! refusal must happen before any request reaches Apple.
#![cfg(unix)]
use asc_mcp::{
    client::ApiClient,
    http::{Options, router},
    notary::{LocalFilePolicy, denylist::register_credential_path},
    protocol::Server,
    uploads,
};
use axum::body::Body;
use base64::{Engine, engine::general_purpose::STANDARD};
use httpmock::{
    Method::{DELETE, GET, PATCH, POST, PUT},
    MockServer,
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use tower::ServiceExt;

/// Every tool that accepts `file_path`, with its other required arguments.
fn upload_tools() -> Vec<(&'static str, Value)> {
    vec![
        (
            "upload_build",
            json!({"app_id":"APP","version":"1.0","build_number":"1"}),
        ),
        ("upload_build_file", json!({"build_upload_id":"P"})),
        ("upload_app_screenshot", json!({"screenshot_set_id":"P"})),
        ("upload_app_preview", json!({"preview_set_id":"P"})),
        ("upload_review_attachment", json!({"review_detail_id":"P"})),
        ("upload_background_asset_file", json!({"version_id":"P"})),
        (
            "upload_game_center_leaderboard_set_image",
            json!({"localization_id":"P"}),
        ),
        (
            "upload_game_center_activity_image",
            json!({"localization_id":"P"}),
        ),
        (
            "upload_game_center_challenge_image",
            json!({"localization_id":"P"}),
        ),
    ]
}
fn with(args: &Value, key: &str, value: &str) -> Value {
    let mut args = args.clone();
    args["file_name"] = json!("artifact.bin");
    args[key] = json!(value);
    args
}

struct Files {
    _dir: tempfile::TempDir,
    good: PathBuf,
    /// Label and path of files that every policy must refuse.
    credentials: Vec<(&'static str, PathBuf)>,
    outside: PathBuf,
    allowed: LocalFilePolicy,
}
impl Files {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let trusted = root.join("trusted");
        std::fs::create_dir(&trusted).unwrap();
        let good = trusted.join("good.bin");
        std::fs::write(&good, b"payload").unwrap();
        let outside = root.join("outside.bin");
        std::fs::write(&outside, b"payload").unwrap();
        let key = root.join("AuthKey.p8");
        std::fs::write(&key, b"private").unwrap();
        register_credential_path(key.clone());
        let soft = trusted.join("soft.bin");
        std::os::unix::fs::symlink(&key, &soft).unwrap();
        let hard = trusted.join("hard.bin");
        std::fs::hard_link(&key, &hard).unwrap();
        Self {
            good,
            credentials: vec![("symlink", soft), ("hardlink", hard), ("direct", key)],
            outside,
            allowed: LocalFilePolicy::allowed_dirs(&[trusted]).unwrap(),
            _dir: dir,
        }
    }
}

/// Apple mock that accepts any reserve, chunk and commit for `payload`.
struct Apple<'a> {
    server: &'a MockServer,
    post: httpmock::Mock<'a>,
    put: httpmock::Mock<'a>,
    patch: httpmock::Mock<'a>,
    /// GET and DELETE, which no upload tool sends.
    other: Vec<httpmock::Mock<'a>>,
}
impl<'a> Apple<'a> {
    async fn new(server: &'a MockServer) -> Apple<'a> {
        let chunk = server.url("/chunk");
        let post = server
            .mock_async(|when, then| {
                when.method(POST);
                then.status(201)
                    .json_body(json!({"data":{"id":"NEW","attributes":{
                    "uploadOperations":[{"method":"PUT","url":chunk,"offset":0,"length":7}]}}}));
            })
            .await;
        let put = server
            .mock_async(|when, then| {
                when.method(PUT).path("/chunk").body("payload");
                then.status(200);
            })
            .await;
        let patch = server
            .mock_async(|when, then| {
                when.method(PATCH);
                then.status(200).json_body(json!({"data":{"id":"NEW"}}));
            })
            .await;
        let mut other = Vec::new();
        for method in [GET, DELETE] {
            other.push(
                server
                    .mock_async(|when, then| {
                        when.method(method);
                        then.status(200).json_body(json!({"data":[]}));
                    })
                    .await,
            );
        }
        Apple {
            server,
            post,
            put,
            patch,
            other,
        }
    }
    fn api(&self) -> ApiClient {
        ApiClient::with_endpoint(&self.server.base_url()).unwrap()
    }
    async fn assert_untouched(&self) {
        self.post.assert_calls_async(0).await;
        self.put.assert_calls_async(0).await;
        self.patch.assert_calls_async(0).await;
        for mock in &self.other {
            mock.assert_calls_async(0).await;
        }
    }
    async fn assert_delivered(&self, uploads: usize) {
        self.put.assert_calls_async(uploads).await;
        self.patch.assert_calls_async(uploads).await;
    }
}
fn server(api: ApiClient) -> Server {
    Server {
        api: Some(api),
        reviewer: None,
        developer: None,
    }
}

/// `tools/call` through `/mcp`; returns `(isError, text)`.
async fn http_call(app: &axum::Router, tool: &str, args: Value) -> (bool, String) {
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
        "name":tool,"arguments":args,"_meta":{
            "io.modelcontextprotocol/protocolVersion":"2026-07-28",
            "io.modelcontextprotocol/clientCapabilities":{}}}});
    let request = axum::http::Request::post("/mcp")
        .header("content-type", "application/json")
        .header("mcp-method", "tools/call")
        .header("mcp-name", tool)
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    let result = &value["result"];
    (
        result["isError"] == true,
        result["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .into(),
    )
}
fn app(api: ApiClient, policy: Option<LocalFilePolicy>) -> axum::Router {
    router(
        Arc::new(server(api)),
        Options {
            notary_file_policy: policy,
            ..Options::default()
        },
    )
}

#[tokio::test]
async fn http_without_directories_rejects_paths_but_accepts_base64() {
    let files = Files::new();
    let mock = MockServer::start_async().await;
    let apple = Apple::new(&mock).await;
    let app = app(apple.api(), None);
    for (tool, args) in upload_tools() {
        let args = with(&args, "file_path", files.good.to_str().unwrap());
        let (failed, text) = http_call(&app, tool, args).await;
        assert!(failed, "{tool}: {text}");
        assert!(
            text.contains("ASC_NOTARY_ALLOWED_DIRS") && text.contains("file_data_base64"),
            "{tool}: {text}"
        );
    }
    apple.assert_untouched().await;
    for (tool, args) in upload_tools() {
        let args = with(&args, "file_data_base64", &STANDARD.encode(b"payload"));
        let (failed, text) = http_call(&app, tool, args).await;
        assert!(!failed, "{tool}: {text}");
    }
    apple.assert_delivered(upload_tools().len()).await;
}

#[tokio::test]
async fn http_with_directories_accepts_only_safe_files_inside_them() {
    let files = Files::new();
    let mock = MockServer::start_async().await;
    let apple = Apple::new(&mock).await;
    let app = app(apple.api(), Some(files.allowed.clone()));
    for (tool, args) in upload_tools() {
        let mut refused = files.credentials.clone();
        refused.push(("outside", files.outside.clone()));
        for (label, path) in refused {
            let args = with(&args, "file_path", path.to_str().unwrap());
            let (failed, text) = http_call(&app, tool, args).await;
            assert!(failed, "{tool} {label}: {text}");
            assert!(!text.contains(path.to_str().unwrap()), "{tool}: {text}");
        }
    }
    apple.assert_untouched().await;
    for (tool, args) in upload_tools() {
        let args = with(&args, "file_path", files.good.to_str().unwrap());
        let (failed, text) = http_call(&app, tool, args).await;
        assert!(!failed, "{tool}: {text}");
    }
    apple.assert_delivered(upload_tools().len()).await;
}

#[tokio::test]
async fn stdio_refuses_credentials_and_honors_configured_directories() {
    let files = Files::new();
    let mock = MockServer::start_async().await;
    let apple = Apple::new(&mock).await;
    for (policy, outside_allowed) in [
        (LocalFilePolicy::Unrestricted, true),
        (files.allowed.clone(), false),
    ] {
        let server = server(apple.api().with_notary_file_policy(policy));
        for (tool, args) in upload_tools() {
            let mut refused = files.credentials.clone();
            if !outside_allowed {
                refused.push(("outside", files.outside.clone()));
            }
            for (label, path) in refused {
                let args = with(&args, "file_path", path.to_str().unwrap());
                let result = server.call(tool, &args).await;
                assert!(result.is_err(), "{tool} {label}: {result:?}");
            }
        }
    }
    apple.assert_untouched().await;
    // The stdio default still accepts any other regular file.
    let server = server(
        apple
            .api()
            .with_notary_file_policy(LocalFilePolicy::Unrestricted),
    );
    for (tool, args) in upload_tools() {
        let args = with(&args, "file_path", files.outside.to_str().unwrap());
        server
            .call(tool, &args)
            .await
            .unwrap_or_else(|e| panic!("{tool}: {e}"));
    }
    apple.assert_delivered(upload_tools().len()).await;
}

/// A new catalogue tool with `file_path` must be added to this suite.
#[test]
fn suite_and_descriptions_cover_every_catalogue_file_path_tool() {
    let mut tools = asc_mcp::catalog::tools();
    tools.push(uploads::upload_build_tool());
    uploads::enhance(&mut tools);
    let mut listed = Vec::new();
    for tool in &tools {
        if let Some(spec) = tool.pointer("/inputSchema/properties/file_path") {
            let text = spec["description"].as_str().unwrap();
            assert!(text.contains("ASC_NOTARY_ALLOWED_DIRS"), "{}", tool["name"]);
            listed.push(tool["name"].as_str().unwrap());
        }
    }
    let mut covered: Vec<_> = upload_tools().into_iter().map(|(name, _)| name).collect();
    listed.sort_unstable();
    covered.sort_unstable();
    assert_eq!(listed, covered);
}
