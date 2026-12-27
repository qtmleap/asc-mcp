//! `outputSchema` against rendered report and workflow results. Loopback mocks
//! only.
mod output_schema_common;
mod safety_common;

use flate2::{Compression, write::GzEncoder};
use httpmock::{Method::GET, MockServer};
use output_schema_common::*;
use serde_json::json;
use std::io::Write;

fn gzip(text: &str) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(text.as_bytes()).unwrap();
    encoder.finish().unwrap()
}

#[tokio::test]
async fn sales_tables_missing_reports_and_refusals_match() {
    let mock = MockServer::start();
    let rows: String = (0..3_000)
        .map(|i| format!("{i}\t1.5\tUSD\t{}\n", "t".repeat(40)))
        .collect();
    let body = gzip(&format!(
        "Units\tDeveloper Proceeds\tCurrency of Proceeds\tTitle\n{rows}"
    ));
    mock.mock(|when, then| {
        when.method(GET)
            .path("/v1/salesReports")
            .query_param("filter[vendorNumber]", "1");
        then.status(200).body(body);
    });
    for (vendor, status) in [("2", 404), ("3", 403)] {
        mock.mock(|when, then| {
            when.method(GET)
                .path("/v1/salesReports")
                .query_param("filter[vendorNumber]", vendor);
            then.status(status).json_body(apple_error(status));
        });
    }
    let server = server(&mock);
    let args = |vendor: &str| {
        json!({"vendor_number":vendor,"report_type":"SALES","report_sub_type":"SUMMARY",
            "frequency":"DAILY","group_by":["Currency of Proceeds"],
            "weighted_sums":[{"column":"Developer Proceeds","times":"Units"}]})
    };
    let table = conforming(&server, "get_sales_report", args("1")).await;
    assert_eq!(table["status"], "available", "{table}");
    assert_eq!(table["truncated"], true);
    let missing = conforming(&server, "get_sales_report", args("2")).await;
    assert_eq!(missing["status"], "no_report", "{missing}");
    let refused = conforming(&server, "get_sales_report", args("3")).await;
    assert_eq!(refused["status"], 403, "{refused}");
}

#[tokio::test]
async fn analytics_states_and_performance_match() {
    let mock = MockServer::start();
    let requests = "/v1/apps/1/analyticsReportRequests";
    get(&mock, requests, 200, json!({"data":[]})).await;
    get(
        &mock,
        "/v1/apps/1/perfPowerMetrics",
        200,
        json!({"version":"1","productData":[]}),
    )
    .await;
    let server = server(&mock);
    for (tool, args) in [
        ("get_app_usage_report", json!({"app_id":"1"})),
        ("get_app_crash_report", json!({"app_id":"1"})),
        (
            "get_analytics_report",
            json!({"app_id":"1","report_name":"App Downloads Standard"}),
        ),
    ] {
        let out = conforming(&server, tool, args).await;
        assert_eq!(out["status"], "pending", "{tool}: {out}");
    }
    let summary = conforming(
        &server,
        "get_performance_regression_summary",
        json!({"app_id":"1"}),
    )
    .await;
    assert_eq!(summary["status"], "no_data", "{summary}");
}

#[tokio::test]
async fn connection_readiness_reviews_and_ci_diagnosis_match() {
    // The shared fixture answers the version; everything else it lacks is 404.
    let host = safety_common::host().await;
    let readiness = json!({"app_id":"app1","version_id":"v1"});
    let report = conforming(&host.server, "check_submission_readiness", readiness).await;
    assert!(report["checks"].as_array().unwrap().len() > 5, "{report}");
    conforming(&host.server, "get_api_connection_status", json!({})).await;

    let mock = MockServer::start();
    let review = json!({"type":"customerReviews","id":"r1","attributes":{"rating":1,"title":null,
        "body":"Crashes","createdDate":"2026-10-01T00:00:00Z"}});
    get(
        &mock,
        "/v1/apps/1/customerReviews",
        200,
        json!({"data":[review],"links":{}}),
    )
    .await;
    let link = json!({"data":{"type":"apps","id":"1"}});
    let submission = json!({"data":{"type":"reviewSubmissions","id":"s1",
        "attributes":{"state":"COMPLETE"},"relationships":{"app":link}}});
    get(&mock, "/v1/reviewSubmissions/s1", 200, submission).await;
    let items = json!({"data":[{"type":"reviewSubmissionItems","id":"i1",
        "attributes":{"state":"APPROVED"}}]});
    get(&mock, "/v1/reviewSubmissions/s1/items", 200, items).await;
    let run = json!({"data":{"type":"ciBuildRuns","id":"b1","attributes":{}}});
    get(&mock, "/v1/ciBuildRuns/b1", 200, run).await;
    get(&mock, "/v1/ciBuildRuns/b1/actions", 200, json!({"data":[]})).await;
    let server = server(&mock);
    let open = json!({"app_id":"1"});
    let open = conforming(&server, "list_unanswered_customer_reviews", open).await;
    assert_eq!(open["unanswered_count"], 1, "{open}");
    let context = json!({"app_id":"1","review_submission_id":"s1"});
    conforming(&server, "get_review_submission_context", context).await;
    let diagnosis = json!({"build_run_id":"b1"});
    conforming(&server, "diagnose_ci_build_run", diagnosis).await;
}
