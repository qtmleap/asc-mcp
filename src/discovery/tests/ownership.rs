//! The app allowlist: which calls pass, and how the owning app is found.
use super::*;
use httpmock::{Method::GET, MockServer};

#[tokio::test]
async fn the_app_allowlist_decides_listed_ids_without_requests() {
    let mock = MockServer::start_async().await;
    let any = mock.mock(|when, then| {
        when.any_request();
        then.json_body(json!({"data":[]}));
    });
    let cfg = config(&[("ASC_APP_ALLOWLIST", "1,2")]).unwrap();
    for (tool, args) in [
        ("get_app", json!({"app_id":"1"})),
        ("list_apps", json!({"filter":{"id":["1","2"]}})),
        ("list_builds", json!({"app_id":"2"})),
        (
            "list_builds",
            json!({"app_id":"1","cursor":mock.url("/v1/builds?filter%5Bapp%5D=1&cursor=n")}),
        ),
        ("create_beta_group", json!({"app_id":"1","name":"QA"})),
        (
            "create_app_availability",
            json!({"app_id":"1","available_in_new_territories":true,"territory_ids":["USA"]}),
        ),
        ("list_territories", json!({})),
        ("list_app_categories", json!({})),
        (
            "get_app_usage_report",
            json!({"app_id":"1","report_date":"2026-12-01"}),
        ),
        ("upload_build", json!({"app_id":"1"})),
        ("search_tools", json!({"query":"x"})),
    ] {
        run(&cfg, &mock, tool, args.clone())
            .await
            .unwrap_or_else(|e| panic!("{tool} {args}: {e}"));
    }
    for (tool, args) in [
        ("get_app", json!({"app_id":"3"})),
        ("get_app", json!({"app_id":""})),
        ("list_apps", json!({})),
        ("list_apps", json!({"filter":{"id":["1","3"]}})),
        ("list_apps", json!({"filter":{"bundleId":["com.example"]}})),
        ("list_builds", json!({})),
        ("list_builds", json!({"filter":{"app":["3"]}})),
        (
            "list_builds",
            json!({"app_id":"1","cursor":mock.url("/v1/builds?filter%5Bapp%5D=3")}),
        ),
        (
            "list_builds",
            json!({"app_id":"1","cursor":mock.url("/v1/builds?cursor=n")}),
        ),
        ("create_beta_group", json!({"app_id":"3","name":"QA"})),
        // Account-wide data, and types that Apple does not link to an app.
        ("list_users", json!({})),
        ("list_certificates", json!({})),
        (
            "get_sales_report",
            json!({"vendor_number":"1","report_type":"SALES","report_sub_type":"SUMMARY","frequency":"DAILY","report_date":"2026-12-01"}),
        ),
        ("get_in_app_purchase", json!({"iap_id":"9"})),
        ("get_customer_review", json!({"review_id":"9"})),
        ("upload_build", json!({"app_id":"1","build_upload_id":"9"})),
        ("upload_build", json!({"build_upload_id":"9"})),
        (
            "create_bundle_id",
            json!({"identifier":"com.example","name":"x","platform":"IOS"}),
        ),
        ("submit_notarization", json!({"file_path":"/tmp/x.zip"})),
    ] {
        assert!(
            run(&cfg, &mock, tool, args.clone()).await.is_err(),
            "{tool} {args}"
        );
    }
    any.assert_calls(0);
}

#[tokio::test]
async fn metadata_plans_are_limited_when_they_are_made() {
    let mock = MockServer::start_async().await;
    parent(
        &mock,
        "/v1/appStoreVersions/mine",
        "app",
        "mine",
        ("apps", "1"),
    );
    parent(
        &mock,
        "/v1/appStoreVersions/other",
        "app",
        "other",
        ("apps", "3"),
    );
    parent(&mock, "/v1/appInfos/other", "app", "other", ("apps", "3"));
    let cfg = config(&[("ASC_APP_ALLOWLIST", "1")]).unwrap();
    let plan = "plan_metadata_update";
    run(&cfg, &mock, plan, json!({"version_id":"mine","changes":[]}))
        .await
        .unwrap();
    for args in [
        json!({"version_id":"other","changes":[]}),
        json!({"version_id":"mine","app_info_id":"other","changes":[]}),
        json!({"version_id":"mine","copy_from_version_id":"other"}),
        json!({"changes":[]}),
    ] {
        assert!(
            run(&cfg, &mock, plan, args.clone()).await.is_err(),
            "{args}"
        );
    }
    // A plan ID that was not issued here fails without contacting Apple.
    let apple = MockServer::start_async().await;
    let any = apple.mock(|when, then| {
        when.any_request();
        then.status(200);
    });
    let error = api_server(&apple.base_url())
        .call_in(
            "apply_metadata_plan",
            &json!({"plan_id":"0".repeat(64)}),
            &context(cfg),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("plan_id"), "{error}");
    any.assert_calls(0);
}

fn parent(mock: &MockServer, path: &str, include: &str, id: &str, up: (&str, &str)) {
    let kind = path.rsplit('/').nth(1).unwrap().to_owned();
    let first = include.split(',').next().unwrap().to_owned();
    let mut relationships = json!({});
    relationships[first] = json!({"data":{"type":up.0,"id":up.1}});
    mock.mock(|when, then| {
        when.method(GET).path(path).query_param("include", include);
        then.json_body(json!({"data":{"type":kind,"id":id,"relationships":relationships}}));
    });
}

