//! Refusals and failure reporting around writes and ambiguous input.
use super::{call, client, get};
use httpmock::{Method, Method::GET, Method::PATCH, Method::POST, Method::PUT, MockServer};
use serde_json::{Value, json};

async fn any<'a>(server: &'a MockServer, method: Method) -> httpmock::Mock<'a> {
    server
        .mock_async(move |when, then| {
            when.method(method);
            then.status(200).json_body(json!({"data":{"id":"x"}}));
        })
        .await
}

/// Reserve asset `img` of three bytes with the given `(offset, length)` chunks.
async fn reserve(server: &MockServer, chunks: &[(u64, u64)]) {
    let url = format!("{}/chunk", server.base_url());
    let operations: Vec<Value> = chunks
        .iter()
        .map(|(offset, length)| json!({"method":"PUT","url":url,"offset":offset,"length":length}))
        .collect();
    server
        .mock_async(move |when, then| {
            when.method(POST).path("/v2/gameCenterAchievementImages");
            then.status(201).json_body(
                json!({"data":{"id":"img","attributes":{"uploadOperations":operations}}}),
            );
        })
        .await;
}

async fn upload(server: &MockServer) -> anyhow::Result<Value> {
    call(
        &client(server),
        "upload_game_center_achievement_image",
        json!({"localization_id":"l","file_name":"a.png","file_data_base64":"YWJj"}),
    )
    .await
}

#[tokio::test]
async fn incomplete_or_overlapping_coverage_sends_nothing() {
    for chunks in [
        &[(0, 2)][..],
        &[(1, 2)],
        &[(0, 1), (2, 1)],
        &[(0, 2), (1, 2)],
        &[(0, 3), (0, 3)],
        &[(0, 0), (0, 3)],
        &[(u64::MAX, 2)],
    ] {
        let server = MockServer::start_async().await;
        reserve(&server, chunks).await;
        let put = any(&server, PUT).await;
        let patch = any(&server, PATCH).await;
        let error = format!("{:#}", upload(&server).await.unwrap_err());
        assert!(error.contains("img"), "{chunks:?}: {error}");
        put.assert_calls_async(0).await;
        patch.assert_calls_async(0).await;
    }
}

#[tokio::test]
async fn complete_coverage_is_accepted_in_any_order() {
    let server = MockServer::start_async().await;
    reserve(&server, &[(2, 1), (0, 2)]).await;
    let put = any(&server, PUT).await;
    any(&server, PATCH).await;
    upload(&server).await.unwrap();
    put.assert_calls_async(2).await;
}

#[tokio::test]
async fn failed_commit_names_the_asset_and_says_what_is_safe() {
    for (status, unknown) in [(500, true), (408, true), (200, true), (422, false)] {
        let server = MockServer::start_async().await;
        reserve(&server, &[(0, 3)]).await;
        any(&server, PUT).await;
        let commit = server
            .mock_async(move |when, then| {
                when.method(PATCH);
                // A 200 that is not JSON also leaves the outcome unknown.
                then.status(status).body("not json");
            })
            .await;
        // The message shown to the caller is the outermost one.
        let error = upload(&server).await.unwrap_err().to_string();
        assert!(error.contains("asset img"), "{status}: {error}");
        assert_eq!(
            error.contains("check the state of that asset before deleting it or retrying"),
            unknown,
            "{status}: {error}"
        );
        commit.assert_calls_async(1).await;
    }
}

fn branch(id: Value, name: &str) -> Value {
    json!({"id":id,"attributes":{
        "name":name,"canonicalName":format!("refs/heads/{name}"),"kind":"BRANCH"}})
}

async fn repository(server: &MockServer) {
    get(
        server,
        "/v1/ciWorkflows/wf/repository",
        json!({"data":{"id":"repo"}}),
    )
    .await;
}

async fn start(server: &MockServer, args: Value) -> anyhow::Result<Value> {
    call(&client(server), "start_ci_build_run", args).await
}

