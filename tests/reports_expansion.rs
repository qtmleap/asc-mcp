//! Offline contract tests for the report tools against a loopback mock.
use asc_mcp::{
    client::ApiClient,
    expansion::reports,
    protocol::{Server, Session},
};
use flate2::{Compression, write::GzEncoder};
use httpmock::{Method::GET, MockServer};
use serde_json::{Value, json};
use std::io::Write;

fn gzip(text: &str) -> Vec<u8> {
    let mut e = GzEncoder::new(Vec::new(), Compression::default());
    e.write_all(text.as_bytes()).unwrap();
    e.finish().unwrap()
}
async fn call(mock: &MockServer, name: &str, args: Value) -> anyhow::Result<Value> {
    let client = ApiClient::with_endpoint(&mock.base_url()).unwrap();
    Ok(reports::handle(&client, name, &args)
        .await?
        .expect("handled"))
}
async fn mock_json(mock: &MockServer, path: &'static str, body: Value) {
    mock.mock_async(move |when, then| {
        when.method(GET).path(path);
        then.status(200).json_body(body);
    })
    .await;
}
fn sales_args() -> Value {
    json!({"vendor_number":"123","report_type":"SALES","report_sub_type":"SUMMARY","frequency":"DAILY"})
}

#[tokio::test]
async fn sales_report_is_a_typed_table_requested_as_gzip() {
    let m = MockServer::start_async().await;
    let sales = m
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/salesReports")
                .header("accept", "application/a-gzip")
                .query_param("filter[vendorNumber]", "123")
                .query_param("filter[version]", "1_0")
                .query_param_missing("filter[reportDate]");
            then.status(200).body(gzip(
                "Units\tDeveloper Proceeds\tCurrency of Proceeds\n2\t1.5\tUSD\n",
            ));
        })
        .await;
    let mut args = sales_args();
    args["version"] = json!("1_0");
    let out = call(&m, "get_sales_report", args).await.unwrap();
    assert_eq!(out["status"], "available", "{out}");
    assert_eq!(out["rows"][0]["Units"], 2);
    assert_eq!(out["total_row_count"], 1);
    assert_eq!(out["truncated"], false);
    assert!(out["filters"].get("vendor_number").is_none());
    sales.assert_async().await;
}

#[tokio::test]
async fn missing_report_is_not_zero_and_bad_bodies_are_errors() {
    let m = MockServer::start_async().await;
    m.mock_async(|when, then| {
        when.method(GET).path("/v1/salesReports");
        then.status(404)
            .header("content-type", "application/json")
            .json_body(json!({"errors":[{"code":"NOT_FOUND","detail":"There were no sales for the date specified."}]}));
    })
    .await;
    let finance = m
        .mock_async(|when, then| {
            when.method(GET).path("/v1/financeReports");
            then.status(200).body("opaque TSV");
        })
        .await;
    let out = call(&m, "get_sales_report", sales_args()).await.unwrap();
    assert_eq!(out["status"], "no_report", "{out}");
    assert!(out.get("rows").is_none() && out.get("totals").is_none());
    assert_eq!(out["error"]["errors"][0]["code"], "NOT_FOUND");
    let args = json!({"vendor_number":"123","region_code":"JP","report_type":"FINANCIAL","report_date":"2026-10"});
    assert!(call(&m, "get_finance_report", args).await.is_err());
    finance.assert_async().await;
}

#[tokio::test]
async fn invalid_arguments_never_reach_apple() {
    let m = MockServer::start_async().await;
    let any = m
        .mock_async(|when, then| {
            when.method(GET);
            then.status(200);
        })
        .await;
    let mut unknown = sales_args();
    unknown["report_dat"] = json!("2026-10-01");
    let mut bad_enum = sales_args();
    bad_enum["report_sub_type"] = json!("OPT_IN");
    for (name, args) in [
        ("get_sales_report", unknown),
        ("get_sales_report", bad_enum),
        ("get_finance_report", json!({"vendor_number":"123"})),
        ("get_analytics_report", json!({"app_id":"1"})),
        ("get_performance_regression_summary", json!({})),
        (
            "get_performance_regression_summary",
            json!({"app_id":"1","build_id":"2"}),
        ),
        ("list_perf_power_metrics", json!({"app_id":"../1"})),
        (
            "list_diagnostic_logs",
            json!({"signature_id":"s","include":["x"]}),
        ),
    ] {
        assert!(call(&m, name, args.clone()).await.is_err(), "{name} {args}");
    }
    any.assert_calls_async(0).await;
}

const HEADER: &str = "Date\tApp Apple Identifier\tDownload Type\tTerritory\tCounts\n";

