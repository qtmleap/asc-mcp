#![allow(dead_code)]
//! Shared App Store Connect fixture for the preview tests.
use asc_mcp::{client::ApiClient, protocol::Server};
use httpmock::{
    Method::{GET, PATCH, POST},
    MockServer,
};
use serde_json::{Value, json};

pub struct Host {
    pub mock: MockServer,
    pub server: Server,
}

pub async fn host() -> Host {
    let mock = MockServer::start_async().await;
    let server = Server {
        api: Some(ApiClient::with_endpoint(&mock.base_url()).unwrap()),
        reviewer: None,
        developer: None,
    };
    let host = Host { mock, server };
    let link = |kind: &str, id: &str| json!({"data":{"type":kind,"id":id}});
    let app = json!({"type":"apps","id":"app1","attributes":{"name":"Synthetic","bundleId":"example.app"}});
    host.get("/v1/apps/app1", json!({"data":app})).await;
    host.get("/v1/apps", json!({"data":[app]})).await;
    host.get("/v1/appStoreVersions/v1", json!({
        "data":{"type":"appStoreVersions","id":"v1","attributes":{"platform":"IOS","versionString":"2.0","appVersionState":"PREPARE_FOR_SUBMISSION","releaseType":"AFTER_APPROVAL"},
            "relationships":{"app":link("apps","app1"),"build":link("builds","b1")}},
        "included":[app,{"type":"builds","id":"b1","attributes":{"version":"42","processingState":"VALID"}}]})).await;
    host.get("/v1/reviewSubmissions", json!({"data":[]})).await;
    host.get("/v1/reviewSubmissions/s1", json!({"data":{"type":"reviewSubmissions","id":"s1","attributes":{"platform":"IOS","state":"READY_FOR_REVIEW"},"relationships":{"app":link("apps","app1")}},"included":[app]})).await;
    host.get("/v1/reviewSubmissions/s1/items", json!({"data":[{"type":"reviewSubmissionItems","id":"i1","attributes":{"state":"READY_FOR_REVIEW"},"relationships":{"appStoreVersion":link("appStoreVersions","v1")}}],
        "included":[{"type":"appStoreVersions","id":"v1","attributes":{"versionString":"2.0"}}]})).await;
    host.get("/v1/builds/b1", json!({
        "data":{"type":"builds","id":"b1","attributes":{"version":"42","processingState":"VALID","expired":false},
            "relationships":{"app":link("apps","app1"),"buildBetaDetail":link("buildBetaDetails","d1")}},
        "included":[app,{"type":"buildBetaDetails","id":"d1","attributes":{"externalBuildState":"IN_BETA_TESTING"}}]})).await;
    host.get(
        "/v1/builds/b1/relationships/individualTesters",
        testers(&["sentinel-1", "sentinel-2"]),
    )
    .await;
    host.get(
        "/v1/betaGroups/g1/relationships/betaTesters",
        testers(&["sentinel-2", "sentinel-3"]),
    )
    .await;
    host.get(
        "/v1/betaGroups/all/relationships/betaTesters",
        testers(&["sentinel-4"]),
    )
    .await;
    host.query("/v1/betaGroups", "filter[builds]", "b1", json!({"data":[{"type":"betaGroups","id":"g1","attributes":{"name":"Public","isInternalGroup":false,"publicLink":"https://sentinel.example"}}]})).await;
    // "other" is internal too, but does not have access to every build.
    host.query("/v1/betaGroups", "filter[app]", "app1", json!({"data":[{"type":"betaGroups","id":"all","attributes":{"name":"Team","isInternalGroup":true,"hasAccessToAllBuilds":true}},
        {"type":"betaGroups","id":"other","attributes":{"name":"Other","isInternalGroup":true,"hasAccessToAllBuilds":false}}]})).await;
    host.get("/v1/betaGroups/g1", json!({"data":{"type":"betaGroups","id":"g1","attributes":{"name":"Public","isInternalGroup":false,"publicLink":"https://sentinel.example"},"relationships":{"app":link("apps","app1")}},"included":[app]})).await;
    host.get("/v1/betaTesters", json!({"data":[{"type":"betaTesters","id":"t1","attributes":{"email":"other-sentinel@example.com"}}]})).await;
    host.get("/v1/customerReviews/r1", json!({"data":{"type":"customerReviews","id":"r1","attributes":{"rating":2,"title":"Bad","body":"Crashes"},"relationships":{"response":link("customerReviewResponses","old")}},
        "included":[{"type":"customerReviewResponses","id":"old","attributes":{"responseBody":"Earlier reply","state":"PUBLISHED"}}]})).await;
    host.get("/v1/users", json!({"data":[]})).await;
    host.get("/v1/userInvitations", json!({"data":[]})).await;
    host.get("/v1/apps/app1/appAvailabilityV2", json!({"data":{"type":"appAvailabilities","id":"av1","attributes":{"availableInNewTerritories":true}}})).await;
    let territory = |id: &str| json!({"type":"territoryAvailabilities","id":format!("ta-{id}"),"attributes":{"available":true},"relationships":{"territory":link("territories",id)}});
    host.get(
        "/v2/appAvailabilities/av1/territoryAvailabilities",
        json!({"data":[territory("USA"),territory("JPN")]}),
    )
    .await;
    host.get("/v1/apps/app1/appPriceSchedule", json!({"data":{"type":"appPriceSchedules","id":"ps1","relationships":{"baseTerritory":link("territories","USA")}}})).await;
    host.get("/v1/appPriceSchedules/ps1/manualPrices", json!({"data":[{"type":"appPrices","id":"p0","attributes":{},"relationships":{"territory":link("territories","USA"),"appPricePoint":link("appPricePoints","free")}}],
        "included":[{"type":"appPricePoints","id":"free","attributes":{"customerPrice":"0.0"}}]})).await;
    host.get("/v3/appPricePoints/pp1", json!({"data":{"type":"appPricePoints","id":"pp1","attributes":{"customerPrice":"4.99"},"relationships":{"app":link("apps","app1"),"territory":link("territories","USA")}},
        "included":[{"type":"territories","id":"USA","attributes":{"currency":"USD"}}]})).await;
    host
}