#[tokio::test]
async fn ownership_is_followed_to_the_app_and_every_resource_counts() {
    let mock = MockServer::start_async().await;
    let sets = "appStoreVersionLocalization,appCustomProductPageLocalization";
    parent(
        &mock,
        "/v1/appScreenshots/shot",
        "appScreenshotSet",
        "shot",
        ("appScreenshotSets", "set"),
    );
    parent(
        &mock,
        "/v1/appScreenshotSets/set",
        sets,
        "set",
        ("appStoreVersionLocalizations", "loc"),
    );
    parent(
        &mock,
        "/v1/appStoreVersionLocalizations/loc",
        "appStoreVersion",
        "loc",
        ("appStoreVersions", "mine"),
    );
    parent(
        &mock,
        "/v1/appStoreVersions/mine",
        "app",
        "mine",
        ("apps", "1"),
    );
    parent(
        &mock,
        "/v1/appStoreVersions/other",
        "app",
        "other",
        ("apps", "3"),
    );
    parent(&mock, "/v1/builds/mine", "app", "mine", ("apps", "1"));
    parent(&mock, "/v1/builds/other", "app", "other", ("apps", "3"));
    parent(&mock, "/v1/betaGroups/mine", "app", "mine", ("apps", "1"));
    // Answers about another resource, and answers without a parent, prove nothing.
    parent(&mock, "/v1/builds/swapped", "app", "mine", ("apps", "1"));
    mock.mock(|when, then| {
        when.method(GET).path("/v1/builds/orphan");
        then.json_body(json!({"data":{"type":"builds","id":"orphan","relationships":{"app":{}}}}));
    });
    let cfg = config(&[("ASC_APP_ALLOWLIST", "1")]).unwrap();
    for (tool, args) in [
        ("get_screenshot", json!({"screenshot_id":"shot"})),
        ("get_app_store_version", json!({"version_id":"mine"})),
        (
            "submit_app_for_review",
            json!({"app_id":"1","version_id":"mine","platform":"IOS"}),
        ),
        (
            "add_builds_to_beta_group",
            json!({"beta_group_id":"mine","build_ids":["mine"]}),
        ),
        (
            "add_tester_to_group",
            json!({"beta_group_id":"mine","beta_tester_id":"t"}),
        ),
        (
            "set_app_store_version_build",
            json!({"version_id":"mine","build_id":"mine"}),
        ),
    ] {
        run(&cfg, &mock, tool, args.clone())
            .await
            .unwrap_or_else(|e| panic!("{tool} {args}: {e}"));
    }
    for (tool, args) in [
        ("get_build", json!({"build_id":"other"})),
        ("update_build", json!({"build_id":"other","expired":true})),
        ("list_nominations", json!({"app_ids":["1"]})),
        ("get_build", json!({"build_id":"missing"})),
        ("get_build", json!({"build_id":"swapped"})),
        ("get_build", json!({"build_id":"orphan"})),
        (
            "submit_app_for_review",
            json!({"app_id":"1","version_id":"other","platform":"IOS"}),
        ),
        (
            "add_builds_to_beta_group",
            json!({"beta_group_id":"mine","build_ids":["mine","other"]}),
        ),
        (
            "set_app_store_version_build",
            json!({"version_id":"mine","build_id":"other"}),
        ),
        ("remove_beta_tester", json!({"beta_tester_id":"t"})),
    ] {
        assert!(
            run(&cfg, &mock, tool, args.clone()).await.is_err(),
            "{tool} {args}"
        );
    }
    // Without a client the owner is unknown.
    let all = full(&cfg);
    let args = json!({"build_id":"mine"});
    assert!(
        authorize(&cfg, None, &all, "get_build", &args)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn session_and_match_tools_fail_closed_under_an_allowlist() {
    let cfg = config(&[("ASC_APP_ALLOWLIST", "1")]).unwrap();
    let mut all = server("http://127.0.0.1:9").tools_all_in(&context(cfg.clone()));
    all.retain(|tool| !name(tool).contains("fastlane"));
    all.extend(
        ["get_fastlane_match_status", "sync_fastlane_match"].map(|name| json!({"name":name})),
    );
    let check = async |tool: &str, args: Value| authorize(&cfg, None, &all, tool, &args).await;
    check("get_app_review_status", json!({"app_id":"1"}))
        .await
        .unwrap();
    check("get_review_connection_status", json!({}))
        .await
        .unwrap();
    check("get_fastlane_match_status", json!({})).await.unwrap();
    for (tool, args) in [
        ("get_app_review_status", json!({"app_id":"3"})),
        ("list_review_apps", json!({})),
        ("get_all_app_review_statuses", json!({})),
        ("get_reviewer_messages", json!({"thread_id":"t"})),
        ("check_reviewer_updates", json!({})),
        ("sync_fastlane_match", json!({})),
        ("sync_fastlane_match", json!({"app_id":"1"})),
        (
            "sync_fastlane_match",
            json!({"app_identifiers":["com.example"]}),
        ),
    ] {
        assert!(check(tool, args.clone()).await.is_err(), "{tool} {args}");
    }
}
