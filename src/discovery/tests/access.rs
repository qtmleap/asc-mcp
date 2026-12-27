//! Calls that must be refused before any request, and cursors.
use super::*;
use httpmock::MockServer;

/// Fills required arguments so that only the tested argument decides.
fn required(tool: &Value) -> Value {
    let mut args = json!({});
    for key in tool["inputSchema"]["required"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let key = key.as_str().unwrap();
        let property = &tool["inputSchema"]["properties"][key];
        args[key] = match (&property["enum"][0], property["type"].as_str()) {
            (first, _) if !first.is_null() => first.clone(),
            (_, Some("integer" | "number")) => json!(1),
            (_, Some("boolean")) => json!(true),
            (_, Some("array")) => json!(["1"]),
            _ => json!("1"),
        };
    }
    args
}

#[tokio::test]
async fn read_only_mode_refuses_every_write_before_http() {
    let mock = MockServer::start_async().await;
    let any = mock.mock(|when, then| {
        when.any_request();
        then.json_body(json!({"data":[]}));
    });
    let cfg = config(&[("ASC_READ_ONLY", "true")]).unwrap();
    let server = api_server(&mock.base_url());
    let context = context(cfg);
    let listed = server.tools_in(&context);
    assert!(listed.iter().all(is_read_only_tool));
    let mut writes = 0;
    for tool in server.tools_all_in(&context) {
        if is_read_only_tool(&tool) {
            continue;
        }
        let error = server
            .call_in(name(&tool), &required(&tool), &context)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("read-only"), "{}: {error}", name(&tool));
        writes += 1;
    }
    assert!(writes > 180, "{writes}");
    any.assert_calls(0);
}

#[tokio::test]
async fn a_disabled_tool_names_the_toolset_that_enables_it() {
    let mock = MockServer::start_async().await;
    let cfg = config(&[("ASC_TOOLSETS", "core")]).unwrap();
    let error = run(&cfg, &mock, "list_beta_groups", json!({}))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("testflight") && error.contains("ASC_TOOLSETS"),
        "{error}"
    );
    // The local precheck gives the same answer without arguments or a client.
    let all = full(&cfg);
    let local = |tool: &str| authorize_local(&cfg, &all, tool).map_err(|e| e.to_string());
    assert_eq!(local("list_beta_groups").unwrap_err(), error);
    assert_eq!(local("missing_tool").unwrap_err(), "unknown tool");
    local("get_app").unwrap();
}

#[tokio::test]
async fn no_tool_accepts_a_cursor_for_another_endpoint() {
    let mock = MockServer::start_async().await;
    let any = mock.mock(|when, then| {
        when.any_request();
        then.json_body(json!({"data":[]}));
    });
    let server = api_server(&mock.base_url());
    let context = context(Config::default());
    let mut checked = 0;
    for tool in server.tools_all_in(&context) {
        if !tool["inputSchema"]["properties"]["cursor"].is_object() {
            continue;
        }
        let foreign = if name(&tool) == "list_users" {
            "apps"
        } else {
            "users"
        };
        let mut args = required(&tool);
        args["cursor"] = json!(mock.url(format!("/v1/{foreign}?cursor=x")));
        let result = server.call_in(name(&tool), &args, &context).await;
        assert!(result.is_err(), "{} followed a foreign cursor", name(&tool));
        checked += 1;
    }
    assert!(checked > 90, "{checked}");
    any.assert_calls(0);
}

#[tokio::test]
async fn cursors_must_match_the_path_including_its_ids() {
    let mock = MockServer::start_async().await;
    let cfg = Config::default();
    let page = |path: &str| mock.url(path);
    for (tool, args) in [
        (
            "list_apps",
            json!({"cursor":page("/v1/apps?cursor=n&limit=5")}),
        ),
        ("list_apps", json!({"cursor":""})),
        ("list_apps", json!({"cursor":null})),
        (
            "list_customer_reviews",
            json!({"app_id":"1","cursor":page("/v1/apps/1/customerReviews?cursor=n")}),
        ),
        // Price point IDs contain characters that Apple percent-encodes.
        (
            "list_app_price_point_equalizations",
            json!({"price_point_id":"eyJ=","cursor":page("/v3/appPricePoints/eyJ%3D/equalizations?cursor=n")}),
        ),
        (
            "list_app_store_review_attachments",
            json!({"review_detail_id":"d","cursor":page("/v1/appStoreReviewDetails/d/appStoreReviewAttachments?cursor=n")}),
        ),
    ] {
        run(&cfg, &mock, tool, args.clone())
            .await
            .unwrap_or_else(|e| panic!("{tool} {args}: {e}"));
    }
    for (tool, args) in [
        (
            "list_customer_reviews",
            json!({"app_id":"1","cursor":page("/v1/apps/2/customerReviews?cursor=n")}),
        ),
        (
            "list_customer_reviews",
            json!({"app_id":"1","cursor":page("/v1/apps/1/../../users")}),
        ),
        (
            "list_customer_reviews",
            json!({"cursor":page("/v1/apps/1/customerReviews")}),
        ),
        ("list_apps", json!({"cursor":page("/v2/apps")})),
        ("list_apps", json!({"cursor":page("/v1/apps/1")})),
        ("list_apps", json!({"cursor":"/v1/apps"})),
        ("list_apps", json!({"cursor":"opaque"})),
        ("list_apps", json!({"cursor":"file:///v1/apps"})),
    ] {
        assert!(
            run(&cfg, &mock, tool, args.clone()).await.is_err(),
            "{tool} {args}"
        );
    }
}
