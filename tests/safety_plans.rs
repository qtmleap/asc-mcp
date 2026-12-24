//! What each preview reports, and the targets it refuses.
mod safety_common;
use httpmock::Method::GET;
use safety_common::{cases, host};
use serde_json::{Value, json};

fn warned(preview: &Value, text: &str) -> bool {
    preview["warnings"].to_string().contains(text)
}

#[tokio::test]
async fn previews_resolve_targets_and_current_state() {
    let host = host().await;
    let mut previews = Vec::new();
    for (tool, args) in cases() {
        previews.push(host.call(tool, &args).await.unwrap());
    }
    let [
        submit,
        draft,
        notify,
        tester,
        reply,
        user,
        availability,
        price,
    ] = &previews[..]
    else {
        panic!("eight guarded tools")
    };
    assert_eq!(submit["target"]["version"]["versionString"], "2.0");
    assert_eq!(submit["current_state"]["build"]["version"], "42");
    assert_eq!(submit["requests"].as_array().unwrap().len(), 3);
    assert!(warned(submit, "goes live automatically"));
    let item = &draft["current_state"]["items"][0]["resource"];
    assert_eq!(item["type"], "appStoreVersions");
    assert_eq!(item["versionString"], "2.0");
    let state = &notify["current_state"];
    assert_eq!(state["individual_tester_count"], 2);
    // One tester is both individual and in a group.
    assert_eq!(state["unique_tester_count"], 4);
    assert_eq!(state["beta_group_count"], 2);
    assert_eq!(state["beta_groups"][0]["name"], "Team");
    assert_eq!(state["beta_groups"][1]["name"], "Public");
    assert_eq!(state["beta_groups"][1]["tester_count"], 2);
    assert_eq!(
        tester["target"]["beta_groups"][0]["app"]["name"],
        "Synthetic"
    );
    // Apple's email filter returned someone else; that is not a match.
    assert_eq!(tester["current_state"]["existing_testers"], json!([]));
    assert_eq!(
        reply["current_state"]["response"]["responseBody"],
        "Earlier reply"
    );
    assert!(warned(reply, "this write replaces"));
    assert!(warned(user, "see all apps"));
    let change = &availability["proposed_change"];
    assert_eq!(change["territories_added"], json!(["FRA"]));
    assert_eq!(change["territories_no_longer_listed"], json!(["JPN"]));
    let current = &price["current_state"]["price_schedule"];
    assert_eq!(current["manual_prices"][0]["customer_price"], "0.0");
    let point = &price["target"]["resolved_price_points"][0];
    assert_eq!(point["customer_price"], "4.99");
    assert_eq!(point["currency"], "USD");
}

#[tokio::test]
async fn unsuitable_targets_get_no_token() {
    let many = vec![json!({"price_point_id":"pp1"}); 501];
    let host = host().await;
    let writes = host.writes().await;
    host.get("/v3/appPricePoints/foreign", json!({"data":{"type":"appPricePoints","id":"foreign","relationships":{"app":{"data":{"type":"apps","id":"app2"}}}}})).await;
    host.get("/v1/apps/app2", json!({"data":{"type":"apps","id":"app2"}}))
        .await;
    let user = |ids: Value| json!({"email":"a@example.com","first_name":"A","last_name":"B","roles":["DEVELOPER"],"visible_app_ids":ids});
    for (tool, args, expected) in [
        (
            "submit_app_for_review",
            json!({"app_id":"app2","version_id":"v1"}),
            "does not belong",
        ),
        (
            "submit_app_for_review",
            json!({"app_id":"app1","version_id":"v1","platform":"MAC_OS"}),
            "set platform",
        ),
        (
            "create_app_availability",
            json!({"app_id":"app1"}),
            "territory_ids",
        ),
        (
            "set_app_price_schedule",
            json!({"app_id":"app1","base_territory_id":"USA","prices":[{"price_point_id":"foreign"}]}),
            "does not belong",
        ),
        (
            "set_app_price_schedule",
            json!({"app_id":"app1","base_territory_id":"USA","prices":many}),
            "at most 500",
        ),
        (
            "create_user_invitation",
            user(json!(["missing"])),
            "was not found",
        ),
        (
            "create_beta_build_notification",
            json!({"build_id":"../b1"}),
            "single path segment",
        ),
        (
            "create_customer_review_response",
            json!({"review_id":"unknown","response_body":"x"}),
            "404",
        ),
    ] {
        let error = format!("{:#}", host.call(tool, &args).await.unwrap_err());
        assert!(error.contains(expected), "{tool}: {error}");
    }
    writes.assert_calls_async(0).await;
}

