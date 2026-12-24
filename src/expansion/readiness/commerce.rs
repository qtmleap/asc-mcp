//! In-app purchases and subscriptions to attach to the submission.
use super::{
    Target, fetch,
    report::Check,
    submissions::{self, Attached},
};
use crate::client::ApiClient;
use serde_json::Value;

/// How one kind of product is read and attached.
struct Kind {
    label: &'static str,
    prefix: &'static str,
    /// Resource type of the versions a review submission item links to.
    version: &'static str,
}
const PURCHASE: Kind = Kind {
    label: "in-app purchase",
    prefix: "/v2/inAppPurchases",
    version: "inAppPurchaseVersions",
};
const SUBSCRIPTION: Kind = Kind {
    label: "subscription",
    prefix: "/v1/subscriptions",
    version: "subscriptionVersions",
};

async fn subscriptions(client: &ApiClient, target: &Target) -> Result<Vec<Value>, String> {
    let path = format!("/v1/apps/{}/subscriptionGroups", target.app_segment);
    let mut all = Vec::new();
    for group in fetch::list(client, &path, &[]).await? {
        let path = fetch::child("/v1/subscriptionGroups", &group["id"], "/subscriptions")?;
        all.extend(fetch::list(client, &path, &[]).await?);
    }
    Ok(all)
}

/// A product ready for review must ship with a version the first time its kind
/// is submitted; afterwards attaching it is the caller's choice.
async fn products(
    client: &ApiClient,
    kind: &Kind,
    products: Vec<Value>,
    attached: &Attached,
    check: &mut Check,
) {
    // An unreadable state may hide an approved product, so it rules out the
    // first-submission failure too.
    let first_time = products.iter().all(|p| {
        !matches!(
            p["attributes"]["state"].as_str(),
            None | Some("APPROVED" | "REMOVED_FROM_SALE" | "DEVELOPER_REMOVED_FROM_SALE")
        )
    });
    let (kind, prefix, version_type) = (kind.label, kind.prefix, kind.version);
    for product in &products {
        let label = format!(
            "{kind} {}",
            product["attributes"]["productId"]
                .as_str()
                .unwrap_or("with no product ID")
        );
        let state = product["attributes"]["state"].as_str();
        match state {
            None => {
                check.unknown(format!("{label}: state is not readable"));
                continue;
            }
            Some("APPROVED" | "REMOVED_FROM_SALE" | "DEVELOPER_REMOVED_FROM_SALE") => continue,
            Some("WAITING_FOR_REVIEW" | "IN_REVIEW" | "PENDING_BINARY_APPROVAL") => continue,
            _ => {}
        }
        let versions = match fetch::child(prefix, &product["id"], "/versions") {
            Ok(path) => fetch::list(client, &path, &[]).await,
            Err(reason) => Err(reason),
        };
        let versions = match versions {
            Ok(versions) => versions,
            Err(reason) => {
                check.unknown(format!("{label}: {reason}"));
                continue;
            }
        };
        let ids: Option<Vec<&str>> = versions
            .iter()
            .map(|v| fetch::id_of(v, version_type))
            .collect();
        let Some(ids) = ids else {
            check.unknown(format!("{label}: a version is not readable"));
            continue;
        };
        let is_attached = ids.iter().any(|id| attached.contains(version_type, id));
        let state = state.unwrap_or_default();
        match (state, is_attached) {
            ("READY_TO_SUBMIT", true) => {}
            (_, true) => check.fail(format!("{label} is attached but {state}")),
            ("READY_TO_SUBMIT", false) => {
                if attached.unreadable {
                    check.unknown(format!("{label}: cannot tell whether it is attached"));
                } else if first_time {
                    check.fail(format!(
                        "{label} is ready but not attached to a submission for this version; the first {kind} must be submitted with a version"
                    ));
                } else {
                    check.unknown(format!(
                        "{label} is ready but not attached to a submission for this version; attach it or confirm it ships later"
                    ));
                }
            }
            (_, false) => check.note(format!("{label} is {state} and not attached")),
        }
    }
}

/// Returns the open submission check and the commerce check.
pub async fn check(client: &ApiClient, target: &Target, platform: Option<&str>) -> (Check, Check) {
    let mut commerce = Check::new(
        "commerce_items",
        &[
            "list_in_app_purchases",
            "list_subscriptions",
            "create_review_submission",
            "add_review_submission_item",
        ],
    );
    let (open, attached) = submissions::check(client, target, platform, &mut commerce).await;
    let path = format!("/v1/apps/{}/inAppPurchasesV2", target.app_segment);
    match fetch::list(client, &path, &[]).await {
        Ok(items) => products(client, &PURCHASE, items, &attached, &mut commerce).await,
        Err(reason) => commerce.unknown(reason),
    }
    match subscriptions(client, target).await {
        Ok(items) => products(client, &SUBSCRIPTION, items, &attached, &mut commerce).await,
        Err(reason) => commerce.unknown(reason),
    }
    (open, commerce)
}
