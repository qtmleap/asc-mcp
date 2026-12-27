//! Missing or malformed evidence must never read as a pass.
use crate::{Mutation, attr, body, fixture::*, included, product, submission};
use serde_json::{Value, json};

/// Asserts the status of each named check after one mutation.
async fn expect(name: &str, mutate: Mutation, expected: &[(&str, &str)]) {
    let mut fixture = passing();
    mutate(&mut fixture);
    let report = run(&fixture).await;
    for (id, status) in expected {
        let item = check(&report, id);
        assert_eq!(item["status"], *status, "{name}: {item}");
    }
}

/// One ready purchase, one approved, and a draft for v1 with the ready one.
fn attached(f: &mut Fixture) {
    product(f, &["READY_TO_SUBMIT", "APPROVED"]);
    submission(f, "READY_FOR_REVIEW", "v1", Some("iv1"));
}

#[tokio::test]
async fn unreadable_submissions_make_both_checks_unknown() {
    const BOTH: &[(&str, &str)] = &[
        ("open_submission", "unknown"),
        ("commerce_items", "unknown"),
    ];
    let cases: [(&str, Mutation); 11] = [
        ("submissions refused", |f| {
            f.insert(SUBMISSIONS, (403, json!({})));
        }),
        ("null submission", |f| {
            body(f, SUBMISSIONS)["data"] = json!([null])
        }),
        ("items refused", |f| {
            submission(f, "READY_FOR_REVIEW", "v1", None);
            f.insert(ITEMS, (403, json!({})));
        }),
        ("no submission state", |f| {
            submission(f, "READY_FOR_REVIEW", "v1", None);
            *attr(f, SUBMISSIONS, "state") = Value::Null;
        }),
        ("no item state", |f| {
            attached(f);
            body(f, ITEMS)["data"][1]["attributes"] = json!({});
        }),
        ("no item relationships", |f| {
            submission(f, "READY_FOR_REVIEW", "v1", None);
            body(f, ITEMS)["data"][0]
                .as_object_mut()
                .unwrap()
                .remove("relationships");
        }),
        ("relationships without data", |f| {
            submission(f, "READY_FOR_REVIEW", "v1", None);
            body(f, ITEMS)["data"][0]["relationships"] =
                json!({"appStoreVersion": {"links": {}}, "inAppPurchaseVersion": {"data": null}});
        }),
        ("null item", |f| {
            submission(f, "READY_FOR_REVIEW", "v1", None);
            body(f, ITEMS)["data"] = json!([null]);
        }),
        ("wrong linked type", |f| {
            attached(f);
            body(f, ITEMS)["data"][1]["relationships"]["inAppPurchaseVersion"]["data"]["type"] =
                json!("subscriptionVersions");
        }),
        ("link without ID", |f| {
            attached(f);
            body(f, ITEMS)["data"][1]["relationships"]["inAppPurchaseVersion"]["data"] =
                json!({"type": "inAppPurchaseVersions"});
        }),
        ("unattached first purchase, items refused", |f| {
            product(f, &["READY_TO_SUBMIT"]);
            submission(f, "READY_FOR_REVIEW", "v1", None);
            f.insert(ITEMS, (403, json!({})));
        }),
    ];
    for (name, mutate) in cases {
        expect(name, mutate, BOTH).await;
    }
}

