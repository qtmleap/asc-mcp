//! Offline tests for `check_submission_readiness`.
use asc_mcp::{client, expansion::readiness};

#[path = "readiness_expansion/evidence.rs"]
mod evidence;
#[path = "readiness_expansion/fixture.rs"]
mod fixture;
#[path = "readiness_expansion/subscriptions.rs"]
mod subscriptions;

use fixture::*;
use serde_json::{Value, json};

#[tokio::test]
async fn submittable_app_passes_everything_but_app_privacy() {
    let mut report = run(&passing()).await;
    for item in report["checks"].as_array().unwrap() {
        let expected = if item["id"] == "app_privacy" {
            "unknown"
        } else {
            "pass"
        };
        assert_eq!(item["status"], expected, "{item}");
    }
    assert_eq!(report["status"], "unknown");
    assert_eq!(report["version"]["version_string"], "1.1");
    assert_eq!(report["app"]["bundle_id"], "invalid.example");
    assert_eq!(report["build"], json!({"id": "b1", "number": "42"}));
    assert!(!report.to_string().contains("sentinel"), "secrets leaked");

    let original = report.clone();
    for inconclusive in [
        json!({"app_id": "2", "published": true}),
        json!({"app_id": "1"}),
        json!({"app_id": "1", "published": true, "outcome_unknown": true}),
    ] {
        readiness::apply_app_privacy(&mut report, &inconclusive);
        assert_eq!(report, original);
    }
    readiness::apply_app_privacy(&mut report, &json!({"app_id": "1", "published": false}));
    assert_eq!(report["status"], "fail");
    readiness::apply_app_privacy(&mut report, &json!({"app_id": "1", "published": true}));
    assert_eq!(report["status"], "pass");
}

type Mutation = fn(&mut Fixture);

fn body<'a>(f: &'a mut Fixture, path: &str) -> &'a mut Value {
    &mut f.get_mut(path).unwrap().1
}
fn attr<'a>(f: &'a mut Fixture, path: &str, key: &str) -> &'a mut Value {
    let data = &mut body(f, path)["data"];
    let item = if data.is_array() { &mut data[0] } else { data };
    &mut item["attributes"][key]
}
fn included<'a>(f: &'a mut Fixture, index: usize, key: &str) -> &'a mut Value {
    &mut body(f, VERSION)["included"][index]["attributes"][key]
}
fn product(f: &mut Fixture, states: &[&str]) {
    let items: Vec<Value> = states
        .iter()
        .enumerate()
        .map(|(i, state)| {
            resource(
                "inAppPurchases",
                &format!("iap{}", i + 1),
                json!({"productId": format!("coin{i}"), "state": state}),
            )
        })
        .collect();
    f.insert(IAPS, (200, json!({"data": items})));
    let versions = json!([resource("inAppPurchaseVersions", "iv1", json!({}))]);
    f.insert(IAP_VERSIONS, (200, json!({"data": versions})));
}
fn submission(f: &mut Fixture, state: &str, version: &str, purchase: Option<&str>) {
    let data = json!([resource("reviewSubmissions", "r1", json!({"state": state}))]);
    f.insert(SUBMISSIONS, (200, json!({"data": data})));
    let mut items = vec![json!({"type": "reviewSubmissionItems", "id": "x",
        "attributes": {"state": "READY_FOR_REVIEW"},
        "relationships": {"appStoreVersion": {"data": {"type": "appStoreVersions", "id": version}}}})];
    if let Some(id) = purchase {
        items.push(json!({"type": "reviewSubmissionItems", "id": "y",
            "attributes": {"state": "READY_FOR_REVIEW"},
            "relationships": {"inAppPurchaseVersion": {"data": {"type": "inAppPurchaseVersions", "id": id}}}}));
    }
    f.insert(ITEMS, (200, json!({"data": items})));
}

