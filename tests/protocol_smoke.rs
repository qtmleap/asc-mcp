use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::Write,
    process::{Command, Stdio},
};
/// Every name the server listed without credentials before the expansion.
/// New tools may be added; none of these may disappear or be renamed.
const BASELINE_NAMES: &str = "
add_builds_to_beta_group add_game_center_leaderboard_set_members add_review_submission_item
add_tester_to_group assign_build_to_encryption_declaration cancel_review_submission
clear_sandbox_tester_purchase_history create_accessibility_declaration
create_alternative_distribution_key create_analytics_report_request
create_android_to_ios_app_mapping create_app_availability create_app_custom_product_page
create_app_event create_app_info_localization create_app_store_review_attachment
create_app_store_review_detail create_app_store_version create_app_store_version_experiment
create_background_asset create_background_asset_version create_beta_app_localization
create_beta_app_review_submission create_beta_build_localization create_beta_build_notification
create_beta_group create_customer_review_response create_encryption_declaration
create_end_user_license_agreement create_game_center_achievement create_game_center_activity
create_game_center_activity_localization create_game_center_activity_version
create_game_center_challenge create_game_center_challenge_localization
create_game_center_challenge_version create_game_center_leaderboard
create_game_center_leaderboard_set create_game_center_leaderboard_set_localization
create_game_center_leaderboard_set_member_localization create_game_center_leaderboard_set_version
create_in_app_purchase create_in_app_purchase_image create_in_app_purchase_localization
create_in_app_purchase_offer_code create_in_app_purchase_offer_code_custom_code
create_in_app_purchase_offer_code_one_time_use_code create_in_app_purchase_version
create_marketplace_search_detail create_phased_release create_promoted_purchase
create_review_submission create_routing_app_coverage create_screenshot_set
create_subscription_group_localization create_subscription_group_version create_subscription_image
create_subscription_localization create_subscription_offer_code
create_subscription_plan_availability create_subscription_version create_user_invitation
create_version_localization create_webhook create_win_back_offer delete_accessibility_declaration
delete_alternative_distribution_key delete_analytics_report_request
delete_android_to_ios_app_mapping delete_app_custom_product_page delete_app_event
delete_app_info_localization delete_app_store_review_attachment delete_app_store_version
delete_app_store_version_experiment delete_beta_app_localization delete_beta_build_localization
delete_beta_feedback_crash delete_beta_feedback_screenshot delete_beta_group delete_build_upload
delete_customer_review_response delete_end_user_license_agreement delete_game_center_achievement
delete_game_center_activity delete_game_center_activity_localization delete_game_center_challenge
delete_game_center_challenge_localization delete_game_center_leaderboard
delete_game_center_leaderboard_set delete_game_center_leaderboard_set_localization
delete_game_center_leaderboard_set_member_localization delete_in_app_purchase
delete_in_app_purchase_image delete_in_app_purchase_localization delete_marketplace_search_detail
delete_phased_release delete_preview delete_promoted_purchase delete_routing_app_coverage
delete_screenshot delete_subscription_group_localization delete_subscription_image
delete_subscription_localization delete_user delete_user_invitation delete_version_localization
delete_webhook delete_win_back_offer end_app_availability_pre_order get_accessibility_declaration
get_age_rating_declaration get_alternative_distribution_key get_alternative_distribution_package
get_analytics_report_request get_android_to_ios_app_mapping get_app get_app_availability
get_app_category get_app_clip get_app_clip_advanced_experience get_app_clip_default_experience
get_app_crash_report get_app_custom_product_page get_app_event get_app_info
get_app_info_localization get_app_infos get_app_price_point get_app_price_schedule
get_app_store_review_attachment get_app_store_review_detail get_app_store_version
get_app_store_version_build get_app_store_version_experiment get_app_usage_report get_app_versions
get_background_asset get_background_asset_version get_background_asset_version_release
get_beta_app_localization get_beta_app_review_submission get_beta_build_localization
get_beta_build_usage_metrics get_beta_feedback_crash get_beta_feedback_crash_log
get_beta_feedback_screenshot get_beta_license_agreement get_build get_build_beta_detail
get_build_upload get_bundle_id get_ci_build_run get_ci_product get_ci_workflow get_customer_review
get_encryption_declaration get_end_user_license_agreement get_finance_report
get_game_center_achievement get_game_center_activity get_game_center_activity_version
get_game_center_challenge get_game_center_challenge_version get_game_center_detail
get_game_center_leaderboard get_game_center_leaderboard_set get_game_center_leaderboard_set_version
get_in_app_purchase get_in_app_purchase_availability get_in_app_purchase_offer_code
get_in_app_purchase_offer_code_one_time_use_code_values get_in_app_purchase_price_schedule
get_in_app_purchase_version get_marketplace_search_detail get_phased_release get_preview
get_promoted_purchase get_review_submission get_routing_app_coverage get_sales_report
get_screenshot get_subscription get_subscription_group get_subscription_group_version
get_subscription_offer_code get_subscription_plan_availability get_subscription_price_point
get_subscription_version get_user get_user_invitation get_version_localization get_webhook
get_win_back_offer invite_beta_tester list_accessibility_declarations
list_alternative_distribution_keys list_analytics_report_instances list_analytics_report_requests
list_analytics_report_segments list_analytics_reports list_android_to_ios_app_mappings
list_app_categories list_app_clip_advanced_experiences list_app_clip_default_experiences
list_app_clips list_app_custom_product_pages list_app_events list_app_info_localizations
list_app_price_point_equalizations list_app_price_points list_app_price_schedule_prices
list_app_store_review_attachments list_app_store_version_experiments list_app_store_versions
list_app_tag_territories list_app_tags list_apps list_background_asset_upload_files
list_background_asset_versions list_background_assets list_beta_app_localizations
list_beta_app_review_submissions list_beta_build_localizations list_beta_feedback_crashes
list_beta_feedback_screenshots list_beta_groups list_beta_testers list_build_upload_files
list_build_uploads list_builds list_bundle_ids list_certificates list_ci_build_runs
list_ci_products list_ci_workflows list_customer_review_summarizations list_customer_reviews
list_devices list_diagnostic_logs list_diagnostic_signatures list_encryption_declarations
list_game_center_achievements list_game_center_activities list_game_center_activity_localizations
list_game_center_activity_versions list_game_center_challenge_localizations
list_game_center_challenge_versions list_game_center_challenges
list_game_center_leaderboard_set_localizations
list_game_center_leaderboard_set_member_localizations list_game_center_leaderboard_set_members
list_game_center_leaderboard_set_versions list_game_center_leaderboard_sets
list_game_center_leaderboards list_in_app_purchase_available_territories
list_in_app_purchase_offer_code_custom_codes list_in_app_purchase_offer_code_one_time_use_codes
list_in_app_purchase_offer_code_prices list_in_app_purchase_offer_codes
list_in_app_purchase_price_points list_in_app_purchase_price_schedule_prices
list_in_app_purchase_version_images list_in_app_purchase_version_localizations
list_in_app_purchase_versions list_in_app_purchases list_perf_power_metrics list_preview_sets
list_previews list_profiles list_promoted_purchases list_review_submissions list_sandbox_testers
list_screenshot_sets list_screenshots list_subscription_group_version_localizations
list_subscription_group_versions list_subscription_groups list_subscription_offer_codes
list_subscription_plan_availabilities list_subscription_plan_available_territories
list_subscription_price_point_adjusted_equalizations list_subscription_price_point_equalizations
list_subscription_price_points list_subscription_version_images
list_subscription_version_localizations list_subscription_versions list_subscriptions
list_territories list_territory_age_ratings list_territory_availabilities list_user_invitations
list_users list_version_localizations list_webhook_deliveries list_webhooks list_win_back_offers
ping_webhook redeliver_webhook_delivery register_device remove_beta_tester
remove_game_center_leaderboard_set_members set_app_content_rights set_app_price_schedule
set_app_store_version_build set_in_app_purchase_availability set_in_app_purchase_price_schedule
start_build_upload start_ci_build_run submit_app_for_review submit_game_center_leaderboard_entry
submit_game_center_player_achievement submit_review_submission update_accessibility_declaration
update_age_rating_declaration update_android_to_ios_app_mapping update_app_custom_product_page
update_app_event update_app_info_categories update_app_info_localization
update_app_store_review_detail update_app_store_version update_app_store_version_experiment
update_app_tag update_background_asset update_beta_app_localization update_beta_build_localization
update_beta_license_agreement update_build_beta_detail update_end_user_license_agreement
update_game_center_achievement update_game_center_activity update_game_center_activity_localization
update_game_center_activity_version update_game_center_challenge
update_game_center_challenge_localization update_game_center_leaderboard
update_game_center_leaderboard_set update_game_center_leaderboard_set_localization
update_game_center_leaderboard_set_member_localization update_in_app_purchase
update_in_app_purchase_image update_in_app_purchase_localization update_in_app_purchase_offer_code
update_in_app_purchase_offer_code_custom_code update_in_app_purchase_offer_code_one_time_use_code
update_marketplace_search_detail update_phased_release update_promoted_purchase
update_sandbox_tester update_subscription_group_localization update_subscription_image
update_subscription_localization update_subscription_offer_code
update_subscription_plan_availability update_user update_version_localization update_webhook
update_win_back_offer upload_app_preview upload_app_screenshot upload_background_asset_file
upload_build_file upload_game_center_activity_image upload_game_center_challenge_image
upload_game_center_leaderboard_set_image upload_review_attachment
";
#[test]
fn native_binary_stdio_catalogue_and_error_contract() {
    let home = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_asc-mcp"));
    cmd.arg("serve")
        .env_clear()
        .env("HOME", home.path())
        .env("USERPROFILE", home.path());
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}),
        // Without discovery settings the whole catalogue arrives on one page.
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"missing_tool","arguments":{}}}),
    ];
    {
        let mut stdin = child.stdin.take().unwrap();
        for request in input {
            writeln!(stdin, "{request}").unwrap();
        }
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let values: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(values.len(), 3);
    let catalogue = values.iter().find(|v| v["id"] == 2).unwrap();
    assert!(catalogue["result"]["nextCursor"].is_null());
    let names: Vec<&str> = catalogue["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    let unique: HashSet<&str> = names.iter().copied().collect();
    assert_eq!(unique.len(), names.len(), "duplicate tool names");
    let missing: Vec<&str> = BASELINE_NAMES
        .split_whitespace()
        .filter(|name| !unique.contains(name))
        .collect();
    assert!(missing.is_empty(), "tools disappeared: {missing:?}");
    assert_eq!(
        values.iter().find(|v| v["id"] == 3).unwrap()["error"]["code"],
        -32601
    );
}
#[test]
fn native_monitor_reports_missing_auth_without_prompting() {
    let home = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_asc-mcp"));
    cmd.arg("reviewer-check")
        .env("HOME", home.path())
        .env("USERPROFILE", home.path());
    for key in [
        "ASC_REVIEW_COOKIE_PATH",
        "ASC_REVIEW_APP_ID",
        "ASC_REVIEWER_ONLY",
    ] {
        cmd.env_remove(key);
    }
    cmd.env("ASC_REVIEW_APP_ID", "123");
    let output = cmd.stdin(Stdio::null()).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["status"], "blocked");
    assert!(
        value["reason"]
            .as_str()
            .unwrap()
            .contains("session_required")
    );
}
