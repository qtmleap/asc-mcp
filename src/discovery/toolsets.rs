//! Which toolsets a tool belongs to and which credential it needs. Rules work
//! on names, so a tool added by a feature module is classified without a
//! registration step; anything unmatched lands in `admin`, never in `default`.
use crate::{catalog, expansion, notary, provisioning, release, uploads};
use serde_json::Value;
use std::{collections::BTreeSet, sync::OnceLock};

pub const ALL: &str = "all";
pub const DEFAULT: &str = "default";
pub const SEARCH: &str = "search_tools";

/// Toolsets in display order with the text shown by `search_tools`.
pub const TOOLSETS: &[(&str, &str)] = &[
    ("core", "apps, territories and categories"),
    (
        "release",
        "App Store versions, builds, submissions, review details and phased release",
    ),
    (
        "metadata",
        "store texts, screenshots, previews, product pages, age rating and customer reviews",
    ),
    (
        "testflight",
        "beta groups, testers, beta review, feedback and build delivery",
    ),
    (
        "commerce",
        "prices, availability, in-app purchases, subscriptions and offers",
    ),
    (
        "gamecenter",
        "achievements, leaderboards, activities and challenges",
    ),
    (
        "reports",
        "sales, finance, analytics, performance and diagnostics",
    ),
    (
        "signing",
        "Bundle IDs, certificates, profiles, devices and notarization",
    ),
    ("ci", "Xcode Cloud"),
    (
        "admin",
        "users, invitations, webhooks, alternative distribution and other account settings",
    ),
    (
        "reviewer",
        "App Review messages, rejections and App Privacy (Apple ID session)",
    ),
    (
        "portal",
        "Developer Portal App Groups and pinned capabilities (Apple ID session)",
    ),
];

const CORE: &[&str] = &[
    SEARCH,
    "list_apps",
    "get_app",
    "list_territories",
    "list_app_categories",
    "get_app_category",
    "get_api_connection_status",
];
const PORTAL: &[&str] = &[
    "get_developer_connection_status",
    "list_app_groups",
    "get_bundle_id_app_groups",
    "create_app_group",
    "associate_app_group",
    "get_app_group_write_status",
    "repair_app_group_association",
    "enable_increased_memory_limit",
];
const REVIEWER: &[&str] = &[
    "list_review_apps",
    "get_app_review_status",
    "get_all_app_review_statuses",
    "get_app_rejection_details",
    "get_review_connection_status",
    "list_reviewer_threads",
    "get_reviewer_messages",
    "get_legacy_reviewer_context",
    "check_reviewer_updates",
    "acknowledge_reviewer_updates",
    "check_all_reviewer_updates",
    "download_review_attachment",
    "get_rejection_action_plan",
    "check_reviewer_api_drift",
    "reply_app_review_message",
    "get_app_review_reply_status",
    "reset_rejected_app_review_reply",
    "resume_unsent_app_review_reply",
    "reply_reviewer_message",
    "get_app_privacy_details",
    "declare_app_privacy_no_data",
    "publish_app_privacy_no_data",
    "set_app_privacy_collection",
    "publish_app_privacy_collection",
    "acknowledge_app_privacy_partial",
    "acknowledge_app_privacy_published_goal",
];

/// Opt-in local Fastlane match. Named here so that lists accept both tools and
/// a sync counts as a write even when the feature is switched off.
pub(super) const MATCH_STATUS: &str = "get_fastlane_match_status";
const MATCH_SYNC: &str = "sync_fastlane_match";
const FASTLANE: &[&str] = &[MATCH_STATUS, MATCH_SYNC];