#[tokio::test]
async fn first_availability_and_price_schedule_can_be_previewed() {
    // app2 exists, but has neither resource yet.
    let host = host().await;
    host.get("/v1/apps/app2", json!({"data":{"type":"apps","id":"app2"}}))
        .await;
    let preview = host
        .call(
            "create_app_availability",
            &json!({"app_id":"app2","territory_ids":["USA"]}),
        )
        .await
        .unwrap();
    assert!(preview["current_state"]["availability"].is_null());
    assert_eq!(
        preview["proposed_change"]["territories_added"],
        json!(["USA"])
    );
    // An unknown app is an error, not an app without availability.
    let args = json!({"app_id":"app3","territory_ids":["USA"]});
    assert!(host.call("create_app_availability", &args).await.is_err());
}

#[tokio::test]
async fn long_current_state_is_read_page_by_page_up_to_a_limit() {
    let host = host().await;
    let path = "/v2/appAvailabilities/av2/territoryAvailabilities";
    host.get("/v1/apps/big", json!({"data":{"type":"apps","id":"big"}}))
        .await;
    host.get(
        "/v1/apps/big/appAvailabilityV2",
        json!({"data":{"type":"appAvailabilities","id":"av2"}}),
    )
    .await;
    let row = |id: &str| json!([{"type":"territoryAvailabilities","id":id,"attributes":{"available":true},"relationships":{"territory":{"data":{"type":"territories","id":id}}}}]);
    let next = format!("{}{path}?cursor=2", host.mock.base_url());
    let first = host
        .mock
        .mock_async(|when, then| {
            when.method(GET)
                .path(path)
                .query_param("limit", "200")
                .query_param("include", "territory");
            then.json_body(json!({"data":row("JPN"),"links":{"next":next}}));
        })
        .await;
    let last = host
        .mock
        .mock_async(|when, then| {
            when.method(GET).path(path).query_param("cursor", "2");
            then.json_body(json!({"data":row("FRA")}));
        })
        .await;
    let (tool, args) = (
        "create_app_availability",
        json!({"app_id":"big","territory_ids":["USA"]}),
    );
    let preview = host.call(tool, &args).await.unwrap();
    let missing = &preview["proposed_change"]["territories_no_longer_listed"];
    assert_eq!(*missing, json!(["FRA", "JPN"]));
    first.assert_calls_async(1).await;
    last.assert_calls_async(1).await;
    last.delete_async().await;
    // Endless paging stops with an error instead of a partial comparison.
    let endless = host
        .mock
        .mock_async(|when, then| {
            when.method(GET).path(path).query_param("cursor", "2");
            then.json_body(json!({"data":[],"links":{"next":next}}));
        })
        .await;
    let error = host.call(tool, &args).await.unwrap_err().to_string();
    assert!(error.contains("more than 10 pages"), "{error}");
    endless.assert_calls_async(10).await;
}

/// Another module may add an argument to a guarded tool. The preview must know
/// it, or the published schema would offer something that is always refused.
#[tokio::test]
async fn every_published_argument_can_be_previewed() {
    let host = host().await;
    for tool in host.server.tools() {
        let name = tool["name"].as_str().unwrap();
        if !asc_mcp::safety::GUARDED.contains(&name) {
            continue;
        }
        let known = &asc_mcp::catalog::find(name).unwrap()["inputSchema"]["properties"];
        let added: Vec<_> = tool["inputSchema"]["properties"]
            .as_object()
            .unwrap()
            .keys()
            .filter(|key| known.get(key.as_str()).is_none())
            .collect();
        let expected = match name {
            "create_user_invitation" => vec!["confirmation_token", "dry_run", "visible_app_ids"],
            _ => vec!["confirmation_token", "dry_run"],
        };
        // Output-only arguments are removed before the preview.
        let (_, rest) = asc_mcp::output::prepare(
            name,
            &json!(
                added
                    .iter()
                    .map(|key| ((*key).clone(), json!(true)))
                    .collect::<serde_json::Map<_, _>>()
            ),
        )
        .unwrap();
        let mut rest: Vec<_> = rest
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        rest.sort_unstable();
        assert_eq!(rest, expected, "{name}");
    }
}