#[tokio::test]
async fn attachment_needs_the_same_type_and_a_submission_for_the_version() {
    expect("baseline", attached, &[("commerce_items", "pass")]).await;
    // A subscription version that happens to share the ID.
    expect(
        "other type",
        |f| {
            product(f, &["READY_TO_SUBMIT"]);
            submission(f, "READY_FOR_REVIEW", "v1", Some("iv1"));
            body(f, ITEMS)["data"][1]["relationships"] = json!({"subscriptionVersion":
                {"data": {"type": "subscriptionVersions", "id": "iv1"}}});
        },
        &[("open_submission", "pass"), ("commerce_items", "fail")],
    )
    .await;
    expect(
        "draft for another version",
        |f| {
            product(f, &["READY_TO_SUBMIT"]);
            submission(f, "READY_FOR_REVIEW", "other", Some("iv1"));
        },
        &[("open_submission", "fail"), ("commerce_items", "fail")],
    )
    .await;
    // Order of items must not matter.
    expect(
        "draft for another version, purchase first",
        |f| {
            product(f, &["READY_TO_SUBMIT"]);
            submission(f, "READY_FOR_REVIEW", "other", Some("iv1"));
            body(f, ITEMS)["data"].as_array_mut().unwrap().reverse();
        },
        &[("open_submission", "fail"), ("commerce_items", "fail")],
    )
    .await;
    expect(
        "submission being cancelled",
        |f| {
            product(f, &["READY_TO_SUBMIT"]);
            submission(f, "CANCELING", "v1", Some("iv1"));
        },
        &[("open_submission", "fail"), ("commerce_items", "fail")],
    )
    .await;
    // The version can still join a draft that has none, on its own platform.
    let versionless: Mutation = |f| {
        product(f, &["READY_TO_SUBMIT"]);
        submission(f, "READY_FOR_REVIEW", "v1", Some("iv1"));
        body(f, ITEMS)["data"].as_array_mut().unwrap().remove(0);
    };
    expect("versionless", versionless, &[("commerce_items", "pass")]).await;
    let mut fixture = passing();
    versionless(&mut fixture);
    *attr(&mut fixture, SUBMISSIONS, "platform") = json!("MAC_OS");
    assert_eq!(
        check(&run(&fixture).await, "commerce_items")["status"],
        "fail"
    );
    // An item removed from the draft is no longer attached.
    expect(
        "removed item",
        |f| {
            product(f, &["READY_TO_SUBMIT"]);
            submission(f, "READY_FOR_REVIEW", "v1", Some("iv1"));
            body(f, ITEMS)["data"][1]["attributes"]["state"] = json!("REMOVED");
        },
        &[("open_submission", "pass"), ("commerce_items", "fail")],
    )
    .await;
    // Other content is recognized without being commerce.
    expect(
        "app event",
        |f| {
            submission(f, "READY_FOR_REVIEW", "v1", Some("iv1"));
            body(f, ITEMS)["data"][1]["relationships"] =
                json!({"appEvent": {"data": {"type": "appEvents", "id": "e1"}}});
        },
        &[("open_submission", "pass"), ("commerce_items", "pass")],
    )
    .await;
}

#[tokio::test]
async fn unreadable_products_and_versions_are_unknown() {
    let cases: [(&str, Mutation); 3] = [
        ("null product version", |f| {
            attached(f);
            body(f, IAP_VERSIONS)["data"] = json!([null]);
        }),
        ("wrong product version type", |f| {
            attached(f);
            body(f, IAP_VERSIONS)["data"][0]["type"] = json!("subscriptionVersions");
        }),
        // The unreadable product may be an approved one.
        ("product without state", |f| {
            product(f, &["READY_TO_SUBMIT", "APPROVED"]);
            body(f, IAPS)["data"][1]["attributes"] = json!({});
        }),
    ];
    for (name, mutate) in cases {
        expect(name, mutate, &[("commerce_items", "unknown")]).await;
    }
}

#[tokio::test]
async fn whats_new_needs_a_readable_version_history() {
    let cases: [(&str, Mutation, &str); 5] = [
        (
            "no state",
            |f| body(f, HISTORY)["data"][0]["attributes"] = json!({}),
            "unknown",
        ),
        (
            "null version",
            |f| body(f, HISTORY)["data"] = json!([null]),
            "unknown",
        ),
        // One known release settles it, whatever else is unreadable.
        (
            "release beside an unreadable version",
            |f| {
                body(f, HISTORY)["data"]
                    .as_array_mut()
                    .unwrap()
                    .insert(0, json!({"type": "appStoreVersions", "id": "v9"}))
            },
            "fail",
        ),
        (
            "never released",
            |f| *attr(f, HISTORY, "appVersionState") = json!("DEVELOPER_REJECTED"),
            "pass",
        ),
        (
            "only the target",
            |f| body(f, HISTORY)["data"] = json!([{"type": "appStoreVersions", "id": "v1"}]),
            "pass",
        ),
    ];
    for (name, mutate, status) in cases {
        let mut fixture = passing();
        mutate(&mut fixture);
        // With text present the history does not matter.
        let report = run(&fixture).await;
        assert_eq!(check(&report, "localizations")["status"], "pass", "{name}");
        *attr(&mut fixture, LOCALES, "whatsNew") = json!("");
        let report = run(&fixture).await;
        assert_eq!(check(&report, "localizations")["status"], status, "{name}");
    }
}