/// Ordered `(toolset, name fragments)`; the first match wins.
const RULES: &[(&str, &[&str])] = &[
    ("gamecenter", &["game_center"]),
    (
        "commerce",
        &[
            "sandbox",
            "in_app_purchase",
            "subscription",
            "promoted_purchase",
            "offer",
            "price",
            "availabilit",
        ],
    ),
    ("testflight", &["beta", "tester", "testflight"]),
    ("ci", &["_ci_", "scm_"]),
    (
        "reports",
        &["report", "analytics", "perf_power", "diagnostic"],
    ),
    (
        "signing",
        &[
            "bundle_id",
            "certificate",
            "profile",
            "device",
            "merchant",
            "pass_type",
            "notari",
            "notary",
            "staple",
            "capabilit",
        ],
    ),
    (
        "admin",
        &["alternative_distribution", "marketplace", "android_to_ios"],
    ),
    (
        "metadata",
        &[
            "localization",
            "screenshot",
            "preview",
            "product_page",
            "experiment",
            "app_event",
            "app_clip",
            "app_tag",
            "app_info",
            "accessibility",
            "end_user_license",
            "customer_review",
            "categor",
            "age_rating",
            "content_rights",
            "routing_app",
            "background_asset",
        ],
    ),
    ("admin", &["user", "webhook"]),
    (
        "release",
        &[
            "app_store_version",
            "app_versions",
            "submission",
            "phased_release",
            "review_detail",
            "review_attachment",
            "build",
            "submit_app",
            "encryption",
            "readiness",
            "release",
        ],
    ),
];
/// Toolset of a feature domain whose tool matched no rule.
const DOMAINS: &[(&str, &str)] = &[
    ("signing", "signing"),
    ("commerce", "commerce"),
    ("store", "release"),
    ("readiness", "release"),
    ("beta", "testflight"),
    ("metadata", "metadata"),
    ("reviews", "reviewer"),
    ("reports", "reports"),
];
/// Further memberships, for steps that a second workflow needs.
const ALSO: &[(&str, &[&str])] = &[
    (
        "testflight",
        &[
            "list_builds",
            "get_build",
            "update_build",
            "upload_build",
            "start_build_upload",
            "upload_build_file",
            "get_build_upload",
            "list_build_uploads",
            "list_build_upload_files",
            "list_encryption_declarations",
            "assign_build_to_encryption_declaration",
        ],
    ),
    (
        "release",
        &[
            "get_app_infos",
            "list_version_localizations",
            "get_version_localization",
            "create_version_localization",
            "update_version_localization",
            "list_screenshot_sets",
            "get_age_rating_declaration",
            "set_app_content_rights",
            "get_app_availability",
        ],
    ),
    (
        "metadata",
        &["list_app_store_versions", "get_app_store_version"],
    ),
];
/// The `default` toolset: a routine release, TestFlight and App Review feedback.
pub(super) const DEFAULT_TOOLS: &[&str] = &[
    SEARCH,
    "list_apps",
    "get_app",
    "get_app_infos",
    "list_app_store_versions",
    "get_app_store_version",
    "create_app_store_version",
    "update_app_store_version",
    "get_app_store_version_build",
    "set_app_store_version_build",
    "list_version_localizations",
    "update_version_localization",
    "list_app_info_localizations",
    "update_app_info_localization",
    "list_screenshot_sets",
    "list_screenshots",
    "upload_app_screenshot",
    "get_app_store_review_detail",
    "update_app_store_review_detail",
    "list_builds",
    "get_build",
    "upload_build",
    "list_beta_groups",
    "add_builds_to_beta_group",
    "list_beta_testers",
    "invite_beta_tester",
    "list_beta_build_localizations",
    "create_beta_build_localization",
    "update_beta_build_localization",
    "create_beta_app_review_submission",
    "list_review_submissions",
    "get_review_submission",
    "create_review_submission",
    "add_review_submission_item",
    "submit_review_submission",
    "cancel_review_submission",
    "get_phased_release",
    "release_app_store_version",
    "list_customer_reviews",
    "list_review_apps",
    "get_app_review_status",
    "get_app_rejection_details",
    "list_reviewer_threads",
    "get_reviewer_messages",
];

pub fn is_toolset(name: &str) -> bool {
    name == ALL || name == DEFAULT || TOOLSETS.iter().any(|(set, _)| *set == name)
}

/// The toolset a tool is listed under.
pub fn primary(name: &str) -> &'static str {
    for (set, names) in [
        ("core", CORE),
        ("portal", PORTAL),
        ("reviewer", REVIEWER),
        ("signing", FASTLANE),
    ] {
        if names.contains(&name) {
            return set;
        }
    }
    if is_session_tool(name) {
        return "reviewer";
    }
    if let Some((set, _)) = RULES
        .iter()
        .find(|(_, parts)| parts.iter().any(|part| name.contains(part)))
    {
        return set;
    }
    expansion::domain_of(name)
        .and_then(|domain| DOMAINS.iter().find(|(d, _)| *d == domain))
        .map_or("admin", |(_, set)| set)
}

/// Every toolset, except `all` and `default`, that contains the tool.
pub fn memberships(name: &str) -> Vec<&'static str> {
    let first = primary(name);
    let mut sets = vec![first];
    sets.extend(
        ALSO.iter()
            .filter(|(set, names)| *set != first && names.contains(&name))
            .map(|(set, _)| *set),
    );
    sets
}

/// Tools that change state whatever their annotation says. A match sync writes
/// certificates and profiles to this machine even when it is local-only.
pub fn is_always_write(name: &str) -> bool {
    name == MATCH_SYNC
}

pub fn contains(set: &str, name: &str) -> bool {
    match set {
        ALL => true,
        DEFAULT => DEFAULT_TOOLS.contains(&name),
        _ => memberships(name).contains(&set),
    }
}

fn is_session_tool(name: &str) -> bool {
    static NAMES: OnceLock<BTreeSet<String>> = OnceLock::new();
    NAMES
        .get_or_init(|| names_of(&expansion::reviews::session_tools()).collect())
        .contains(name)
}

/// Credential a tool uses, as shown by `search_tools`.
pub fn credential(name: &str) -> &'static str {
    if name == SEARCH {
        "none"
    } else if PORTAL.contains(&name) {
        "developer_session"
    } else if REVIEWER.contains(&name) || is_session_tool(name) {
        "apple_id_session"
    } else if FASTLANE.contains(&name) {
        "fastlane_match"
    } else {
        "api_key"
    }
}

fn names_of(tools: &[Value]) -> impl Iterator<Item = String> + '_ {
    tools
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
}

/// Every name this build knows, whatever is configured.
pub fn is_known(name: &str) -> bool {
    static NAMES: OnceLock<BTreeSet<String>> = OnceLock::new();
    NAMES
        .get_or_init(|| {
            let mut names: BTreeSet<String> = [CORE, PORTAL, REVIEWER, FASTLANE]
                .concat()
                .into_iter()
                .map(str::to_owned)
                .collect();
            for tools in [
                catalog::tools(),
                expansion::tools(),
                expansion::reviews::session_tools(),
                provisioning::tools(),
                notary::tools(),
            ] {
                names.extend(names_of(&tools));
            }
            names.insert(uploads::UPLOAD_BUILD_NAME.into());
            names.insert(release::NAME.into());
            names.insert(release::cancel::NAME.into());
            names
        })
        .contains(name)
}
