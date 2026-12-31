//! The app allowlist. A call passes only when every resource it names belongs
//! to a listed app; anything undetermined is refused before it is sent.
use super::{
    config::{APPS, Config},
    target::{self, Resource},
    toolsets,
};
use crate::{api_tools::resource_segment, catalog, client::ApiClient};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::collections::BTreeSet;

/// Tools that use only `app_id` or `app_ids` to select data, or that verify
/// the other IDs against that app themselves before acting.
pub(super) const BOUND: &[&str] = &[
    "get_app_usage_report",
    "get_app_crash_report",
    "release_app_store_version",
    "cancel_app_store_version_release",
    "get_app_review_status",
    "get_app_rejection_details",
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
    "sync_customer_reviews",
    "check_all_customer_reviews",
    "query_customer_review_history",
    "get_customer_review_summary",
    "acknowledge_customer_reviews",
];
/// Tools whose resources are all named by ID arguments. Reviewed one by one: a
/// tool added later is refused under an allowlist until it is listed here.
pub(super) const BY_ARGUMENTS: &[&str] = &[
    "upload_build",
    "list_reviewer_threads",
    "update_app",
    "update_app_info",
    "check_submission_readiness",
    "list_review_submission_items",
    "get_review_submission_context",
    "list_unanswered_customer_reviews",
    "get_analytics_report",
    "get_performance_regression_summary",
    "get_metadata_snapshot",
    "plan_metadata_update",
    "create_preview_set",
    "reorder_screenshots",
    "delete_screenshot_set",
    "upload_routing_app_coverage",
    "update_build",
    "update_beta_group",
    "remove_builds_from_beta_group",
    "get_beta_app_review_detail",
    "get_beta_public_link_metrics",
    "get_beta_recruitment_criteria",
    "check_beta_recruitment_compatible_build",
    "create_subscription_group",
    "get_subscription_grace_period",
];
/// Tools that take only the ID of a plan stored by a [`BY_ARGUMENTS`] tool. The
/// plan holds nothing but the targets that this check accepted when it was made;
/// it is random, single-use and kept in this process, whose allowlist is fixed
/// at startup. An unknown ID fails before any request.
const PLANNED: &[&str] = &["apply_metadata_plan"];
/// Tools that touch no app data.
const NO_APP: &[&str] = &[
    toolsets::SEARCH,
    toolsets::MATCH_STATUS,
    "get_review_connection_status",
];

/// `(type, API version, parents)`: the to-one relationships in Apple's OpenAPI
/// 4.6.1 that lead to `apps`. A type missing here has no such path (in-app
/// purchases, subscriptions, customer reviews, build uploads, ...).
const PARENTS: &[(&str, u8, &[&str])] = &[
    ("appClipAdvancedExperiences", 1, &["appClip"]),
    ("appClipDefaultExperiences", 1, &["appClip"]),
    ("appClips", 1, &["app"]),
    (
        "appCustomProductPageLocalizations",
        1,
        &["appCustomProductPageVersion"],
    ),
    ("appCustomProductPageVersions", 1, &["appCustomProductPage"]),
    ("appCustomProductPages", 1, &["app"]),
    ("appEncryptionDeclarations", 1, &["app"]),
    ("appInfoLocalizations", 1, &["appInfo"]),
    ("appInfos", 1, &["app"]),
    (
        "appPreviewSets",
        1,
        &[
            "appStoreVersionLocalization",
            "appCustomProductPageLocalization",
        ],
    ),
    ("appPreviews", 1, &["appPreviewSet"]),
    ("appPriceSchedules", 1, &["app"]),
    (
        "appScreenshotSets",
        1,
        &[
            "appStoreVersionLocalization",
            "appCustomProductPageLocalization",
        ],
    ),
    ("appScreenshots", 1, &["appScreenshotSet"]),
    ("appStoreReviewAttachments", 1, &["appStoreReviewDetail"]),
    ("appStoreReviewDetails", 1, &["appStoreVersion"]),
    ("appStoreVersionExperiments", 2, &["app"]),
    ("appStoreVersionLocalizations", 1, &["appStoreVersion"]),
    ("appStoreVersions", 1, &["app"]),
    ("backgroundAssetVersions", 1, &["backgroundAsset"]),
    ("backgroundAssets", 1, &["app"]),
    ("betaAppLocalizations", 1, &["app"]),
    ("betaAppReviewSubmissions", 1, &["build"]),
    ("betaBuildLocalizations", 1, &["build"]),
    ("betaFeedbackCrashSubmissions", 1, &["build"]),
    ("betaFeedbackScreenshotSubmissions", 1, &["build"]),
    ("betaGroups", 1, &["app"]),
    ("betaLicenseAgreements", 1, &["app"]),
    ("buildBetaDetails", 1, &["build"]),
    ("builds", 1, &["app"]),
    ("bundleIds", 1, &["app"]),
    ("ciBuildRuns", 1, &["product"]),
    ("ciProducts", 1, &["app"]),
    ("ciWorkflows", 1, &["product"]),
    ("endUserLicenseAgreements", 1, &["app"]),
    ("gameCenterAchievements", 2, &["gameCenterDetail"]),
    ("gameCenterActivities", 1, &["gameCenterDetail"]),
    ("gameCenterActivityLocalizations", 1, &["version"]),
    ("gameCenterActivityVersions", 1, &["activity"]),
    ("gameCenterChallengeLocalizations", 1, &["version"]),
    ("gameCenterChallengeVersions", 1, &["challenge"]),
    ("gameCenterChallenges", 1, &["gameCenterDetail"]),
    ("gameCenterDetails", 1, &["app"]),
    ("gameCenterLeaderboardSetLocalizations", 2, &["version"]),
    ("gameCenterLeaderboardSetVersions", 2, &["leaderboardSet"]),
    ("gameCenterLeaderboardSets", 2, &["gameCenterDetail"]),
    ("gameCenterLeaderboards", 2, &["gameCenterDetail"]),
    ("reviewSubmissions", 1, &["app"]),
    ("routingAppCoverages", 1, &["appStoreVersion"]),
    ("webhooks", 1, &["app"]),
];
/// Longest chain is attachment/screenshot -> set -> localization -> version -> app.
const MAX_LOOKUPS: usize = 6;
const MAX_RESOURCES: usize = 50;