/// Request, reports and one DAILY instance holding `tsv`.
async fn analytics(m: &MockServer, tsv: &str) {
    mock_json(
        m,
        "/v1/apps/1/analyticsReportRequests",
        json!({"data":[{"type":"analyticsReportRequests","id":"req","attributes":{"accessType":"ONGOING"}}]}),
    )
    .await;
    mock_json(
        m,
        "/v1/analyticsReportRequests/req/reports",
        json!({"data":[{"type":"analyticsReports","id":"r","attributes":{"name":"App Downloads Standard","category":"COMMERCE"}}]}),
    )
    .await;
    mock_json(
        m,
        "/v1/analyticsReports/r/instances",
        json!({"data":[{"type":"analyticsReportInstances","id":"i","attributes":{"granularity":"DAILY","processingDate":"2026-10-10"}}]}),
    )
    .await;
    let body = gzip(tsv);
    mock_json(
        m,
        "/v1/analyticsReportInstances/i/segments",
        json!({"data":[{"type":"analyticsReportSegments","id":"s","attributes":{
            "url":m.url("/download/s"),"sizeInBytes":body.len(),"checksum":format!("{:x}", md5::compute(&body))}}]}),
    )
    .await;
    m.mock_async(move |when, then| {
        when.method(GET)
            .path("/download/s")
            .header_missing("authorization");
        then.status(200).body(body);
    })
    .await;
}

#[tokio::test]
async fn any_analytics_report_by_name_with_requested_totals() {
    let m = MockServer::start_async().await;
    let tsv = format!(
        "{HEADER}2026-10-09\t1\tFirst-time download\tJP\t3\n2026-10-09\t1\tRedownload\tJP\t0\n2026-10-08\t1\tRedownload\tUS\t9\n"
    );
    analytics(&m, &tsv).await;
    let args = json!({"app_id":"1","report_name":"App Downloads Standard","category":"COMMERCE",
        "sum_columns":["Counts"],"group_by":["Download Type"]});
    let out = call(&m, "get_analytics_report", args).await.unwrap();
    assert_eq!(out["status"], "available", "{out}");
    assert_eq!(out["report_date"], "2026-10-09");
    assert_eq!(out["total_row_count"], 2);
    assert_eq!(out["rows"][1]["Counts"], 0);
    assert_eq!(out["totals"][0]["groups"][0]["sum"], "3");
    assert_eq!(out["totals"][0]["groups"][1]["sum"], "0");
    assert_eq!(out["provenance"]["checksum_verified"], true);

    let missing = call(
        &m,
        "get_analytics_report",
        json!({"app_id":"1","report_name":"App Downloads Standard","report_date":"2026-10-07"}),
    )
    .await
    .unwrap();
    assert_eq!(missing["status"], "no_data", "{missing}");
    assert!(missing["message"].as_str().unwrap().contains("not zero"));

    let unknown = call(
        &m,
        "get_analytics_report",
        json!({"app_id":"1","report_name":"Nope"}),
    )
    .await
    .unwrap();
    assert_eq!(unknown["status"], "report_not_found", "{unknown}");
    assert_eq!(
        unknown["available_reports"][0]["name"],
        "App Downloads Standard"
    );
}

#[tokio::test]
async fn analytics_without_a_request_is_pending_and_other_apps_rows_are_refused() {
    let m = MockServer::start_async().await;
    mock_json(&m, "/v1/apps/1/analyticsReportRequests", json!({"data":[]})).await;
    let args = json!({"app_id":"1","report_name":"App Downloads Standard"});
    let out = call(&m, "get_analytics_report", args.clone())
        .await
        .unwrap();
    assert_eq!(out["status"], "pending", "{out}");

    let other = MockServer::start_async().await;
    analytics(&other, &format!("{HEADER}2026-10-09\t2\tx\tJP\t3\n")).await;
    let out = call(&other, "get_analytics_report", args).await.unwrap();
    assert_eq!(out["status"], "unavailable", "{out}");
    assert!(out.get("rows").is_none());
}

#[tokio::test]
async fn performance_and_diagnostics_use_apple_media_types() {
    let m = MockServer::start_async().await;
    let metrics = m
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/builds/b1/perfPowerMetrics")
                .header("accept", "application/vnd.apple.xcode-metrics+json")
                .query_param("filter[metricType]", "HANG")
                .query_param_missing("limit");
            then.status(200)
                .json_body(json!({"version":"1","productData":[],
                "insights":{"regressions":[{"metric":"hangRate","latestVersion":"2"}]}}));
        })
        .await;
    let logs = m
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/diagnosticSignatures/sig/logs")
                .header("accept", "application/vnd.apple.diagnostic-logs+json")
                .query_param("limit", "50");
            then.status(200).json_body(json!({"productData":[]}));
        })
        .await;
    let out = call(
        &m,
        "get_performance_regression_summary",
        json!({"build_id":"b1","metric_type":"HANG"}),
    )
    .await
    .unwrap();
    assert_eq!(out["status"], "available", "{out}");
    assert_eq!(out["regression_count"], 1);
    let out = call(&m, "list_diagnostic_logs", json!({"signature_id":"sig"}))
        .await
        .unwrap();
    assert_eq!(out, json!({"productData":[]}));
    metrics.assert_async().await;
    logs.assert_async().await;
}

