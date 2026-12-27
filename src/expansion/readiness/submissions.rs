//! Open review submissions and the commerce versions attached to them.
use super::{Target, fetch, report::Check};
use crate::client::ApiClient;
use serde_json::Value;
use std::collections::BTreeSet;

const VERSION: &str = "appStoreVersions";
const COMMERCE: [&str; 3] = [
    "inAppPurchaseVersions",
    "subscriptionVersions",
    "subscriptionGroupVersions",
];
/// Every relationship an item can carry, with the resource type it links to.
/// All are requested, so an item without any of them was not read in full.
const ITEM_LINKS: [(&str, &str); 14] = [
    ("appStoreVersion", VERSION),
    (
        "appCustomProductPageVersion",
        "appCustomProductPageVersions",
    ),
    ("appStoreVersionExperiment", "appStoreVersionExperiments"),
    ("appStoreVersionExperimentV2", "appStoreVersionExperiments"),
    ("appEvent", "appEvents"),
    ("backgroundAssetVersion", "backgroundAssetVersions"),
    (
        "gameCenterAchievementVersion",
        "gameCenterAchievementVersions",
    ),
    ("gameCenterActivityVersion", "gameCenterActivityVersions"),
    ("gameCenterChallengeVersion", "gameCenterChallengeVersions"),
    (
        "gameCenterLeaderboardSetVersion",
        "gameCenterLeaderboardSetVersions",
    ),
    (
        "gameCenterLeaderboardVersion",
        "gameCenterLeaderboardVersions",
    ),
    ("inAppPurchaseVersion", COMMERCE[0]),
    ("subscriptionVersion", COMMERCE[1]),
    ("subscriptionGroupVersion", COMMERCE[2]),
];
const OPEN_STATES: &str =
    "READY_FOR_REVIEW,WAITING_FOR_REVIEW,IN_REVIEW,UNRESOLVED_ISSUES,CANCELING,COMPLETING";

