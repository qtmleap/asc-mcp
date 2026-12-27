//! Public API reads that return Apple's JSON:API document. These are most of
//! the catalogue, so the schema is kept very small. Only `type` and `id` of a
//! resource are described: compact mode moves attributes to the top level.
use super::shapes::{has, nullable, string};
use crate::{catalog, expansion};
use serde_json::{Value, json};

/// Catalogue reads that do not answer with a JSON:API document: Apple's
/// metrics and diagnostics media types, a CSV file, and the two report
/// downloads, which `reports` describes.
const NOT_JSON_API: &[&str] = &[
    "get_finance_report",
    "get_in_app_purchase_offer_code_one_time_use_code_values",
    "get_sales_report",
    "list_diagnostic_logs",
    "list_perf_power_metrics",
];
/// `get_` tools whose Apple operation returns a list.
const GET_LISTS: &[&str] = &[
    "get_app_infos",
    "get_app_versions",
    "get_beta_build_usage_metrics",
];
/// Module reads that pass Apple's document through: one resource.
const MODULE_SINGLE: &[&str] = &[
    "check_beta_recruitment_compatible_build",
    "get_alternative_distribution_domain",
    "get_alternative_distribution_package_version",
    "get_app_alternative_distribution_key",
    "get_app_clip_advanced_experience_image",
    "get_app_clip_review_detail",
    "get_beta_app_review_detail",
    "get_beta_recruitment_criteria",
    "get_certificate",
    "get_ci_workflow_repository",
    "get_device",
    "get_game_center_achievement_image",
    "get_game_center_group",
    "get_game_center_leaderboard_image",
    "get_game_center_matchmaking_queue",
    "get_game_center_matchmaking_rule_set",
    "get_in_app_purchase_review_screenshot",
    "get_merchant_id",
    "get_nomination",
    "get_pass_type_id",
    "get_profile",
    "get_subscription_grace_period",
    "get_subscription_promotional_offer",
    "get_subscription_review_screenshot",
];
/// Module reads that pass Apple's document through: a list.
const MODULE_LISTS: &[&str] = &[
    "get_beta_public_link_metrics",
    "get_beta_tester_usage_metrics",
    "get_individual_beta_tester_usage",
    "list_alternative_distribution_domains",
    "list_alternative_distribution_package_deltas",
    "list_alternative_distribution_package_variants",
    "list_alternative_distribution_package_versions",
    "list_app_clip_default_experience_localizations",
    "list_app_custom_product_page_localizations",
    "list_app_custom_product_page_versions",
    "list_app_event_localizations",
    "list_app_store_version_experiment_treatment_localizations",
    "list_app_store_version_experiment_treatments",
    "list_beta_recruitment_criterion_options",
    "list_build_individual_testers",
    "list_bundle_id_capabilities",
    "list_ci_artifacts",
    "list_ci_build_actions",
    "list_ci_issues",
    "list_ci_macos_versions",
    "list_ci_product_repositories",
    "list_ci_test_results",
    "list_ci_xcode_versions",
    "list_game_center_achievement_localizations",
    "list_game_center_achievement_versions",
    "list_game_center_group_resources",
    "list_game_center_groups",
    "list_game_center_leaderboard_localizations",
    "list_game_center_leaderboard_versions",
    "list_game_center_matchmaking_queues",
    "list_game_center_matchmaking_rule_sets",
    "list_game_center_matchmaking_rules",
    "list_game_center_matchmaking_teams",
    "list_merchandising_asset_sets",
    "list_merchant_id_certificates",
    "list_merchant_ids",
    "list_nominations",
    "list_pass_type_id_certificates",
    "list_pass_type_ids",
    "list_review_submission_items",
    "list_scm_git_references",
    "list_scm_pull_requests",
    "list_scm_repositories",
    "list_search_keywords",
    "list_subscription_introductory_offers",
    "list_subscription_offer_code_custom_codes",
    "list_subscription_offer_code_one_time_use_codes",
    "list_subscription_offer_code_prices",
    "list_subscription_prices",
    "list_subscription_promotional_offer_prices",
    "list_subscription_promotional_offers",
];

pub fn schema(name: &str, tool: &Value) -> Option<Value> {
    let catalogued = (name.starts_with("get_") || name.starts_with("list_"))
        && tool["annotations"]["readOnlyHint"] == true
        && !NOT_JSON_API.contains(&name)
        && expansion::domain_of(name).is_none()
        && catalog::find(name).is_some();
    let list = if MODULE_LISTS.contains(&name) {
        true
    } else if MODULE_SINGLE.contains(&name) {
        false
    } else if catalogued {
        name.starts_with("list_") || GET_LISTS.contains(&name)
    } else {
        return None;
    };
    Some(document(list))
}

/// `status` alone is an empty Apple answer or an Apple error; `preview` is a
/// result the size limit could not keep in shape.
fn document(list: bool) -> Value {
    let resource = json!({"type":"object","properties":{"type":string(),"id":string()}});
    let mut properties = if list {
        json!({"data":{"type":"array","items":resource},"next_cursor":nullable("string")})
    } else {
        let mut data = resource;
        data["type"] = json!(["object", "null"]);
        json!({ "data": data })
    };
    properties["truncated"] = json!({"type":"boolean"});
    json!({
        "type":"object",
        "properties":properties,
        "anyOf":[has(&["data"]), has(&["status"]), has(&["preview"])]
    })
}