/// A complete linkage response, as Apple reports it.
pub fn testers(ids: &[&str]) -> Value {
    let data: Vec<_> = ids
        .iter()
        .map(|id| json!({"type":"betaTesters","id":id}))
        .collect();
    json!({"data":data,"links":{},"meta":{"paging":{"total":ids.len(),"limit":200}}})
}

impl Host {
    pub async fn query(
        &self,
        path: &str,
        key: &str,
        value: &str,
        body: Value,
    ) -> httpmock::Mock<'_> {
        self.mock
            .mock_async(|when, then| {
                when.method(GET).path(path).query_param(key, value);
                then.json_body(body);
            })
            .await
    }
    pub async fn get(&self, path: &str, body: Value) {
        self.mock
            .mock_async(|when, then| {
                when.method(GET).path(path);
                then.json_body(body);
            })
            .await;
    }
    pub async fn call(&self, tool: &str, args: &Value) -> anyhow::Result<Value> {
        self.server.call(tool, args).await
    }
    /// Counts every request that is not a GET.
    pub async fn writes(&self) -> httpmock::Mock<'_> {
        self.mock
            .mock_async(|when, then| {
                when.is_true(|request| request.method().as_str() != "GET");
                then.status(500);
            })
            .await
    }
}

/// Every guarded tool with valid arguments for [`host`].
pub fn cases() -> Vec<(&'static str, Value)> {
    vec![
        (
            "submit_app_for_review",
            json!({"app_id":"app1","version_id":"v1"}),
        ),
        (
            "submit_review_submission",
            json!({"review_submission_id":"s1"}),
        ),
        ("create_beta_build_notification", json!({"build_id":"b1"})),
        (
            "invite_beta_tester",
            json!({"email":"new@example.com","first_name":"New","beta_group_ids":["g1"]}),
        ),
        (
            "create_customer_review_response",
            json!({"review_id":"r1","response_body":"Fixed in 2.0"}),
        ),
        (
            "create_user_invitation",
            json!({"email":"dev@example.com","first_name":"A","last_name":"B","roles":["DEVELOPER"]}),
        ),
        (
            "create_app_availability",
            json!({"app_id":"app1","territory_ids":["USA","FRA"]}),
        ),
        (
            "set_app_price_schedule",
            json!({"app_id":"app1","base_territory_id":"USA","prices":[{"price_point_id":"pp1"}]}),
        ),
    ]
}

/// Accepts exactly `request` and answers like Apple would.
pub async fn accept<'a>(mock: &'a MockServer, request: &Value) -> httpmock::Mock<'a> {
    let text = |key: &str| request[key].as_str().unwrap().replace(NEW_ID, "new1");
    let (method, path) = (text("method"), text("path"));
    let body: Value =
        serde_json::from_str(&request["body"].to_string().replace(NEW_ID, "new1")).unwrap();
    let kind = body["data"]["type"].clone();
    mock.mock_async(|when, then| {
        when.method(if method == "PATCH" { PATCH } else { POST })
            .path(path)
            .json_body(body);
        then.status(201)
            .json_body(json!({"data":{"type":kind,"id":"new1"}}));
    })
    .await
}
pub const NEW_ID: &str = "${id of the created reviewSubmission}";

pub fn confirmed(args: &Value, preview: &Value) -> Value {
    let mut args = args.clone();
    args["dry_run"] = json!(false);
    args["confirmation_token"] = preview["confirmation_token"].clone();
    args
}
