//! TestFlight management tools against a loopback mock. No Apple requests.
use asc_mcp::{api_tools, client::ApiClient, expansion::beta};
use httpmock::{
    Method::{DELETE, GET, PATCH, POST},
    MockServer,
};
use serde_json::{Value, json};

async fn server() -> (MockServer, ApiClient) {
    let host = MockServer::start_async().await;
    let client = ApiClient::with_endpoint(&host.base_url()).unwrap();
    (host, client)
}

async fn run(client: &ApiClient, name: &str, args: Value) -> Value {
    beta::handle(client, name, &args)
        .await
        .unwrap()
        .unwrap_or_else(|| panic!("{name} not handled"))
}

fn refs(kind: &str, ids: &[&str]) -> Value {
    json!({"data": ids.iter().map(|id| json!({"type":kind,"id":id})).collect::<Vec<_>>()})
}

#[tokio::test]
async fn create_group_matches_legacy_request_and_sends_new_fields() {
    let (host, client) = server().await;
    let args = json!({"app_id":"a1","name":"QA","public_link_enabled":true});
    let legacy = api_tools::build_request("create_beta_group", &args).unwrap();
    let body = legacy.body.unwrap();
    let same = host
        .mock_async(|when, then| {
            when.method(POST).path("/v1/betaGroups").json_body(body);
            then.status(201).json_body(json!({"data":{"id":"g1"}}));
        })
        .await;
    run(&client, "create_beta_group", args).await;
    same.assert_calls_async(1).await;

    let internal = host
        .mock_async(|when, then| {
            when.method(POST).path("/v1/betaGroups").json_body(
                json!({"data":{"type":"betaGroups","attributes":{"name":"Team",
                    "feedbackEnabled":false,"isInternalGroup":true,"hasAccessToAllBuilds":false},
                    "relationships":{"app":{"data":{"type":"apps","id":"a1"}}}}}),
            );
            then.status(201).json_body(json!({"data":{"id":"g2"}}));
        })
        .await;
    run(
        &client,
        "create_beta_group",
        json!({"app_id":"a1","name":"Team","is_internal_group":true,
            "has_access_to_all_builds":false,"feedback_enabled":false}),
    )
    .await;
    internal.assert_calls_async(1).await;
}

#[tokio::test]
async fn group_removal_keeps_tester_and_other_memberships() {
    let (host, client) = server().await;
    let testers = host
        .mock_async(|when, then| {
            when.method(DELETE)
                .path("/v1/betaGroups/g1/relationships/betaTesters")
                .json_body(refs("betaTesters", &["t1", "t2"]));
            then.status(204);
        })
        .await;
    let builds = host
        .mock_async(|when, then| {
            when.method(DELETE)
                .path("/v1/betaGroups/g1/relationships/builds")
                .json_body(refs("builds", &["b1"]));
            then.status(204);
        })
        .await;
    let destroy = host
        .mock_async(|when, then| {
            when.method(DELETE).path_includes("/v1/betaTesters");
            then.status(204);
        })
        .await;
    let out = run(
        &client,
        "remove_testers_from_group",
        json!({"beta_group_id":"g1","tester_ids":["t1","t2"]}),
    )
    .await;
    assert_eq!(out["removed_tester_ids"], json!(["t1", "t2"]));
    run(
        &client,
        "remove_builds_from_beta_group",
        json!({"beta_group_id":"g1","build_ids":["b1"]}),
    )
    .await;
    testers.assert_calls_async(1).await;
    builds.assert_calls_async(1).await;
    destroy.assert_calls_async(0).await;
}

