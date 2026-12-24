//! Exact requests of the tools whose Go recipes did not match Apple's document.
mod schema_common;

use asc_mcp::{
    api_tools::{build_request, call, prepare_request},
    catalog,
    client::ApiClient,
};
use schema_common::Spec;
use serde_json::{Value, json};

fn attributes(name: &str, args: Value) -> Value {
    prepare_request(name, &args).unwrap().body.unwrap()["data"]["attributes"].clone()
}
fn rejected(name: &str, args: Value) -> String {
    prepare_request(name, &args).unwrap_err().to_string()
}
fn without(mut args: Value, key: &str) -> Value {
    args.as_object_mut().unwrap().remove(key).expect("key");
    args
}

/// Guards the conformance tests: the validator must see the original defects.
#[test]
fn the_go_baseline_still_shows_the_defects() {
    let spec = Spec::load();
    for (name, args, wanted) in [
        (
            "create_win_back_offer",
            json!({"subscription_id":"s","reference_name":"r","offer_id":"o"}),
            "startDate is missing",
        ),
        (
            "create_app_availability",
            json!({"app_id":"1"}),
            "territoryAvailabilities.data is null",
        ),
        (
            "create_end_user_license_agreement",
            json!({"app_id":"1","agreement_text":"t"}),
            "territories.data is null",
        ),
        (
            "create_encryption_declaration",
            json!({"app_id":"1","uses_encryption":true}),
            "usesEncryption is unknown",
        ),
        (
            "update_sandbox_tester",
            json!({"tester_id":"1","interruptable":true}),
            "interruptable is unknown",
        ),
    ] {
        let request = build_request(name, &args).unwrap();
        let operation = spec.operation(&request.method, &request.path).unwrap();
        let errors = spec.check_body(operation, &request.body.unwrap());
        assert!(errors.iter().any(|e| e.contains(wanted)), "{errors:?}");
    }
}

#[test]
fn win_back_offer_sends_every_required_attribute() {
    let args = json!({
        "subscription_id":"s1","reference_name":"Return","offer_id":"ret1","duration":"ONE_MONTH",
        "offer_mode":"FREE_TRIAL","period_count":1,"priority":"HIGH","price_ids":["p1"],
        "start_date":"2027-01-01","customer_eligibility_paid_subscription_duration_in_months":3,
        "customer_eligibility_time_since_last_subscribed_in_months":{"minimum":2,"maximum":12}
    });
    let sent = attributes("create_win_back_offer", args.clone());
    assert_eq!(
        sent,
        json!({
            "referenceName":"Return","offerId":"ret1","duration":"ONE_MONTH","offerMode":"FREE_TRIAL",
            "periodCount":1,"priority":"HIGH","startDate":"2027-01-01",
            "customerEligibilityPaidSubscriptionDurationInMonths":3,
            "customerEligibilityTimeSinceLastSubscribedInMonths":{"minimum":2,"maximum":12}
        })
    );
    for key in args.as_object().unwrap().keys() {
        let text = rejected("create_win_back_offer", without(args.clone(), key));
        assert!(text.contains(key.as_str()), "{key}: {text}");
    }
    let mut bad = args.clone();
    bad["offer_mode"] = json!("FREE");
    assert!(rejected("create_win_back_offer", bad).contains("FREE_TRIAL"));
    let mut bad = args;
    bad["customer_eligibility_time_since_last_subscribed_in_months"] = json!({"min":2,"maximum":3});
    assert!(rejected("create_win_back_offer", bad).contains("\"minimum\""));
}

#[test]
fn promoted_purchase_targets_a_purchase_or_a_subscription() {
    let relationships = |args: Value| {
        prepare_request("create_promoted_purchase", &args)
            .unwrap()
            .body
            .unwrap()["data"]["relationships"]
            .clone()
    };
    let sent = relationships(json!({"app_id":"1","subscription_id":"s1"}));
    assert_eq!(
        sent["subscription"]["data"],
        json!({"type":"subscriptions","id":"s1"})
    );
    assert!(sent.get("inAppPurchaseV2").is_none());
    let sent = relationships(json!({"app_id":"1","in_app_purchase_id":"i1"}));
    assert_eq!(
        sent["inAppPurchaseV2"]["data"],
        json!({"type":"inAppPurchases","id":"i1"})
    );
    assert!(sent.get("subscription").is_none());
    for args in [
        json!({"app_id":"1"}),
        json!({"app_id":"1","subscription_id":"s1","in_app_purchase_id":"i1"}),
    ] {
        assert!(rejected("create_promoted_purchase", args).contains("exactly one"));
    }
}

#[test]
fn required_territories_are_never_null() {
    for (name, base) in [
        ("create_app_availability", json!({"app_id":"1"})),
        (
            "create_end_user_license_agreement",
            json!({"app_id":"1","agreement_text":"t"}),
        ),
    ] {
        for territories in [json!(null), json!([])] {
            let mut args = base.clone();
            args["territory_ids"] = territories;
            assert!(rejected(name, args).contains("territory_ids"));
        }
        assert!(rejected(name, base.clone()).contains("territory_ids"));
        let mut args = base;
        args["territory_ids"] = json!(["JPN"]);
        assert!(prepare_request(name, &args).is_ok());
    }
}

