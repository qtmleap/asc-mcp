//! `outputSchema` against the successful results of the planned writes and of
//! reports that have data. Loopback mocks only.
mod output_schema_common;

use flate2::{Compression, write::GzEncoder};
use httpmock::{
    Method::{GET, PATCH, POST},
    MockServer,
};
use output_schema_common::*;
use serde_json::{Value, json};
use std::io::Write;

fn gzip(text: &str) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(text.as_bytes()).unwrap();
    encoder.finish().unwrap()
}

#[tokio::test]
async fn metadata_snapshot_plan_and_apply_match() {
    let mock = MockServer::start();
    let version = json!({"data":{"type":"appStoreVersions","id":"v1",
        "attributes":{"platform":"IOS","versionString":"1.0","appVersionState":"PREPARE_FOR_SUBMISSION"},
        "relationships":{"app":{"data":{"type":"apps","id":"1"}}}}});
    get(&mock, "/v1/appStoreVersions/v1", 200, version).await;
    let text = |description: &str| {
        json!({"type":"appStoreVersionLocalizations","id":"l1",
            "attributes":{"locale":"en-US","description":description}})
    };
    let list = "/v1/appStoreVersions/v1/appStoreVersionLocalizations";
    get(&mock, list, 200, json!({"data":[text("Old")],"links":{}})).await;
    let one = "/v1/appStoreVersionLocalizations/l1";
    get(&mock, one, 200, json!({"data":text("Old")})).await;
    let new = text("New");
    mock.mock(|when, then| {
        when.method(PATCH).path(one);
        then.status(200).json_body(json!({"data":new}));
    });
    let server = server(&mock);

    let snapshot = json!({"version_id":"v1"});
    let snapshot = conforming(&server, "get_metadata_snapshot", snapshot).await;
    assert_eq!(snapshot["resources"][0]["id"], "v1", "{snapshot}");

    let change =
        |text: &str| json!({"version_id":"v1","changes":[{"locale":"en-US","description":text}]});
    let same = conforming(&server, "plan_metadata_update", change("Old")).await;
    assert_eq!(same["status"], "no_changes", "{same}");
    let planned = conforming(&server, "plan_metadata_update", change("New")).await;
    assert_eq!(planned["status"], "planned", "{planned}");
    let plan = json!({"plan_id":planned["plan_id"]});
    let applied = conforming(&server, "apply_metadata_plan", plan).await;
    assert_eq!(applied["status"], "applied", "{applied}");
}

fn point(id: &str, price: &str) -> Value {
    json!({"type":"subscriptionPricePoints","id":id,"attributes":{"customerPrice":price},
        "relationships":{"territory":{"data":{"type":"territories","id":"USA"}}}})
}

#[tokio::test]
async fn subscription_price_preview_and_apply_match() {
    let mock = MockServer::start();
    let subscription = json!({"data":{"id":"s","attributes":{"name":"Pro",
        "productId":"com.example.pro","state":"APPROVED"}}});
    get(&mock, "/v1/subscriptions/s", 200, subscription).await;
    let points = json!({"data":[point("us6","6.99")],
        "included":[{"type":"territories","id":"USA","attributes":{"currency":"USD"}}]});
    get(&mock, "/v1/subscriptions/s/pricePoints", 200, points).await;
    let prices = json!({"data":[],"included":[]});
    get(&mock, "/v1/subscriptions/s/prices", 200, prices).await;
    mock.mock(|when, then| {
        when.method(POST).path("/v1/subscriptionPrices");
        then.status(201).json_body(json!({"data":{"id":"new"}}));
    });
    let server = server(&mock);
    let mut args =
        json!({"subscription_id":"s","prices":[{"territory_id":"USA","price_point_id":"us6"}]});
    let preview = conforming(&server, "set_subscription_prices", args.clone()).await;
    assert_eq!(preview["status"], "preview", "{preview}");
    args["dry_run"] = json!(false);
    args["confirmation_token"] = preview["confirmation_token"].clone();
    let applied = conforming(&server, "set_subscription_prices", args).await;
    assert_eq!(applied["status"], "applied", "{applied}");
}

/// One analytics report with a single DAILY instance holding `tsv`.
async fn analytics(mock: &MockServer, category: &str, name: &str, tsv: &str) {
    let requests = json!({"data":[{"type":"analyticsReportRequests","id":"req",
        "attributes":{"accessType":"ONGOING"}}]});
    get(mock, "/v1/apps/1/analyticsReportRequests", 200, requests).await;
    let reports = json!({"data":[{"type":"analyticsReports","id":"r",
        "attributes":{"name":name,"category":category}}]});
    let path = "/v1/analyticsReportRequests/req/reports";
    get(mock, path, 200, reports).await;
    let instances = json!({"data":[{"type":"analyticsReportInstances","id":"i",
        "attributes":{"granularity":"DAILY","processingDate":"2026-10-10"}}]});
    let path = "/v1/analyticsReports/r/instances";
    get(mock, path, 200, instances).await;
    let body = gzip(tsv);
    let segments = json!({"data":[{"type":"analyticsReportSegments","id":"s","attributes":{
        "url":mock.url("/download/s"),"sizeInBytes":body.len(),
        "checksum":format!("{:x}", md5::compute(&body))}}]});
    let path = "/v1/analyticsReportInstances/i/segments";
    get(mock, path, 200, segments).await;
    mock.mock(|when, then| {
        when.method(GET).path("/download/s");
        then.status(200).body(body);
    });
}

#[tokio::test]
async fn reports_with_data_match() {
    let usage = MockServer::start();
    let tsv = "Date\tApp Apple Identifier\tDevice\tSessions\tUnique Devices\n2026-10-09\t1\tiPhone\t3\t2\n";
    analytics(&usage, "APP_USAGE", "App Sessions Standard", tsv).await;
    let server_usage = server(&usage);
    let args = json!({"app_id":"1"});
    let out = conforming(&server_usage, "get_app_usage_report", args).await;
    assert_eq!(out["status"], "available", "{out}");
    let args =
        json!({"app_id":"1","report_name":"App Sessions Standard","sum_columns":["Sessions"]});
    let out = conforming(&server_usage, "get_analytics_report", args).await;
    assert_eq!(out["status"], "available", "{out}");

    let crash = MockServer::start();
    let tsv = "Date\tApp Apple Identifier\tDevice\tCrashes\tUnique Devices\n2026-10-09\t1\tiPhone\t1\t1\n";
    analytics(&crash, "APP_USAGE", "App Crashes", tsv).await;
    let args = json!({"app_id":"1"});
    let out = conforming(&server(&crash), "get_app_crash_report", args).await;
    assert_eq!(out["status"], "available", "{out}");

    let other = MockServer::start();
    let body = gzip("Start Date\tPartner Share\nx\t1.5\nTotal_Rows\t1\n");
    other.mock(|when, then| {
        when.method(GET).path("/v1/financeReports");
        then.status(200).body(body);
    });
    get(
        &other,
        "/v1/apps/1/perfPowerMetrics",
        200,
        json!({"version":"1","productData":[],"insights":{"regressions":[{"metric":"launchTime"}]}}),
    )
    .await;
    let server_other = server(&other);
    let args = json!({"vendor_number":"1","region_code":"US","report_type":"FINANCIAL",
        "report_date":"2026-09"});
    let out = conforming(&server_other, "get_finance_report", args).await;
    assert_eq!(out["status"], "available", "{out}");
    let args = json!({"app_id":"1"});
    let name = "get_performance_regression_summary";
    let out = conforming(&server_other, name, args).await;
    assert_eq!(out["status"], "available", "{out}");
}