#[test]
fn descriptors_are_read_only_and_enhancements_keep_existing_names() {
    for tool in reports::tools() {
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        assert_eq!(tool["annotations"]["destructiveHint"], false);
    }
    let mut tools = asc_mcp::catalog::tools();
    reports::enhance(&mut tools);
    let sales = tools
        .iter()
        .find(|t| t["name"] == "get_sales_report")
        .unwrap();
    let required = sales["inputSchema"]["required"].as_array().unwrap();
    assert!(!required.contains(&json!("report_date")));
    assert!(sales["inputSchema"]["properties"]["columns"].is_object());
}

fn server(mock: &MockServer) -> Server {
    Server {
        api: Some(ApiClient::with_endpoint(&mock.base_url()).unwrap()),
        reviewer: None,
        developer: None,
    }
}
/// A call through `dispatch`: validation, output arguments and rendering.
async fn dispatch(server: &Server, name: &str, args: Value) -> Value {
    let session = Session::default();
    let initialize = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
        "protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"1"}}});
    server.dispatch(&initialize, &session).await.unwrap();
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}});
    server.dispatch(&request, &session).await.unwrap()["result"].clone()
}

#[tokio::test]
async fn server_accepts_optional_date_and_keeps_pages_under_the_output_limit() {
    let m = MockServer::start_async().await;
    let rows = format!("{}\t1\n", "x".repeat(400)).repeat(300);
    let body = gzip(&format!("Title\tUnits\n{rows}"));
    let sales = m
        .mock_async(move |when, then| {
            when.method(GET)
                .path("/v1/salesReports")
                .query_param("filter[version]", "1_0")
                .query_param_missing("filter[reportDate]");
            then.status(200).body(body);
        })
        .await;
    let mut args = sales_args();
    args["version"] = json!("1_0");
    let result = dispatch(&server(&m), "get_sales_report", args).await;
    assert_eq!(result["isError"], false, "{result}");
    let out = &result["structuredContent"];
    assert_eq!(out["status"], "available", "{out}");
    assert_eq!(out["total_row_count"], 300);
    // The output layer must not cut rows that next_offset would then skip.
    assert!(out.get("truncation").is_none(), "{}", out["truncation"]);
    let shown = out["rows"].as_array().unwrap().len();
    assert!(shown > 0 && shown < 100);
    assert_eq!(out["next_offset"], shown);
    sales.assert_async().await;
}

#[tokio::test]
async fn report_tools_accept_a_per_call_output_limit() {
    let m = MockServer::start_async().await;
    let tools = server(&m).tools_all_in(&Default::default());
    for name in [
        "get_sales_report",
        "get_finance_report",
        "get_analytics_report",
    ] {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        let property = &tool["inputSchema"]["properties"]["max_output_bytes"];
        assert_eq!(property["minimum"], 4_000, "{name}");
        assert_eq!(property["maximum"], 400_000, "{name}");
    }
    let body = gzip(&format!(
        "Title\tUnits\n{}",
        format!("{}\t1\n", "x".repeat(400)).repeat(30)
    ));
    m.mock_async(move |when, then| {
        when.method(GET).path("/v1/salesReports");
        then.status(200).body(body);
    })
    .await;
    let mut args = sales_args();
    args["max_output_bytes"] = json!(4_000);
    let result = dispatch(&server(&m), "get_sales_report", args).await;
    assert_eq!(result["isError"], false, "{result}");
    let out = &result["structuredContent"];
    assert!(out.to_string().len() <= 4_000);
    let shown = out["rows"].as_array().unwrap().len();
    assert!(shown > 0 && shown < 30, "{out}");
    assert_eq!(out["truncated"], true);
    assert_eq!(out["returned_row_count"], shown);
    assert_eq!(out["next_offset"], shown);
}

#[tokio::test]
async fn server_routes_raw_documents_to_the_media_type_handlers() {
    let m = MockServer::start_async().await;
    let metrics = m
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/apps/1/perfPowerMetrics")
                .header("accept", "application/vnd.apple.xcode-metrics+json")
                .query_param("filter[platform]", "IOS");
            then.status(200).json_body(json!({"productData":[]}));
        })
        .await;
    let logs = m
        .mock_async(|when, then| {
            when.method(GET)
                .path("/v1/diagnosticSignatures/sig/logs")
                .header("accept", "application/vnd.apple.diagnostic-logs+json");
            then.status(200).json_body(json!({"productData":[]}));
        })
        .await;
    let server = server(&m);
    server
        .call(
            "list_perf_power_metrics",
            &json!({"app_id":"1","filter":{"platform":["IOS"]}}),
        )
        .await
        .unwrap();
    server
        .call(
            "list_diagnostic_logs",
            &json!({"signature_id":"sig","limit":5}),
        )
        .await
        .unwrap();
    metrics.assert_async().await;
    logs.assert_async().await;
}