#[test]
fn explicit_false_is_sent() {
    let args = json!({
        "app_id":"1","app_description":"HTTPS only","available_on_french_store":false,
        "contains_proprietary_cryptography":false,"contains_third_party_cryptography":false
    });
    assert_eq!(
        attributes("create_encryption_declaration", args.clone()),
        json!({
            "appDescription":"HTTPS only","availableOnFrenchStore":false,
            "containsProprietaryCryptography":false,"containsThirdPartyCryptography":false
        })
    );
    let mut old = args;
    old["uses_encryption"] = json!(true);
    assert!(rejected("create_encryption_declaration", old).contains("usesNonExemptEncryption"));
    let args = json!({"email":"a@example.com","first_name":"A","last_name":"B",
        "roles":["DEVELOPER"],"all_apps_visible":false});
    assert_eq!(
        attributes("create_user_invitation", args)["allAppsVisible"],
        false
    );
    let args = json!({"app_id":"1","name":"Coins","product_id":"coins","iap_type":"CONSUMABLE",
        "family_sharable":false});
    assert_eq!(
        attributes("create_in_app_purchase", args)["familySharable"],
        false
    );
    let args = json!({"tester_id":"1","interruptable":false});
    assert_eq!(
        attributes("update_sandbox_tester", args),
        json!({"interruptPurchases":false})
    );
}

#[test]
fn distribution_key_requires_the_public_key() {
    let name = "create_alternative_distribution_key";
    assert!(rejected(name, json!({"app_id":"1"})).contains("public_key"));
    let sent = attributes(name, json!({"app_id":"1","public_key":"PEM"}));
    assert_eq!(sent, json!({"publicKey":"PEM"}));
}

/// Every current Apple age rating attribute has an argument that is sent.
#[test]
fn age_rating_covers_every_apple_attribute() {
    let spec: Value =
        serde_json::from_str(include_str!("../doc/references/apple-asc/openapi.oas.json")).unwrap();
    let apple = spec["components"]["schemas"]["AgeRatingDeclarationUpdateRequest"]["properties"]["data"]
        ["properties"]["attributes"]["properties"]
        .as_object()
        .unwrap();
    let snake = |name: &str| {
        name.chars().fold(String::new(), |mut out, c| {
            if c.is_ascii_uppercase() {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
            out
        })
    };
    let tool = catalog::find("update_age_rating_declaration").unwrap();
    let newer = catalog::AGE_RATING_NEWER.iter().map(|(_, apple)| *apple);
    let current = apple
        .iter()
        .filter(|(_, property)| property["deprecated"] != true)
        .map(|(name, _)| name.as_str());
    let mut count = 0;
    for name in current.chain(newer) {
        let argument = snake(name);
        let property = &tool["inputSchema"]["properties"][&argument];
        assert!(property.is_object(), "{argument} is not advertised");
        let value = match property["type"].as_str().unwrap() {
            "boolean" => json!(false),
            _ if argument.ends_with("url") => json!("https://example.com/rating"),
            _ => property["enum"][0].clone(),
        };
        let mut args = json!({"declaration_id":"d1"});
        args[&argument] = value.clone();
        let sent = attributes("update_age_rating_declaration", args);
        assert_eq!(sent, json!({name: value}));
        count += 1;
    }
    assert!(count >= 30, "{count}");
    let old = json!({"declaration_id":"d1","seventeen_plus":true});
    assert!(rejected("update_age_rating_declaration", old).contains("age_rating_override_v2"));
}

#[tokio::test]
async fn app_store_versions_accept_filters_and_a_cursor() {
    let server = httpmock::MockServer::start_async().await;
    let first = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/v1/apps/1/appStoreVersions")
                .query_param("filter[platform]", "IOS")
                .query_param("fields[builds]", "version")
                .query_param("include", "build")
                .query_param("limit", "5");
            then.status(200).json_body(json!({"data":[]}));
        })
        .await;
    let next = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/v1/apps/1/appStoreVersions")
                .query_param("cursor", "next")
                .query_param_missing("limit");
            then.status(200).json_body(json!({"data":[]}));
        })
        .await;
    let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
    let name = "list_app_store_versions";
    let args = json!({"app_id":"1","filter":{"platform":["IOS"]},"fields":{"builds":["version"]},
        "include":["build"],"limit":5});
    call(&client, name, &args).await.unwrap();
    let cursor = format!(
        "{}/v1/apps/1/appStoreVersions?cursor=next",
        server.base_url()
    );
    call(&client, name, &json!({"app_id":"1","cursor":cursor}))
        .await
        .unwrap();
    first.assert_calls_async(1).await;
    next.assert_calls_async(1).await;
    let args = json!({"app_id":"1","filter":{"platform":["ANDROID"]}});
    assert!(rejected(name, args).contains("MAC_OS"));
}

#[test]
fn performance_metrics_send_only_filters() {
    let name = "list_perf_power_metrics";
    let args = json!({"app_id":"1","filter":{"metricType":["LAUNCH"]}});
    let request = prepare_request(name, &args).unwrap();
    assert_eq!(
        request.query,
        [("filter[metricType]".to_owned(), "LAUNCH".to_owned())]
    );
    assert!(rejected(name, json!({"app_id":"1","limit":5})).contains("unpaged"));
}