#[tokio::test]
async fn upload_to_notification_flow() {
    let (host, client) = server().await;
    let processed = host
        .mock_async(|when, then| {
            when.method(GET).path("/v1/builds/b1");
            then.status(200)
                .json_body(json!({"data":{"id":"b1","attributes":{"processingState":"VALID"}}}));
        })
        .await;
    let compliance = host
        .mock_async(|when, then| {
            when.method(PATCH)
                .path("/v1/builds/b1")
                .json_body(json!({"data":{"type":"builds","id":"b1",
                        "attributes":{"usesNonExemptEncryption":false}}}));
            then.status(200).json_body(json!({"data":{"id":"b1"}}));
        })
        .await;
    let mut writes = Vec::new();
    for path in [
        "/v1/betaGroups/g1/relationships/builds",
        "/v1/betaAppReviewSubmissions",
        "/v1/buildBetaNotifications",
    ] {
        writes.push(
            host.mock_async(|when, then| {
                when.method(POST).path(path);
                then.status(201)
                    .json_body(json!({"data":{"type":"buildBetaNotifications","id":"x"}}));
            })
            .await,
        );
    }
    api_tools::call(&client, "get_build", &json!({"build_id":"b1"}))
        .await
        .unwrap();
    run(
        &client,
        "update_build",
        json!({"build_id":"b1","uses_non_exempt_encryption":false}),
    )
    .await;
    for (name, args) in [
        (
            "add_builds_to_beta_group",
            json!({"beta_group_id":"g1","build_ids":["b1"]}),
        ),
        (
            "create_beta_app_review_submission",
            json!({"build_id":"b1"}),
        ),
        ("create_beta_build_notification", json!({"build_id":"b1"})),
    ] {
        api_tools::call(&client, name, &args).await.unwrap();
    }
    processed.assert_calls_async(1).await;
    compliance.assert_calls_async(1).await;
    for mock in writes {
        mock.assert_calls_async(1).await;
    }
}

#[tokio::test]
async fn review_detail_password_is_sent_but_never_returned() {
    let (host, client) = server().await;
    let detail = json!({"data":{"id":"d1","attributes":{
        "demoAccountName":"demo","demoAccountPassword":"SENTINEL-PW"}}});
    host.mock_async(|when, then| {
        when.method(GET).path("/v1/apps/a1/betaAppReviewDetail");
        then.status(200).json_body(detail.clone());
    })
    .await;
    let patch = host
        .mock_async(|when, then| {
            when.method(PATCH)
                .path("/v1/betaAppReviewDetails/d1")
                .json_body(json!({"data":{"type":"betaAppReviewDetails","id":"d1",
                    "attributes":{"demoAccountPassword":"SENTINEL-PW","demoAccountRequired":false}}}));
            then.status(200).json_body(detail.clone());
        })
        .await;
    let read = run(
        &client,
        "get_beta_app_review_detail",
        json!({"app_id":"a1"}),
    )
    .await;
    let written = run(
        &client,
        "update_beta_app_review_detail",
        json!({"detail_id":"d1","demo_account_password":"SENTINEL-PW","demo_account_required":false}),
    )
    .await;
    patch.assert_calls_async(1).await;
    for value in [read, written] {
        assert!(!value.to_string().contains("SENTINEL-PW"));
        assert_eq!(value["data"]["attributes"]["demoAccountName"], "demo");
    }
}