fn undetermined(name: &str, reason: impl std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!(
        "{name} refused: {APPS} is set and {reason}. Nothing was sent for this call's target"
    )
}

fn resources(name: &str, args: &Value) -> Result<Option<BTreeSet<Resource>>> {
    if NO_APP.contains(&name) || PLANNED.contains(&name) {
        return Ok(None);
    }
    if BOUND.contains(&name) {
        // Without an explicit app these fall back to another selection.
        let apps = serde_json::json!({"app_id": args["app_id"], "app_ids": args["app_ids"]});
        return target::of_arguments(&apps).map(Some);
    }
    if BY_ARGUMENTS.contains(&name) {
        return target::of_arguments(args).map(Some);
    }
    if catalog::find(name).is_none() {
        bail!("this tool is not mapped to an app")
    }
    let target = target::of_catalogue_tool(name, args)?;
    if target.reference_data {
        return Ok(None);
    }
    Ok(Some(if target.scoped {
        target.resources
    } else {
        BTreeSet::new()
    }))
}

pub async fn check(
    config: &Config,
    client: Option<&ApiClient>,
    name: &str,
    args: &Value,
) -> Result<()> {
    let Some(allowed) = config.apps() else {
        return Ok(());
    };
    let Some(resources) = resources(name, args).map_err(|e| undetermined(name, e))? else {
        return Ok(());
    };
    if resources.is_empty() {
        let hint = if name == "list_apps" {
            r#"the call is not limited to listed apps; pass filter {"id": ["<app id>"]}"#
        } else {
            "the call names no app or resource of an app"
        };
        return Err(undetermined(name, hint));
    }
    if resources.len() > MAX_RESOURCES {
        return Err(undetermined(name, "the call names too many resources"));
    }
    // Decide from the arguments alone first, so a listed ID costs no request.
    let (direct, indirect): (Vec<_>, Vec<_>) =
        resources.into_iter().partition(|r| r.kind == "apps");
    if direct.iter().any(|app| !allowed.contains(&app.id)) {
        bail!("{name} refused: the app is not in {APPS}")
    }
    for resource in indirect {
        let app = owner(client, resource)
            .await
            .map_err(|e| undetermined(name, e))?;
        if !allowed.contains(&app) {
            bail!("{name} refused: the resource belongs to an app that is not in {APPS}")
        }
    }
    Ok(())
}

/// Follows parent relationships with GET requests until it reaches the app.
async fn owner(client: Option<&ApiClient>, mut resource: Resource) -> Result<String> {
    let first = resource.kind.clone();
    for _ in 0..MAX_LOOKUPS {
        if resource.kind == "apps" {
            return Ok(resource.id);
        }
        let (kind, version, parents) =
            PARENTS
                .iter()
                .find(|(kind, _, _)| *kind == resource.kind)
                .with_context(|| format!("Apple's API does not link {first} to an app"))?;
        let client = client.context("no public API key is configured to look up the app")?;
        let path = format!("/v{version}/{kind}/{}", resource_segment(&resource.id)?);
        let query = vec![("include".to_owned(), parents.join(","))];
        let failed = || format!("the app that owns this {first} resource could not be read");
        // Only the status matters here; the body may describe a foreign app.
        let body = client
            .request("GET", &path, query, None)
            .await
            .map_err(|_| anyhow::anyhow!(failed()))?;
        let data = &body["data"];
        if data["type"] != *kind || data["id"] != resource.id.as_str() {
            bail!(failed())
        }
        let mut found = parents.iter().filter_map(|parent| {
            let link = &data["relationships"][parent]["data"];
            Some(Resource {
                kind: link["type"].as_str()?.into(),
                id: link["id"].as_str()?.into(),
            })
        });
        resource = match (found.next(), found.next()) {
            (Some(parent), None) => parent,
            _ => bail!(failed()),
        };
    }
    bail!("the app that owns this {first} resource could not be read")
}
