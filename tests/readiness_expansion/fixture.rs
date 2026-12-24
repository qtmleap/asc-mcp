//! A submittable app as a map of GET path to (status, body).
use crate::{client::ApiClient, readiness};
use httpmock::{Method, MockServer};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const VERSION: &str = "/v1/appStoreVersions/v1";
pub const APP: &str = "/v1/apps/1";
pub const LOCALES: &str = "/v1/appStoreVersions/v1/appStoreVersionLocalizations";
pub const INFOS: &str = "/v1/apps/1/appInfos";
pub const INFO_LOCALES: &str = "/v1/appInfos/i1/appInfoLocalizations";
pub const HISTORY: &str = "/v1/apps/1/appStoreVersions";
pub const SETS: &str = "/v1/appStoreVersionLocalizations/l1/appScreenshotSets";
pub const IPHONE: &str = "/v1/appScreenshotSets/s1/appScreenshots";
pub const IPAD: &str = "/v1/appScreenshotSets/s2/appScreenshots";
pub const WATCH: &str = "/v1/appScreenshotSets/s3/appScreenshots";
pub const AGE: &str = "/v1/appInfos/i1/ageRatingDeclaration";
pub const SCHEDULE: &str = "/v1/apps/1/appPriceSchedule";
pub const PRICES: &str = "/v1/appPriceSchedules/p1/manualPrices";
pub const AVAILABILITY: &str = "/v1/apps/1/appAvailabilityV2";
pub const TERRITORIES: &str = "/v2/appAvailabilities/a1/territoryAvailabilities";
pub const SUBMISSIONS: &str = "/v1/reviewSubmissions";
pub const ITEMS: &str = "/v1/reviewSubmissions/r1/items";
pub const IAPS: &str = "/v1/apps/1/inAppPurchasesV2";
pub const IAP_VERSIONS: &str = "/v2/inAppPurchases/iap1/versions";
pub const GROUPS: &str = "/v1/apps/1/subscriptionGroups";
pub const DECLARATION: &str = "/v1/builds/b1/appEncryptionDeclaration";

pub type Fixture = BTreeMap<&'static str, (u16, Value)>;

pub fn resource(kind: &str, id: &str, attributes: Value) -> Value {
    json!({"type": kind, "id": id, "attributes": attributes})
}

fn age() -> Value {
    let mut all = serde_json::Map::new();
    for key in "advertising ageAssurance gambling healthOrWellnessTopics lootBox messagingAndChat \
        parentalControls unrestrictedWebAccess userGeneratedContent datingAndRelationships \
        sharedLocation socialMedia socialMediaAgeRestricted"
        .split_whitespace()
    {
        all.insert(key.into(), json!(false));
    }
    for key in "alcoholTobaccoOrDrugUseOrReferences contests gamblingSimulated gunsOrOtherWeapons \
        horrorOrFearThemes matureOrSuggestiveThemes medicalOrTreatmentInformation \
        profanityOrCrudeHumor sexualContentGraphicAndNudity sexualContentOrNudity \
        violenceCartoonOrFantasy violenceRealistic violenceRealisticProlongedGraphicOrSadistic"
        .split_whitespace()
    {
        all.insert(key.into(), json!("NONE"));
    }
    Value::Object(all)
}