#[tokio::test]
async fn testers_invitations_metrics_and_recruitment() {
    let (host, client) = server().await;
    let add = host
        .mock_async(|when, then| {
            when.method(POST)
                .path("/v1/builds/b1/relationships/individualTesters")
                .json_body(refs("betaTesters", &["t1"]));
            then.status(204);
        })
        .await;
    let remove = host
        .mock_async(|when, then| {
            when.method(DELETE)
                .path("/v1/builds/b1/relationships/individualTesters")
                .json_body(refs("betaTesters", &["t1"]));
            then.status(204);
        })
        .await;
    let invite = host
        .mock_async(|when, then| {
            when.method(POST)
                .path("/v1/betaTesterInvitations")
                .json_body(
                    json!({"data":{"type":"betaTesterInvitations","relationships":{
                        "app":{"data":{"type":"apps","id":"a1"}},
                        "betaTester":{"data":{"type":"betaTesters","id":"t1"}}}}}),
                );
            then.status(201).json_body(json!({"data":{"id":"i1"}}));
        })
        .await;
    let group_usage = host
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/betaGroups/g1/metrics/betaTesterUsages")
                .query_param("period", "P30D")
                .query_param("groupBy", "betaTesters");
            then.status(200).json_body(json!({"data":[]}));
        })
        .await;
    let tester_usage = host
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/betaTesters/t1/metrics/betaTesterUsages")
                .query_param("filter[apps]", "a1");
            then.status(200).json_body(json!({"data":[]}));
        })
        .await;
    let reads = host
        .mock_async(|when, then| {
            when.method(GET);
            then.status(200).json_body(json!({"data":[]}));
        })
        .await;
    for action in ["add", "remove"] {
        run(
            &client,
            "set_build_individual_testers",
            json!({"build_id":"b1","action":action,"tester_ids":["t1"]}),
        )
        .await;
    }
    run(
        &client,
        "resend_beta_invitation",
        json!({"app_id":"a1","tester_id":"t1"}),
    )
    .await;
    run(
        &client,
        "get_beta_tester_usage_metrics",
        json!({"beta_group_id":"g1","period":"P30D","group_by_tester":true}),
    )
    .await;
    run(
        &client,
        "get_individual_beta_tester_usage",
        json!({"tester_id":"t1","app_id":"a1"}),
    )
    .await;
    for (name, args) in [
        (
            "get_beta_public_link_metrics",
            json!({"beta_group_id":"g1"}),
        ),
        (
            "get_beta_recruitment_criteria",
            json!({"beta_group_id":"g1"}),
        ),
        (
            "check_beta_recruitment_compatible_build",
            json!({"beta_group_id":"g1"}),
        ),
        ("list_beta_recruitment_criterion_options", json!({})),
        ("list_build_individual_testers", json!({"build_id":"b1"})),
    ] {
        run(&client, name, args).await;
    }
    for mock in [add, remove, invite, group_usage, tester_usage] {
        mock.assert_calls_async(1).await;
    }
    reads.assert_calls_async(5).await;
}

#[tokio::test]
async fn invalid_calls_reach_no_endpoint() {
    let (host, client) = server().await;
    let any = host
        .mock_async(|when, then| {
            when.any_request();
            then.status(204);
        })
        .await;
    for (name, args) in [
        ("update_build", r#"{"build_id":"b1"}"#),
        ("update_build", r#"{"build_id":"..","expired":true}"#),
        ("update_build", r#"{"build_id":"b1","expired":null}"#),
        ("update_beta_group", r#"{"beta_group_id":"g1"}"#),
        ("update_beta_group", r#"{"beta_group_id":"g1","nmae":"x"}"#),
        (
            "remove_testers_from_group",
            r#"{"beta_group_id":"g1","tester_ids":[]}"#,
        ),
        (
            "remove_testers_from_group",
            r#"{"beta_group_id":"g1","tester_ids":["a/b"]}"#,
        ),
        (
            "set_build_individual_testers",
            r#"{"build_id":"b1","action":"replace","tester_ids":["t1"]}"#,
        ),
        (
            "update_beta_app_review_detail",
            r#"{"detail_id":"d1","demo_account_password":"[redacted]"}"#,
        ),
        ("get_beta_tester_usage_metrics", r#"{}"#),
        (
            "get_beta_tester_usage_metrics",
            r#"{"app_id":"a1","beta_group_id":"g1"}"#,
        ),
        (
            "get_beta_public_link_metrics",
            r#"{"beta_group_id":"g1","cursor":"https://x.invalid/v1/users"}"#,
        ),
        (
            "create_beta_group",
            r#"{"app_id":"a1","name":"x","is_internal_group":"yes"}"#,
        ),
        (
            "create_beta_group",
            r#"{"app_id":"a1","name":"x","is_internal_group":true,"public_link_enabled":true}"#,
        ),
        ("create_beta_group", r#"{"app_id":1,"name":"x"}"#),
        ("create_beta_group", r#"{"app_id":"a1","name":null}"#),
        (
            "create_beta_group",
            r#"{"app_id":"a1","name":"x","feedback_enabled":"no"}"#,
        ),
    ] {
        let args: Value = serde_json::from_str(args).unwrap();
        assert!(
            beta::handle(&client, name, &args).await.is_err(),
            "{name} {args}"
        );
    }
    let other = beta::handle(&client, "remove_beta_tester", &json!({})).await;
    assert!(other.unwrap().is_none());
    any.assert_calls_async(0).await;
}