#[tokio::test]
async fn ambiguous_or_invalid_references_start_nothing() {
    let twice = vec![branch(json!("a"), "main"), branch(json!("b"), "main")];
    for (references, expected) in [
        (twice, "ambiguous"),
        (vec![branch(Value::Null, "main")], "valid reference ID"),
        (vec![branch(json!("a b"), "main")], "valid reference ID"),
        (vec![branch(json!(".."), "main")], "valid reference ID"),
    ] {
        let server = MockServer::start_async().await;
        repository(&server).await;
        get(
            &server,
            "/v1/scmRepositories/repo/gitReferences",
            json!({"data":references}),
        )
        .await;
        let post = any(&server, POST).await;
        let args = json!({"workflow_id":"wf","branch":"main"});
        let error = format!("{:#}", start(&server, args).await.unwrap_err());
        assert!(error.contains(expected), "{error}");
        post.assert_calls_async(0).await;
    }
}

#[tokio::test]
async fn truncated_reference_list_needs_a_canonical_name() {
    let server = MockServer::start_async().await;
    repository(&server).await;
    let path = "/v1/scmRepositories/repo/gitReferences";
    let next = format!("{}{path}?cursor=2", server.base_url());
    let first = json!({"data":[branch(json!("a"), "main")],"links":{"next":next.clone()}});
    server
        .mock_async(move |when, then| {
            when.method(GET).path(path).query_param("limit", "200");
            then.status(200).json_body(first);
        })
        .await;
    server
        .mock_async(move |when, then| {
            when.method(GET).path(path).query_param("cursor", "2");
            then.status(200)
                .json_body(json!({"data":[],"links":{"next":next}}));
        })
        .await;
    let post = any(&server, POST).await;
    let args = json!({"workflow_id":"wf","branch":"main"});
    let error = start(&server, args).await.unwrap_err().to_string();
    assert!(error.contains("may be ambiguous"), "{error}");
    post.assert_calls_async(0).await;
    let args = json!({"workflow_id":"wf","branch":"refs/heads/main"});
    start(&server, args).await.unwrap();
    post.assert_calls_async(1).await;
}

#[tokio::test]
async fn limit_with_cursor_is_refused_without_a_request() {
    let server = MockServer::start_async().await;
    let read = any(&server, GET).await;
    for (name, mut args, path) in [
        (
            "list_ci_issues",
            json!({"action_id":"a"}),
            "/v1/ciBuildActions/a/issues",
        ),
        (
            "list_game_center_group_resources",
            json!({"group_id":"g","resource":"activities"}),
            "/v1/gameCenterGroups/g/gameCenterActivities",
        ),
    ] {
        args["cursor"] = json!(format!("{}{path}?cursor=2", server.base_url()));
        args["limit"] = json!(5);
        let error = call(&client(&server), name, args.clone())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("limit cannot be combined"),
            "{name}: {error}"
        );
        args["limit"] = Value::Null;
        call(&client(&server), name, args).await.unwrap();
    }
    read.assert_calls_async(2).await;
}

#[tokio::test]
async fn queue_result_filter_is_closed_and_rule_filter_is_not() {
    let server = MockServer::start_async().await;
    let read = any(&server, GET).await;
    let client = client(&server);
    let metrics = |metric: &str, key: &str, filter: &str| {
        let mut args = json!({"metric":metric,"granularity":"P1D","filter_result":filter});
        args[key] = json!("i");
        call(&client, "get_game_center_matchmaking_metrics", args)
    };
    for metric in ["queue_requests", "experiment_queue_requests"] {
        for filter in ["matched", "true", "MATCHED,CANCELED", "OTHER"] {
            let error = metrics(metric, "queue_id", filter).await.unwrap_err();
            assert!(error.to_string().contains("must be"), "{filter}: {error}");
        }
    }
    read.assert_calls_async(0).await;
    for filter in ["MATCHED", "CANCELED", "EXPIRED"] {
        metrics("queue_requests", "queue_id", filter).await.unwrap();
    }
    for filter in ["true", "false"] {
        metrics("rule_boolean_results", "rule_id", filter)
            .await
            .unwrap();
    }
    read.assert_calls_async(5).await;
}

#[tokio::test]
async fn key_is_never_created_with_an_empty_public_key() {
    let server = MockServer::start_async().await;
    let post = any(&server, POST).await;
    for args in [
        json!({"app_id":"a"}),
        json!({"app_id":"a","public_key":null}),
        json!({"app_id":"a","public_key":""}),
        json!({"app_id":"a","public_key":" \n"}),
    ] {
        call(
            &client(&server),
            "create_alternative_distribution_key",
            args,
        )
        .await
        .unwrap_err();
    }
    post.assert_calls_async(0).await;
}
