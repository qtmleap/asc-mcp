//! `search_tools` results, including a fixed set of everyday tasks.
use super::*;

fn search(cfg: &Config, args: Value) -> Value {
    let all = server("http://127.0.0.1:9").tools_all_in(&context(cfg.clone()));
    handle(cfg, &all, "search_tools", &args).unwrap().unwrap()
}
fn found(value: &Value) -> Vec<&str> {
    value["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(name)
        .collect()
}

/// Ranking check only: it does not measure what a model does with the result.
#[test]
fn everyday_tasks_find_the_expected_tool_in_the_first_five() {
    let cfg = config(&[("ASC_TOOLSETS", "all")]).unwrap();
    let mut missed = Vec::new();
    for (task, expected) in [
        ("list my apps", "list_apps"),
        ("why was my app rejected", "get_app_rejection_details"),
        ("reply to App Review", "reply_app_review_message"),
        (
            "respond to a customer review",
            "create_customer_review_response",
        ),
        ("submit the app for review", "submit_app_for_review"),
        ("invite a beta tester", "invite_beta_tester"),
        (
            "add a build to a TestFlight group",
            "add_builds_to_beta_group",
        ),
        ("upload a screenshot", "upload_app_screenshot"),
        ("get the sales report", "get_sales_report"),
        ("change the app price", "set_app_price_schedule"),
        (
            "release the approved version to the App Store",
            "release_app_store_version",
        ),
        (
            "cancel the pending release of an approved version",
            "cancel_app_store_version_release",
        ),
        ("start a phased release", "create_phased_release"),
        (
            "update the version description and keywords",
            "update_version_localization",
        ),
        ("list subscriptions in a group", "list_subscriptions"),
        ("create a provisioning profile", "create_profile"),
        ("register a test device", "register_device"),
        ("invite a teammate", "create_user_invitation"),
        (
            "read crash feedback from testers",
            "list_beta_feedback_crashes",
        ),
        ("set the age rating", "update_age_rating_declaration"),
        ("start an Xcode Cloud build", "start_ci_build_run"),
    ] {
        let result = search(&cfg, json!({"query": task, "limit": 5}));
        let names = found(&result);
        if !names.contains(&expected) {
            missed.push(format!("{task}: wanted {expected}, got {names:?}"));
        }
    }
    assert!(missed.is_empty(), "{}", missed.join("\n"));
}

#[test]
fn results_carry_purpose_credential_and_how_to_enable() {
    let cfg = config(&[("ASC_TOOLSETS", "core")]).unwrap();
    let result = search(&cfg, json!({"query":"list_customer_reviews"}));
    let first = &result["tools"][0];
    assert_eq!(first["name"], "list_customer_reviews");
    assert_eq!(first["credential"], "api_key");
    assert_eq!(first["changes_state"], false);
    assert_eq!(first["enabled"], false);
    assert!(first["reason"].as_str().unwrap().contains("metadata"));
    assert!(
        first["choose"]
            .as_str()
            .unwrap()
            .contains("list_reviewer_threads")
    );
    assert!(!first["purpose"].as_str().unwrap().is_empty());
}

#[test]
fn overview_filters_and_limits() {
    let cfg = config(&[("ASC_READ_ONLY", "true")]).unwrap();
    let overview = search(&cfg, json!({}));
    assert_eq!(overview["read_only_mode"], true);
    let sets = overview["toolsets"].as_array().unwrap();
    assert_eq!(sets.len(), toolsets::TOOLSETS.len());
    let commerce = sets.iter().find(|s| s["toolset"] == "commerce").unwrap();
    assert!(commerce["enabled"].as_u64() < commerce["tools"].as_u64());

    let result = search(
        &cfg,
        json!({"toolset":"testflight","read_only":true,"limit":50}),
    );
    let tools = result["tools"].as_array().unwrap();
    assert!(!tools.is_empty() && tools.iter().all(|t| t["changes_state"] == false));
    let result = search(&cfg, json!({"toolset":"commerce","limit":1}));
    assert_eq!(result["truncated"], true);
    assert_eq!(search(&cfg, json!({"query":"zzzz"}))["matched"], 0);

    let all = full(&cfg);
    for args in [
        json!({"toolset":"nope"}),
        json!({"query":"x","limit":0}),
        json!({"query":"x","limit":51}),
        json!({"query":"x".repeat(301)}),
    ] {
        assert!(handle(&cfg, &all, "search_tools", &args).is_err(), "{args}");
    }
    assert!(
        handle(&cfg, &all, "list_apps", &json!({}))
            .unwrap()
            .is_none()
    );
}

#[test]
fn similar_tools_explain_the_choice_when_listed() {
    let cfg = Config::default();
    let all = visible(
        &cfg,
        server("http://127.0.0.1:9").tools_all_in(&context(cfg.clone())),
    );
    for (tool, choice) in search::CHOICES {
        let listed = all.iter().find(|t| name(t) == *tool).unwrap();
        assert!(
            listed["description"].as_str().unwrap().ends_with(choice),
            "{tool}"
        );
    }
}
