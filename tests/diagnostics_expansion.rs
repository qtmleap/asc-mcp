//! Offline behaviour of the diagnostics domain. The module is included by path
//! so this suite does not depend on how the server registers it.
mod api_error {
    pub use asc_mcp::api_error::ApiError;
}
mod api_tools {
    pub use asc_mcp::api_tools::resource_segment;
}
mod client {
    pub use asc_mcp::client::ApiClient;
}
#[path = "../src/expansion/diagnostics.rs"]
mod diagnostics;
#[path = "diagnostics_expansion/safety.rs"]
mod safety;

use asc_mcp::client::ApiClient;
use httpmock::{Method::GET, Method::PATCH, Method::POST, Method::PUT, MockServer};
use serde_json::{Value, json};
use std::collections::HashSet;

fn client(server: &MockServer) -> ApiClient {
    ApiClient::with_endpoint(&server.base_url()).unwrap()
}

async fn call(client: &ApiClient, name: &str, args: Value) -> anyhow::Result<Value> {
    diagnostics::handle(client, name, &args)
        .await
        .map(|v| v.expect("handled"))
}

async fn get<'a>(server: &'a MockServer, path: &str, body: Value) -> httpmock::Mock<'a> {
    let path = path.to_owned();
    server
        .mock_async(move |when, then| {
            when.method(GET).path(path);
            then.status(200).json_body(body);
        })
        .await
}

#[test]
fn descriptors_are_unique_new_and_annotated() {
    let legacy: HashSet<_> = asc_mcp::catalog::tools()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    let mut seen = HashSet::new();
    for tool in diagnostics::tools() {
        let name = tool["name"].as_str().unwrap();
        assert!(seen.insert(name.to_owned()), "duplicate {name}");
        assert!(!legacy.contains(name), "{name} overlaps the catalogue");
        assert!(tool["annotations"]["readOnlyHint"].is_boolean());
        assert!(tool["annotations"]["destructiveHint"].is_boolean());
        assert_eq!(
            name.starts_with("delete_"),
            tool["annotations"]["destructiveHint"] == true,
            "{name}"
        );
    }
}

#[test]
fn enhance_keeps_required_arguments() {
    let mut tools = asc_mcp::catalog::tools();
    diagnostics::enhance(&mut tools);
    let start = tools
        .iter()
        .find(|t| t["name"] == "start_ci_build_run")
        .unwrap();
    assert_eq!(start["inputSchema"]["required"], json!(["workflow_id"]));
    assert!(start["inputSchema"]["properties"]["branch"].is_object());
}

#[tokio::test]
async fn failed_run_reports_action_issues_and_tests_in_one_call() {
    let server = MockServer::start_async().await;
    get(
        &server,
        "/v1/ciBuildRuns/run1",
        json!({"data":{"id":"run1","attributes":{
        "completionStatus":"FAILED","sourceCommit":{"commitSha":"abc"}}}}),
    )
    .await;
    get(&server, "/v1/ciBuildRuns/run1/actions", json!({"data":[
        {"id":"ok","attributes":{"name":"Build","completionStatus":"SUCCEEDED"}},
        {"id":"bad","attributes":{"name":"Test","actionType":"TEST","completionStatus":"FAILED"}}
    ]})).await;
    let long = "x".repeat(2000);
    get(
        &server,
        "/v1/ciBuildActions/bad/issues",
        json!({"data":[
            {"attributes":{"issueType":"WARNING","message":"w"}},
            {"attributes":{"issueType":"ERROR","message":long}}
        ]}),
    )
    .await;
    get(
        &server,
        "/v1/ciBuildActions/bad/testResults",
        json!({"data":[
            {"attributes":{"name":"passes","status":"SUCCESS"}},
            {"attributes":{"name":"fails","status":"FAILURE","message":"boom"}}
        ]}),
    )
    .await;
    server
        .mock_async(|when, then| {
            when.method(GET).path("/v1/ciBuildActions/bad/artifacts");
            then.status(500);
        })
        .await;
    let out = call(
        &client(&server),
        "diagnose_ci_build_run",
        json!({"build_run_id":"run1","max_items":1}),
    )
    .await
    .unwrap();
    let action = &out["failing_actions"][0];
    assert_eq!(action["name"], "Test");
    assert_eq!(action["issues"]["items"][0]["type"], "ERROR");
    assert_eq!(action["issues"]["truncated"], true);
    assert!(
        action["issues"]["items"][0]["message"]
            .as_str()
            .unwrap()
            .len()
            < 1100
    );
    assert_eq!(action["failed_tests"]["items"][0]["name"], "fails");
    assert_eq!(action["failed_tests"]["matched"], 1);
    assert!(action["artifacts"]["unavailable"].is_string());
    assert_eq!(out["other_actions"][0]["id"], "ok");
    assert_eq!(out["build_run"]["commit_sha"], "abc");
}

