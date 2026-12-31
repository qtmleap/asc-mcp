use super::{config::is_read_only_tool, *};
use crate::protocol::{Context, Server};
use std::sync::Arc;

mod access;
mod lookup;
mod ownership;

fn config(settings: &[(&str, &str)]) -> Result<Config> {
    Config::from_lookup(|name| {
        Ok(settings
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| (*value).to_owned()))
    })
}
/// Public API and reviewer surfaces. Listing tools never reads reviewer state.
fn server(origin: &str) -> Server {
    let state = tempfile::tempdir().unwrap();
    Server {
        reviewer: Some(crate::reviewer::Reviewer::for_test(origin, state.path())),
        ..api_server(origin)
    }
}
fn api_server(origin: &str) -> Server {
    Server {
        api: Some(ApiClient::with_endpoint(origin).unwrap()),
        reviewer: None,
        developer: None,
    }
}
fn context(cfg: Config) -> Context {
    // More fields may be added per transport; this module only sets its own.
    #[allow(clippy::needless_update)]
    Context {
        discovery: Arc::new(cfg),
        ..Context::default()
    }
}
fn full(cfg: &Config) -> Vec<Value> {
    api_server("http://127.0.0.1:9").tools_all_in(&context(cfg.clone()))
}
async fn run(cfg: &Config, mock: &httpmock::MockServer, tool: &str, args: Value) -> Result<()> {
    let server = api_server(&mock.base_url());
    let all = server.tools_all_in(&context(cfg.clone()));
    authorize(cfg, server.api.as_ref(), &all, tool, &args).await
}
fn name(tool: &Value) -> &str {
    tool["name"].as_str().unwrap()
}

#[test]
fn unset_configuration_changes_nothing_and_adds_no_tool() {
    let cfg = config(&[]).unwrap();
    let all = full(&cfg);
    assert!(tools(&cfg).is_empty());
    assert_eq!(visible(&cfg, all.clone()).len(), all.len());
}

#[test]
fn malformed_settings_stop_startup() {
    for (key, value) in [
        ("ASC_READ_ONLY", ""),
        ("ASC_READ_ONLY", "yes"),
        ("ASC_TOOLSETS", ""),
        ("ASC_TOOLSETS", " , "),
        ("ASC_TOOLSETS", "releases"),
        ("ASC_TOOLSETS", "list_apps"),
        ("ASC_TOOLS_ALLOW", ""),
        ("ASC_TOOLS_ALLOW", "list_app"),
        ("ASC_TOOLS_DENY", ""),
        ("ASC_TOOLS_DENY", "delete_everything"),
        ("ASC_APP_ALLOWLIST", ""),
        ("ASC_APP_ALLOWLIST", "123,com.example.app"),
        ("ASC_APP_ALLOWLIST", "*"),
    ] {
        let error = config(&[(key, value)]).unwrap_err().to_string();
        assert!(error.contains(key), "{key}={value}: {error}");
    }
    // Tools of surfaces that are not configured are still valid entries.
    for name in [
        "reply_app_review_message",
        "create_app_group",
        "release_app_store_version",
        "cancel_app_store_version_release",
        "sync_fastlane_match",
        "signing",
    ] {
        config(&[("ASC_TOOLS_DENY", name)]).unwrap();
    }
}

#[test]
fn every_tool_has_a_toolset_and_fallbacks_are_reviewed() {
    let all = full(&Config::default());
    for tool in &all {
        let sets = toolsets::memberships(name(tool));
        assert!(!sets.is_empty() && sets.iter().all(|set| toolsets::is_toolset(set)));
    }
    for (tool, expected) in [
        ("list_apps", "core"),
        ("submit_app_for_review", "release"),
        ("get_app_store_version_build", "release"),
        ("list_app_store_version_experiments", "metadata"),
        ("update_age_rating_declaration", "metadata"),
        ("get_end_user_license_agreement", "metadata"),
        ("list_customer_reviews", "metadata"),
        ("create_beta_group", "testflight"),
        ("create_beta_build_localization", "testflight"),
        ("list_sandbox_testers", "commerce"),
        ("list_subscription_version_localizations", "commerce"),
        ("create_app_availability", "commerce"),
        ("list_game_center_activity_localizations", "gamecenter"),
        ("get_app_usage_report", "reports"),
        ("list_diagnostic_logs", "reports"),
        ("list_ci_build_runs", "ci"),
        ("create_bundle_id", "signing"),
        ("create_profile", "signing"),
        ("submit_notarization", "signing"),
        ("get_fastlane_match_status", "signing"),
        ("sync_fastlane_match", "signing"),
        ("delete_user", "admin"),
        ("get_alternative_distribution_package", "admin"),
        ("get_bundle_id_app_groups", "portal"),
        ("get_app_privacy_details", "reviewer"),
    ] {
        assert_eq!(toolsets::primary(tool), expected, "{tool}");
    }
    assert_eq!(
        toolsets::credential("sync_fastlane_match"),
        "fastlane_match"
    );
    assert_eq!(toolsets::credential("list_apps"), "api_key");
    assert_eq!(toolsets::credential("list_review_apps"), "apple_id_session");
}