#[tokio::test]
async fn every_failure_is_reported_with_a_fixing_tool() {
    let cases: Vec<(&str, Mutation)> = vec![
        ("version_state", |f| {
            *attr(f, VERSION, "appVersionState") = json!("IN_REVIEW")
        }),
        ("copyright", |f| {
            *attr(f, VERSION, "copyright") = Value::Null
        }),
        ("build", |f| {
            body(f, VERSION)["data"]["relationships"]["build"]["data"] = Value::Null
        }),
        ("build", |f| {
            *included(f, 0, "processingState") = json!("PROCESSING")
        }),
        ("build", |f| *included(f, 0, "expired") = json!(true)),
        ("export_compliance", |f| {
            *included(f, 0, "usesNonExemptEncryption") = Value::Null
        }),
        ("export_compliance", |f| {
            *included(f, 0, "usesNonExemptEncryption") = json!(true)
        }),
        ("export_compliance", |f| {
            *included(f, 0, "usesNonExemptEncryption") = json!(true);
            let data = resource(
                "appEncryptionDeclarations",
                "e",
                json!({"appEncryptionDeclarationState": "REJECTED"}),
            );
            f.insert(DECLARATION, (200, json!({"data": data})));
        }),
        ("localizations", |f| {
            *attr(f, LOCALES, "description") = json!("")
        }),
        ("localizations", |f| {
            *attr(f, LOCALES, "whatsNew") = Value::Null
        }),
        ("localizations", |f| {
            *attr(f, LOCALES, "locale") = json!("ja")
        }),
        ("localizations", |f| {
            *attr(f, INFO_LOCALES, "name") = Value::Null
        }),
        ("text_limits", |f| {
            *attr(f, LOCALES, "keywords") = json!("k".repeat(101))
        }),
        ("text_limits", |f| {
            *attr(f, INFO_LOCALES, "subtitle") = json!("あ".repeat(31))
        }),
        ("text_limits", |f| {
            *included(f, 1, "notes") = json!("n".repeat(4001))
        }),
        ("screenshots", |f| body(f, IPHONE)["data"] = json!([])),
        ("screenshots", |f| {
            *attr(f, IPAD, "assetDeliveryState") = json!({"state": "FAILED"})
        }),
        ("screenshots", |f| body(f, SETS)["data"] = json!([])),
        ("review_details", |f| {
            body(f, VERSION)["data"]["relationships"]["appStoreReviewDetail"]["data"] = Value::Null
        }),
        ("review_details", |f| {
            *included(f, 1, "contactPhone") = json!(" ")
        }),
        ("review_details", |f| {
            *included(f, 1, "demoAccountPassword") = Value::Null
        }),
        ("age_rating", |f| *attr(f, AGE, "lootBox") = Value::Null),
        ("categories", |f| {
            body(f, INFOS)["data"][0]["relationships"]["primaryCategory"]["data"] = Value::Null
        }),
        ("content_rights", |f| {
            *attr(f, APP, "contentRightsDeclaration") = Value::Null
        }),
        ("price", |f| {
            *f.get_mut(SCHEDULE).unwrap() = (404, json!({}))
        }),
        ("price", |f| body(f, PRICES)["data"] = json!([])),
        ("availability", |f| {
            *f.get_mut(AVAILABILITY).unwrap() = (404, json!({}))
        }),
        ("availability", |f| {
            *attr(f, TERRITORIES, "available") = json!(false)
        }),
        ("privacy_policy_url", |f| {
            *attr(f, INFO_LOCALES, "privacyPolicyUrl") = Value::Null
        }),
        ("privacy_policy_url", |f| {
            *attr(f, INFO_LOCALES, "privacyPolicyUrl") = json!("soon")
        }),
        ("commerce_items", |f| product(f, &["READY_TO_SUBMIT"])),
        ("commerce_items", |f| {
            product(f, &["MISSING_METADATA"]);
            submission(f, "READY_FOR_REVIEW", "v1", Some("iv1"));
        }),
        ("open_submission", |f| {
            submission(f, "WAITING_FOR_REVIEW", "v1", None)
        }),
        ("open_submission", |f| {
            submission(f, "UNRESOLVED_ISSUES", "v1", None)
        }),
        ("open_submission", |f| {
            submission(f, "READY_FOR_REVIEW", "other", None)
        }),
    ];
    for (index, (id, mutate)) in cases.into_iter().enumerate() {
        let mut fixture = passing();
        mutate(&mut fixture);
        let report = run(&fixture).await;
        let item = check(&report, id);
        assert_eq!(item["status"], "fail", "case {index}: {item}");
        assert!(!item["fix_tools"].as_array().unwrap().is_empty());
        assert_eq!(report["status"], "fail");
    }
}

#[tokio::test]
async fn an_unreadable_resource_is_unknown_and_never_passes() {
    let cases: [(&str, &[&str]); 17] = [
        (
            APP,
            &[
                "content_rights",
                "localizations",
                "privacy_policy_url",
                "screenshots",
            ],
        ),
        (LOCALES, &["localizations", "text_limits", "screenshots"]),
        (
            INFOS,
            &[
                "localizations",
                "text_limits",
                "privacy_policy_url",
                "age_rating",
                "categories",
            ],
        ),
        (
            INFO_LOCALES,
            &["localizations", "text_limits", "privacy_policy_url"],
        ),
        (SETS, &["screenshots"]),
        (IPHONE, &["screenshots"]),
        (IPAD, &["screenshots"]),
        (WATCH, &["screenshots"]),
        (AGE, &["age_rating"]),
        (SCHEDULE, &["price"]),
        (PRICES, &["price"]),
        (AVAILABILITY, &["availability"]),
        (TERRITORIES, &["availability"]),
        (SUBMISSIONS, &["open_submission", "commerce_items"]),
        (IAPS, &["commerce_items"]),
        (GROUPS, &["commerce_items"]),
        (DECLARATION, &["export_compliance"]),
    ];
    for (path, checks) in cases {
        let mut fixture = passing();
        if path == DECLARATION {
            *included(&mut fixture, 0, "usesNonExemptEncryption") = json!(true);
        }
        fixture.insert(
            path,
            (403, json!({"errors": [{"code": "FORBIDDEN_ERROR"}]})),
        );
        let report = run(&fixture).await;
        for id in checks {
            assert_eq!(check(&report, id)["status"], "unknown", "{path} {id}");
        }
    }
    // whatsNew cannot be judged without the version history.
    let mut fixture = passing();
    fixture.insert(HISTORY, (403, json!({})));
    *attr(&mut fixture, LOCALES, "whatsNew") = Value::Null;
    assert_eq!(
        check(&run(&fixture).await, "localizations")["status"],
        "unknown"
    );
    // A response that omits attributes or relationships is not a pass either.
    let mut fixture = passing();
    body(&mut fixture, VERSION)["data"]["relationships"] = json!({});
    body(&mut fixture, VERSION)["included"] = json!([]);
    let report = run(&fixture).await;
    for id in [
        "version_state",
        "build",
        "export_compliance",
        "review_details",
        "text_limits",
    ] {
        assert_eq!(check(&report, id)["status"], "unknown", "{id}");
    }
}

