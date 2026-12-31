#![allow(dead_code)]
use asc_mcp::{client::ApiClient, release::cancel};
use httpmock::{
    Method::{DELETE, GET},
    Mock, MockServer,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Differs from the version ID on purpose: the ID must come from Apple.
pub const SUBMISSION: &str = "sub1";
pub const PENDING: &str = "PENDING_DEVELOPER_RELEASE";

pub fn version(platform: &str, state: &str, build: &str) -> Value {
    json!({"data":{
        "type":"appStoreVersions",
        "id":"v1",
        "attributes":{"platform":platform,"releaseType":"MANUAL","appVersionState":state,"versionString":"1.2.3"},
        "relationships":{
            "app":{"data":{"type":"apps","id":"app1"}},
            "build":{"data":{"type":"builds","id":build}},
            "appStoreVersionSubmission":{"data":{"type":"appStoreVersionSubmissions","id":SUBMISSION}}
        }
    }})
}

pub fn held() -> Value {
    version("IOS", PENDING, "build1")
}

/// A held version with one value replaced; `Null` keeps the key.
pub fn held_with(pointer: &str, value: Value) -> Value {
    let mut body = held();
    *body.pointer_mut(pointer).unwrap() = value;
    body
}

pub async fn get<'a>(server: &'a MockServer, body: Value) -> Mock<'a> {
    server
        .mock_async(move |when, then| {
            when.method(GET)
                .path("/v1/appStoreVersions/v1")
                .query_param("include", "app,build,appStoreVersionSubmission");
            then.status(200).json_body(body);
        })
        .await
}

pub async fn delete(server: &MockServer, status: u16) -> Mock<'_> {
    server
        .mock_async(move |when, then| {
            when.method(DELETE)
                .path(format!("/v1/appStoreVersionSubmissions/{SUBMISSION}"));
            then.status(status);
        })
        .await
}

/// Any write at all, whatever its method or path.
pub async fn any_write(server: &MockServer) -> Mock<'_> {
    server
        .mock_async(|when, then| {
            when.is_true(|request| request.method().as_str() != "GET");
            then.status(204);
        })
        .await
}

pub fn client(server: &MockServer) -> ApiClient {
    ApiClient::with_endpoint(&server.base_url()).unwrap()
}

pub fn preview_args() -> Value {
    json!({"app_id":"app1","version_id":"v1","expected_version_string":"1.2.3","expected_build_id":"build1"})
}

pub fn confirm_args(token: &str) -> Value {
    let mut value = preview_args();
    value["dry_run"] = json!(false);
    value["confirmation_token"] = json!(token);
    value
}

pub async fn prepare(client: &ApiClient, root: &Path) -> String {
    let result = cancel::call(client, root, &preview_args()).await.unwrap();
    assert_eq!(result["status"], "prepared", "{result}");
    result["confirmation_token"].as_str().unwrap().to_owned()
}

pub async fn error(client: &ApiClient, root: &Path, args: &Value) -> String {
    match cancel::call(client, root, args).await {
        Ok(value) => panic!("expected a refusal, got {value}"),
        Err(error) => error.to_string(),
    }
}

pub fn receipt_path(root: &Path) -> PathBuf {
    std::fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            name.starts_with("cancel_release-") && name.ends_with(".json")
        })
        .unwrap()
}

pub fn edit_receipt(root: &Path, edit: impl FnOnce(&mut Value)) {
    let path = receipt_path(root);
    let mut receipt = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    edit(&mut receipt);
    std::fs::write(path, serde_json::to_vec(&receipt).unwrap()).unwrap();
}