pub fn passing() -> Fixture {
    let ok = |data: Value| (200, json!({"data": data}));
    let link = |kind: &str, id: &str| json!({"data": {"type": kind, "id": id}});
    let mut version = resource(
        "appStoreVersions",
        "v1",
        json!({"platform": "IOS", "versionString": "1.1",
            "appVersionState": "PREPARE_FOR_SUBMISSION", "copyright": "2026 Example"}),
    );
    version["relationships"] = json!({"app": link("apps", "1"), "build": link("builds", "b1"),
        "appStoreReviewDetail": link("appStoreReviewDetails", "d1")});
    let build = resource(
        "builds",
        "b1",
        json!({"version": "42", "processingState": "VALID", "expired": false,
            "usesNonExemptEncryption": false}),
    );
    let detail = resource(
        "appStoreReviewDetails",
        "d1",
        json!({"contactFirstName": "A", "contactLastName": "B", "contactPhone": "+1 555",
            "contactEmail": "review-sentinel@example.invalid", "demoAccountRequired": true,
            "demoAccountName": "demo", "demoAccountPassword": "password-sentinel", "notes": "n"}),
    );
    let mut info = resource("appInfos", "i1", json!({"state": "PREPARE_FOR_SUBMISSION"}));
    info["relationships"] = json!({"primaryCategory": link("appCategories", "GAMES")});
    let set = |id: &str, kind: &str| {
        resource(
            "appScreenshotSets",
            id,
            json!({"screenshotDisplayType": kind}),
        )
    };
    let shot = || {
        ok(json!([resource(
            "appScreenshots",
            "shot",
            json!({"assetDeliveryState": {"state": "COMPLETE"}})
        )]))
    };
    Fixture::from([
        (
            VERSION,
            (200, json!({"data": version, "included": [build, detail]})),
        ),
        (
            APP,
            ok(resource(
                "apps",
                "1",
                json!({"name": "Example", "bundleId": "invalid.example",
            "primaryLocale": "en-US", "contentRightsDeclaration": "DOES_NOT_USE_THIRD_PARTY_CONTENT"}),
            )),
        ),
        (
            LOCALES,
            ok(json!([resource(
                "appStoreVersionLocalizations",
                "l1",
                json!({"locale": "en-US",
            "description": "d", "keywords": "k", "supportUrl": "https://example.invalid",
            "whatsNew": "fixes"})
            )])),
        ),
        (INFOS, ok(json!([info]))),
        (
            INFO_LOCALES,
            ok(json!([resource(
                "appInfoLocalizations",
                "il1",
                json!({"locale": "en-US",
            "name": "Example", "privacyPolicyUrl": "https://example.invalid/privacy"})
            )])),
        ),
        (
            HISTORY,
            ok(json!([resource(
                "appStoreVersions",
                "v0",
                json!({"appVersionState": "READY_FOR_DISTRIBUTION"})
            )])),
        ),
        (
            SETS,
            ok(json!([
                set("s1", "APP_IPHONE_67"),
                set("s2", "APP_IPAD_PRO_3GEN_129"),
                set("s3", "APP_WATCH_ULTRA")
            ])),
        ),
        (IPHONE, shot()),
        (IPAD, shot()),
        (WATCH, shot()),
        (AGE, ok(resource("ageRatingDeclarations", "age1", age()))),
        (SCHEDULE, ok(resource("appPriceSchedules", "p1", json!({})))),
        (
            PRICES,
            ok(json!([resource(
                "appPrices",
                "price1",
                json!({"manual": true})
            )])),
        ),
        (
            AVAILABILITY,
            ok(resource("appAvailabilities", "a1", json!({}))),
        ),
        (
            TERRITORIES,
            ok(json!([resource(
                "territoryAvailabilities",
                "t1",
                json!({"available": true})
            )])),
        ),
        (SUBMISSIONS, ok(json!([]))),
        (IAPS, ok(json!([]))),
        (GROUPS, ok(json!([]))),
    ])
}

pub async fn serve(fixture: &Fixture) -> (MockServer, ApiClient) {
    let server = MockServer::start_async().await;
    for (path, (status, body)) in fixture {
        server
            .mock_async(|when, then| {
                when.method(Method::GET).path(*path);
                then.status(*status).json_body(body.clone());
            })
            .await;
    }
    let client = ApiClient::with_endpoint(&server.base_url()).unwrap();
    (server, client)
}

/// Run the check, asserting that nothing but GET reaches the server.
pub async fn run_with(fixture: &Fixture, args: Value) -> Value {
    let (server, client) = serve(fixture).await;
    let mut writes = Vec::new();
    for method in [Method::POST, Method::PATCH, Method::PUT, Method::DELETE] {
        writes.push(
            server
                .mock_async(|when, then| {
                    when.method(method);
                    then.status(500);
                })
                .await,
        );
    }
    let report = readiness::handle(&client, readiness::NAME, &args)
        .await
        .unwrap()
        .unwrap();
    for mock in writes {
        mock.assert_calls_async(0).await;
    }
    report
}

pub async fn run(fixture: &Fixture) -> Value {
    run_with(fixture, json!({"app_id": "1", "version_id": "v1"})).await
}

pub fn check<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("no check {id}"))
}