#[test]
fn hand_written_tool_lists_name_real_tools() {
    let all = server("http://127.0.0.1:9").tools_all_in(&context(Config::default()));
    let optional = ["search_tools", "reply_reviewer_message"];
    for listed in toolsets::DEFAULT_TOOLS
        .iter()
        .chain(apps::BOUND)
        .chain(apps::BY_ARGUMENTS)
    {
        let exists = optional.contains(listed)
            || (cfg!(not(unix))
                && [
                    "release_app_store_version",
                    "cancel_app_store_version_release",
                ]
                .contains(listed))
            || all.iter().any(|tool| name(tool) == *listed);
        assert!(exists, "{listed}");
    }
}

#[test]
fn default_toolset_is_small_and_all_stays_available() {
    let cfg = config(&[("ASC_TOOLSETS", "default")]).unwrap();
    let server = server("http://127.0.0.1:9");
    let listed = server.tools_in(&context(cfg));
    let bytes = serde_json::to_vec(&serde_json::json!({ "tools": listed }))
        .unwrap()
        .len();
    assert!(bytes < 60 * 1024, "default toolset is {bytes} bytes");
    assert!(listed.len() >= 40, "{} tools", listed.len());
    let cfg = config(&[("ASC_TOOLSETS", "all")]).unwrap();
    let context = context(cfg);
    assert_eq!(
        server.tools_in(&context).len(),
        server.tools_all_in(&context).len()
    );
}

#[test]
fn toolsets_allow_and_deny_combine() {
    let cfg = config(&[
        ("ASC_TOOLSETS", "core,testflight"),
        ("ASC_TOOLS_ALLOW", "list_users"),
        ("ASC_TOOLS_DENY", "invite_beta_tester"),
    ])
    .unwrap();
    let listed = visible(&cfg, full(&cfg));
    let has = |wanted: &str| listed.iter().any(|tool| name(tool) == wanted);
    assert!(has("list_apps") && has("list_builds") && has("list_users"));
    assert!(has("search_tools"));
    assert!(!has("invite_beta_tester") && !has("delete_user") && !has("list_certificates"));
    // An allow list alone enables nothing else.
    let cfg = config(&[("ASC_TOOLS_ALLOW", "get_app")]).unwrap();
    let listed = visible(&cfg, full(&cfg));
    let names: Vec<&str> = listed.iter().map(name).collect();
    assert_eq!(names, ["get_app", "search_tools"]);
    // Deny wins over allow and accepts toolsets.
    let cfg = config(&[
        ("ASC_TOOLS_ALLOW", "delete_user"),
        ("ASC_TOOLS_DENY", "admin"),
    ])
    .unwrap();
    assert!(
        !visible(&cfg, full(&cfg))
            .iter()
            .any(|t| name(t) == "delete_user")
    );
}

#[test]
fn read_only_hints_agree_with_the_requests_they_describe() {
    let mut recipes: Value =
        serde_json::from_str(include_str!("../../data/request_recipes.json")).unwrap();
    let native: Value =
        serde_json::from_str(include_str!("../../data/native_request_recipes.json")).unwrap();
    let recipes = recipes.as_object_mut().unwrap();
    recipes.extend(native.as_object().unwrap().clone());
    let mut checked = 0;
    for tool in crate::catalog::tools() {
        let Some(recipe) = recipes.get(name(&tool)) else {
            continue;
        };
        let method = &recipe["request"]["fields"]["method"]["value"];
        assert_eq!(
            is_read_only_tool(&tool),
            *method == "GET",
            "{}",
            name(&tool)
        );
        checked += 1;
    }
    assert!(checked > 350, "{checked}");
}

#[test]
fn a_match_sync_is_a_write_whatever_its_annotation_says() {
    let cfg = config(&[("ASC_READ_ONLY", "true")]).unwrap();
    let tool = |name: &str| json!({"name":name,"annotations":{"readOnlyHint":true}});
    let reason = cfg
        .refusal("sync_fastlane_match", &tool("sync_fastlane_match"))
        .unwrap();
    assert!(reason.contains("read-only"), "{reason}");
    let status = tool("get_fastlane_match_status");
    assert!(cfg.refusal("get_fastlane_match_status", &status).is_none());
}

#[test]
fn instructions_describe_the_active_restrictions() {
    let plain = instructions(&Config::default());
    for text in ["API key", "Apple ID web session", "untrusted data"] {
        assert!(plain.contains(text), "{text}");
    }
    assert!(!plain.contains("search_tools"));
    let cfg = config(&[
        ("ASC_READ_ONLY", "1"),
        ("ASC_TOOLSETS", "default"),
        ("ASC_APP_ALLOWLIST", "123"),
    ])
    .unwrap();
    let text = instructions(&cfg);
    for part in [
        "read-only",
        "Enabled toolsets: default",
        "Only listed apps",
        "search_tools",
    ] {
        assert!(text.contains(part), "{part}");
    }
    // The allowlist itself is not disclosed.
    assert!(!text.contains("123"));
}