/// Commerce versions, by resource type and ID, that ship with the target version.
#[derive(Default)]
pub struct Attached {
    versions: BTreeSet<(&'static str, String)>,
    /// Some submission or item could not be read, so the set may be incomplete.
    pub unreadable: bool,
}
impl Attached {
    pub fn contains(&self, kind: &'static str, id: &str) -> bool {
        self.versions.contains(&(kind, id.to_owned()))
    }
}

/// The readable contents of one submission.
#[derive(Default)]
struct Contents {
    app_versions: BTreeSet<String>,
    commerce: BTreeSet<(&'static str, String)>,
    /// Reasons why the contents may be incomplete.
    unreadable: Vec<String>,
}

/// The resource an item stands for; `None` when it is missing or ambiguous.
fn link(item: &Value) -> Option<(&'static str, &str)> {
    let mut found = None;
    for (name, kind) in ITEM_LINKS {
        match item["relationships"][name].get("data") {
            None | Some(Value::Null) => {}
            Some(data) => {
                let id = fetch::id_of(data, kind)?;
                // Both experiment links may name the same kind of content.
                if found.is_some_and(|(earlier, _)| earlier != kind) {
                    return None;
                }
                found = Some((kind, id));
            }
        }
    }
    found
}

async fn contents(client: &ApiClient, submission: &Value, commerce: &mut Check) -> Contents {
    let mut contents = Contents::default();
    let label = submission["id"].as_str().unwrap_or("?");
    let items = match fetch::child("/v1/reviewSubmissions", &submission["id"], "/items") {
        Ok(path) => {
            // App Store Connect rejects `include` containing both
            // `appStoreVersionExperiment` and `appStoreVersionExperimentV2` (HTTP 400).
            let include = ITEM_LINKS
                .into_iter()
                .map(|(name, _)| name)
                .filter(|name| *name != "appStoreVersionExperimentV2")
                .collect::<Vec<_>>()
                .join(",");
            fetch::list(client, &path, &[("include", &include)]).await
        }
        Err(reason) => Err(reason),
    };
    let items = match items {
        Ok(items) => items,
        Err(reason) => {
            contents.unreadable.push(reason);
            return contents;
        }
    };
    for item in &items {
        let state = match item["attributes"]["state"].as_str() {
            Some("REMOVED") => continue,
            Some(state @ ("READY_FOR_REVIEW" | "ACCEPTED" | "APPROVED" | "REJECTED")) => state,
            _ => {
                contents
                    .unreadable
                    .push(format!("submission {label}: an item state is not readable"));
                continue;
            }
        };
        let Some((kind, id)) = link(item) else {
            contents.unreadable.push(format!(
                "submission {label}: an item's content is not readable"
            ));
            continue;
        };
        if kind == VERSION {
            contents.app_versions.insert(id.to_owned());
        } else if COMMERCE.contains(&kind) {
            contents.commerce.insert((kind, id.to_owned()));
            if state == "REJECTED" {
                commerce.fail(format!("attached {kind} {id} is REJECTED"));
            }
        }
    }
    contents
}

/// Returns the open submission check and what is attached for the target
/// version. Unreadable submissions make `commerce` unknown as well.
pub async fn check(
    client: &ApiClient,
    target: &Target,
    platform: Option<&str>,
    commerce: &mut Check,
) -> (Check, Attached) {
    let mut check = Check::new(
        "open_submission",
        &[
            "list_review_submissions",
            "get_review_submission",
            "cancel_review_submission",
            "submit_review_submission",
        ],
    );
    let mut attached = Attached::default();
    let mut unreadable = Vec::new();
    let mut query = vec![
        ("filter[app]", target.app_id.as_str()),
        ("filter[state]", OPEN_STATES),
    ];
    if let Some(platform) = platform {
        query.push(("filter[platform]", platform));
    }
    let submissions = match fetch::list(client, "/v1/reviewSubmissions", &query).await {
        Ok(items) => items,
        Err(reason) => {
            unreadable.push(reason);
            Vec::new()
        }
    };
    // Drafts the target version could still be added to.
    let mut versionless = Vec::new();
    let mut holds_target = false;
    for submission in &submissions {
        let id = submission["id"].as_str().unwrap_or("?");
        let state = submission["attributes"]["state"].as_str();
        match state {
            Some("READY_FOR_REVIEW") => check.note(format!(
                "draft submission {id} exists: add to it with add_review_submission_item and submit_review_submission; submit_app_for_review would try to create another"
            )),
            Some("COMPLETE") => continue,
            Some(state) => check.fail(format!("submission {id} is {state}")),
            None => unreadable.push(format!("submission {id} state is not readable")),
        }
        let contents = contents(client, submission, commerce).await;
        let draft = state == Some("READY_FOR_REVIEW");
        let other = contents
            .app_versions
            .iter()
            .any(|v| *v != target.version_id);
        if draft && other {
            check.fail(format!("draft submission {id} holds a different version"));
        }
        let complete = contents.unreadable.is_empty();
        unreadable.extend(contents.unreadable);
        if other {
            continue;
        }
        if !contents.app_versions.is_empty() {
            // A submission being cancelled or completed no longer takes items along.
            if matches!(
                state,
                Some("READY_FOR_REVIEW" | "WAITING_FOR_REVIEW" | "IN_REVIEW" | "UNRESOLVED_ISSUES")
            ) {
                holds_target = true;
                attached.versions.extend(contents.commerce);
            }
        } else if draft && complete {
            // Without a known platform the draft may belong to another one.
            let same_platform = platform.is_some()
                && submission["attributes"]["platform"]
                    .as_str()
                    .is_none_or(|p| Some(p) == platform);
            if same_platform {
                versionless.push(contents.commerce);
            }
        }
    }
    // The version joins such a draft only if it is not already in another
    // submission and there is a single candidate.
    if !holds_target && versionless.len() == 1 {
        attached.versions.extend(versionless.remove(0));
    }
    attached.unreadable = !unreadable.is_empty();
    for reason in unreadable {
        commerce.unknown(format!("attached items may be incomplete: {reason}"));
        check.unknown(reason);
    }
    (check, attached)
}
