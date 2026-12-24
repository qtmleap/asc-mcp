//! Subscriptions attach through their own version type.
use crate::{body, fixture::*, submission};
use serde_json::json;

const MEMBERS: &str = "/v1/subscriptionGroups/g1/subscriptions";
const VERSIONS: &str = "/v1/subscriptions/sub1/versions";

fn ready_subscription() -> Fixture {
    let mut f = passing();
    let list =
        |kind: &str, id: &str, attributes| (200, json!({"data": [resource(kind, id, attributes)]}));
    f.insert(GROUPS, list("subscriptionGroups", "g1", json!({})));
    let attributes = json!({"productId": "monthly", "state": "READY_TO_SUBMIT"});
    f.insert(MEMBERS, list("subscriptions", "sub1", attributes));
    f.insert(VERSIONS, list("subscriptionVersions", "sv1", json!({})));
    // The helper links sv1 as an in-app purchase version.
    submission(&mut f, "READY_FOR_REVIEW", "v1", Some("sv1"));
    f
}

#[tokio::test]
async fn subscription_needs_a_subscription_version_link() {
    let mut fixture = ready_subscription();
    let report = run(&fixture).await;
    assert_eq!(check(&report, "commerce_items")["status"], "fail");

    let link = json!({"data": {"type": "subscriptionVersions", "id": "sv1"}});
    body(&mut fixture, ITEMS)["data"][1]["relationships"] = json!({"subscriptionVersion": link});
    let report = run(&fixture).await;
    assert_eq!(check(&report, "commerce_items")["status"], "pass");

    // An item stands for one thing; two kinds of content are not interpretable.
    let purchase = json!({"data": {"type": "inAppPurchaseVersions", "id": "iv1"}});
    body(&mut fixture, ITEMS)["data"][1]["relationships"]["inAppPurchaseVersion"] = purchase;
    let report = run(&fixture).await;
    for id in ["open_submission", "commerce_items"] {
        assert_eq!(check(&report, id)["status"], "unknown", "{id}");
    }

    fixture.insert(MEMBERS, (403, json!({})));
    let report = run(&fixture).await;
    assert_eq!(check(&report, "commerce_items")["status"], "unknown");
}