#[tokio::test]
async fn start_by_branch_echoes_reference_and_commit() {
    let server = MockServer::start_async().await;
    get(
        &server,
        "/v1/ciWorkflows/wf/repository",
        json!({"data":{"id":"repo"}}),
    )
    .await;
    get(
        &server,
        "/v1/scmRepositories/repo/gitReferences",
        json!({"data":[
            {"id":"tag","attributes":{"name":"main","kind":"TAG"}},
            {"id":"ref","attributes":{"name":"main","kind":"BRANCH"}}
        ]}),
    )
    .await;
    let post = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/v1/ciBuildRuns")
                .json_body(json!({"data":{
                "type":"ciBuildRuns","attributes":{"clean":true},
                "relationships":{
                    "workflow":{"data":{"type":"ciWorkflows","id":"wf"}},
                    "sourceBranchOrTag":{"data":{"type":"scmGitReferences","id":"ref"}}
                }}}));
            then.status(201).json_body(json!({"data":{"id":"run"}}));
        })
        .await;
    get(&server, "/v1/ciBuildRuns/run", json!({
        "data":{"id":"run","attributes":{"sourceCommit":{"commitSha":"abc"}},
            "relationships":{"sourceBranchOrTag":{"data":{"id":"ref","type":"scmGitReferences"}}}},
        "included":[{"id":"ref","attributes":{"name":"main","kind":"BRANCH"}}]
    })).await;
    let out = call(
        &client(&server),
        "start_ci_build_run",
        json!({"workflow_id":"wf","branch":"main","clean":true}),
    )
    .await
    .unwrap();
    post.assert_calls_async(1).await;
    assert_eq!(out["data"]["id"], "run");
    assert_eq!(out["resolved"]["status"], "resolved");
    assert_eq!(out["resolved"]["git_reference"]["name"], "main");
    assert_eq!(out["resolved"]["commit_sha"], "abc");
}

#[tokio::test]
async fn legacy_start_keeps_body_and_survives_failed_readback() {
    let server = MockServer::start_async().await;
    let post = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/v1/ciBuildRuns")
                .json_body(json!({"data":{
                "type":"ciBuildRuns",
                "relationships":{"workflow":{"data":{"type":"ciWorkflows","id":"wf"}}}}}));
            then.status(201).json_body(json!({"data":{"id":"run"}}));
        })
        .await;
    let out = call(
        &client(&server),
        "start_ci_build_run",
        json!({"workflow_id":"wf"}),
    )
    .await
    .unwrap();
    post.assert_calls_async(1).await;
    assert_eq!(out["resolved"]["status"], "readback_failed");
}

#[tokio::test]
async fn invalid_start_and_route_arguments_make_no_request() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    for (name, args) in [
        (
            "start_ci_build_run",
            json!({"workflow_id":"wf","branch":"a","tag":"b"}),
        ),
        (
            "start_ci_build_run",
            json!({"workflow_id":"wf","brnach":"a"}),
        ),
        ("list_ci_issues", json!({"action_id":"../apps"})),
        (
            "list_ci_issues",
            json!({"action_id":"a","cursor":format!("{}/v1/users", server.base_url())}),
        ),
        ("update_game_center_group", json!({"group_id":"g"})),
        (
            "update_ci_workflow",
            json!({"workflow_id":"w","actions":[{"bogus":1}]}),
        ),
    ] {
        let error = call(&client, name, args).await.unwrap_err().to_string();
        assert!(!error.contains("404"), "{name}: {error}");
    }
}

#[tokio::test]
async fn workflow_update_can_clear_a_condition() {
    let server = MockServer::start_async().await;
    let patch = server
        .mock_async(|when, then| {
            when.method(PATCH)
                .path("/v1/ciWorkflows/w")
                .json_body(json!({"data":{
                "type":"ciWorkflows","id":"w",
                "attributes":{"tagStartCondition":null,"isEnabled":false}}}));
            then.status(200).json_body(json!({"data":{"id":"w"}}));
        })
        .await;
    call(
        &client(&server),
        "update_ci_workflow",
        json!({"workflow_id":"w","tag_start_condition":null,"is_enabled":false}),
    )
    .await
    .unwrap();
    patch.assert_calls_async(1).await;
}

#[tokio::test]
async fn download_urls_and_key_blobs_are_redacted() {
    let server = MockServer::start_async().await;
    get(
        &server,
        "/v1/alternativeDistributionPackageVersions/p/variants",
        json!({"data":[{"attributes":{
        "url":"https://signed.example/secret","alternativeDistributionKeyBlob":"blob"}}]}),
    )
    .await;
    get(
        &server,
        "/v1/ciBuildActions/a/artifacts",
        json!({"data":[{"attributes":{
        "downloadUrl":"https://signed.example/secret","fileName":"log.zip"}}]}),
    )
    .await;
    let client = client(&server);
    for (name, args) in [
        (
            "list_alternative_distribution_package_variants",
            json!({"package_version_id":"p"}),
        ),
        ("list_ci_artifacts", json!({"action_id":"a"})),
    ] {
        let out = call(&client, name, args).await.unwrap().to_string();
        assert!(
            !out.contains("secret") && !out.contains("\"blob\""),
            "{out}"
        );
    }
}

#[tokio::test]
async fn image_upload_reserves_sends_and_commits() {
    let server = MockServer::start_async().await;
    let url = format!("{}/chunk", server.base_url());
    server
        .mock_async(move |when, then| {
            when.method(POST).path("/v2/gameCenterAchievementImages");
            then.status(201)
                .json_body(json!({"data":{"id":"img","attributes":{"uploadOperations":[
                {"method":"PUT","url":url,"offset":0,"length":3,"requestHeaders":[]}]}}}));
        })
        .await;
    let chunk = server
        .mock_async(|when, then| {
            when.method(PUT).path("/chunk").body("abc");
            then.status(200);
        })
        .await;
    let commit = server
        .mock_async(|when, then| {
            when.method(PATCH)
                .path("/v2/gameCenterAchievementImages/img");
            then.status(200).json_body(json!({"data":{"id":"img"}}));
        })
        .await;
    let out = call(
        &client(&server),
        "upload_game_center_achievement_image",
        json!({"localization_id":"l","file_name":"a.png","file_data_base64":"YWJj"}),
    )
    .await
    .unwrap();
    assert_eq!(out["data"]["id"], "img");
    chunk.assert_calls_async(1).await;
    commit.assert_calls_async(1).await;
}