#[tokio::test]
async fn malformed_text_is_unknown() {
    let cases: [(&str, Mutation, &[&str]); 8] = [
        (
            "keywords",
            |f| *attr(f, LOCALES, "keywords") = json!(5),
            &["text_limits", "localizations"],
        ),
        (
            "promotional text",
            |f| *attr(f, LOCALES, "promotionalText") = json!(["x"]),
            &["text_limits"],
        ),
        (
            "release notes",
            |f| *attr(f, LOCALES, "whatsNew") = json!({}),
            &["text_limits", "localizations"],
        ),
        (
            "subtitle",
            |f| *attr(f, INFO_LOCALES, "subtitle") = json!(false),
            &["text_limits"],
        ),
        (
            "privacy URL",
            |f| *attr(f, INFO_LOCALES, "privacyPolicyUrl") = json!(1),
            &["privacy_policy_url"],
        ),
        (
            "locale",
            |f| *attr(f, LOCALES, "locale") = Value::Null,
            &["text_limits", "localizations"],
        ),
        (
            "review notes",
            |f| *included(f, 1, "notes") = json!(7),
            &["text_limits"],
        ),
        (
            "review detail attributes",
            |f| {
                body(f, VERSION)["included"][1]
                    .as_object_mut()
                    .unwrap()
                    .remove("attributes");
            },
            &["text_limits", "review_details"],
        ),
    ];
    for (name, mutate, checks) in cases {
        for id in checks {
            expect(name, mutate, &[(id, "unknown")]).await;
        }
    }
}

#[tokio::test]
async fn price_needs_a_readable_price_in_effect() {
    let price = |start: Value, end: Value| {
        resource(
            "appPrices",
            "p",
            json!({"manual": true, "startDate": start, "endDate": end}),
        )
    };
    let day = |offset: i64| {
        let date = chrono::Utc::now().date_naive() + chrono::Duration::days(offset);
        json!(date.to_string())
    };
    let expired = || price(Value::Null, json!("2000-01-01"));
    let future = || price(json!("2999-01-01"), Value::Null);
    let open = || price(Value::Null, Value::Null);
    let cases = [
        ("null", json!([null]), "unknown"),
        (
            "no attributes",
            json!([{"type": "appPrices", "id": "p"}]),
            "unknown",
        ),
        (
            "other type",
            json!([resource("apps", "p", json!({}))]),
            "unknown",
        ),
        (
            "bad date",
            json!([price(json!("soon"), Value::Null)]),
            "unknown",
        ),
        (
            "bad date type",
            json!([price(Value::Null, json!(5))]),
            "unknown",
        ),
        (
            "reversed",
            json!([price(json!("2999-01-01"), json!("2000-01-01"))]),
            "unknown",
        ),
        (
            "null beside a valid price",
            json!([open(), null]),
            "unknown",
        ),
        ("expired", json!([expired()]), "fail"),
        ("future", json!([future()]), "fail"),
        ("gap", json!([expired(), future()]), "fail"),
        ("open", json!([open()]), "pass"),
        (
            "covering",
            json!([price(json!("2000-01-01"), json!("2999-01-01"))]),
            "pass",
        ),
        (
            "successor",
            json!([expired(), price(json!("2000-01-01"), Value::Null)]),
            "pass",
        ),
        (
            "changes around now",
            json!([price(Value::Null, day(-2)), price(day(-2), day(3))]),
            "pass",
        ),
    ];
    for (name, prices, status) in cases {
        let mut fixture = passing();
        body(&mut fixture, PRICES)["data"] = prices;
        let report = run(&fixture).await;
        assert_eq!(check(&report, "price")["status"], status, "{name}");
    }
}

#[tokio::test]
async fn malformed_pages_fail_closed() {
    for links in [
        json!({"next": 5}),
        json!({"next": ""}),
        json!({"next": {"href": "/v2/more"}}),
        json!({"next": false}),
        json!("next"),
    ] {
        let mut fixture = passing();
        for path in [TERRITORIES, PRICES, SUBMISSIONS] {
            body(&mut fixture, path)["links"] = links.clone();
        }
        let report = run(&fixture).await;
        for id in ["availability", "price", "open_submission", "commerce_items"] {
            assert_eq!(check(&report, id)["status"], "unknown", "{links} {id}");
        }
    }
    for links in [json!(null), json!({}), json!({"self": "x", "next": null})] {
        let mut fixture = passing();
        body(&mut fixture, TERRITORIES)["links"] = links;
        let report = run(&fixture).await;
        assert_eq!(check(&report, "availability")["status"], "pass");
    }
    for page in [json!([]), json!("text"), json!({})] {
        let mut fixture = passing();
        fixture.insert(TERRITORIES, (200, page));
        let report = run(&fixture).await;
        assert_eq!(check(&report, "availability")["status"], "unknown");
    }
}