#[tokio::test]
async fn iphone_duo_screenshots_are_optional_and_do_not_replace_the_required_set() {
    // The Apple Watch set becomes a Duo set; the watch is declared unsupported.
    let args = json!({"app_id": "1", "version_id": "v1", "supports_apple_watch": false});
    let mut fixture = passing();
    body(&mut fixture, SETS)["data"][2]["attributes"]["screenshotDisplayType"] =
        json!("APP_IPHONE_DUO");
    let report = run_with(&fixture, args).await;
    assert_eq!(check(&report, "screenshots")["status"], "pass");

    let mut fixture = passing();
    body(&mut fixture, SETS)["data"][0]["attributes"]["screenshotDisplayType"] =
        json!("APP_IPHONE_DUO");
    let report = run(&fixture).await;
    assert_eq!(check(&report, "screenshots")["status"], "fail");
}

#[tokio::test]
async fn optional_rules_drafts_and_later_products() {
    let mut fixture = passing();
    body(&mut fixture, SETS)["data"]
        .as_array_mut()
        .unwrap()
        .truncate(1);
    assert_eq!(
        check(&run(&fixture).await, "screenshots")["status"],
        "unknown"
    );
    let args = |ipad: bool, watch: bool| json!({"app_id": "1", "version_id": "v1", "supports_ipad": ipad, "supports_apple_watch": watch});
    let report = run_with(&fixture, args(false, false)).await;
    assert_eq!(check(&report, "screenshots")["status"], "pass");
    let report = run_with(&fixture, args(true, false)).await;
    assert_eq!(check(&report, "screenshots")["status"], "fail");

    let mut fixture = passing();
    product(&mut fixture, &["READY_TO_SUBMIT", "APPROVED"]);
    assert_eq!(
        check(&run(&fixture).await, "commerce_items")["status"],
        "unknown"
    );
    submission(&mut fixture, "READY_FOR_REVIEW", "v1", Some("iv1"));
    let report = run(&fixture).await;
    assert_eq!(check(&report, "commerce_items")["status"], "pass");
    let draft = check(&report, "open_submission");
    assert_eq!(draft["status"], "pass");
    assert!(draft["notes"][0].as_str().unwrap().contains("r1"));
}

#[tokio::test]
async fn follows_pagination_before_deciding() {
    let mut fixture = passing();
    let (server, client) = {
        fixture.remove(TERRITORIES);
        serve(&fixture).await
    };
    let next = format!("{}/v2/more", server.base_url());
    let none = resource("territoryAvailabilities", "t1", json!({"available": false}));
    let some = resource("territoryAvailabilities", "t2", json!({"available": true}));
    server
        .mock_async(|when, then| {
            when.path(TERRITORIES);
            then.json_body(json!({"data": [none], "links": {"next": next}}));
        })
        .await;
    let second = server
        .mock_async(|when, then| {
            when.path("/v2/more");
            then.json_body(json!({"data": [some]}));
        })
        .await;
    let args = json!({"app_id": "1", "version_id": "v1"});
    let report = readiness::handle(&client, readiness::NAME, &args)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(check(&report, "availability")["status"], "pass");
    second.assert_async().await;
}

#[tokio::test]
async fn rejects_bad_arguments_and_foreign_versions() {
    let (server, client) = serve(&passing()).await;
    for args in [
        json!({"app_id": "1"}),
        json!({"app_id": "1", "version_id": "../v1"}),
        json!({"app_id": "1", "version_id": "v1", "extra": true}),
        json!({"app_id": "1", "version_id": "v1", "supports_ipad": "yes"}),
    ] {
        assert!(
            readiness::handle(&client, readiness::NAME, &args)
                .await
                .is_err(),
            "{args}"
        );
    }
    let other = readiness::handle(&client, "list_apps", &json!({}))
        .await
        .unwrap();
    assert!(other.is_none());
    let foreign = json!({"app_id": "2", "version_id": "v1"});
    let error = readiness::handle(&client, readiness::NAME, &foreign)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("does not belong"));
    drop(server);

    let tool = &readiness::tools()[0];
    assert_eq!(tool["name"], readiness::NAME);
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    assert_eq!(tool["annotations"]["destructiveHint"], false);
}
