//! `outputSchema` against the listed surface and against rendered public API
//! reads. Loopback mocks only.
mod output_schema_common;

use asc_mcp::{expansion, output};
use httpmock::{Method::GET, MockServer};
use output_schema_common::*;
use serde_json::{Value, json};

/// Module tools with a shape of their own. Document reads are checked one by
/// one in `output_schema_reads`.
const MODULE_TOOLS: &[&str] = &[
    "acknowledge_customer_reviews",
    "apply_metadata_plan",
    "check_all_customer_reviews",
    "check_submission_readiness",
    "delete_bundle_id",
    "delete_merchant_id",
    "delete_pass_type_id",
    "diagnose_ci_build_run",
    "disable_bundle_id_capability",
    "get_analytics_report",
    "get_api_connection_status",
    "get_app_crash_report",
    "get_app_usage_report",
    "get_customer_review_summary",
    "get_finance_report",
    "get_metadata_snapshot",
    "get_performance_regression_summary",
    "get_review_submission_context",
    "get_sales_report",
    "list_unanswered_customer_reviews",
    "plan_metadata_update",
    "query_customer_review_history",
    "revoke_certificate",
    "set_subscription_prices",
    "start_ci_build_run",
    "sync_customer_reviews",
    "update_certificate",
];

#[tokio::test]
async fn published_schemas_are_small_objects_with_known_keywords() {
    let mock = MockServer::start();
    let tools = server(&mock).tools_all();
    let mut declared = 0;
    for tool in &tools {
        let Some(schema) = tool.get("outputSchema") else {
            continue;
        };
        let name = tool["name"].as_str().unwrap();
        declared += 1;
        assert_eq!(schema["type"], "object", "{name}");
        well_formed(schema, name);
        let properties = schema["properties"].as_object().unwrap();
        assert!(!properties.is_empty(), "{name}: empty schema");
        assert!(schema["anyOf"].as_array().unwrap().len() >= 2, "{name}");
        // Every branch names what tells its result apart.
        for branch in schema["anyOf"].as_array().unwrap() {
            assert!(!branch["required"].as_array().unwrap().is_empty(), "{name}");
        }
        let bytes = schema.to_string().len();
        assert!(bytes < 2_200, "{name}: {bytes} bytes");
    }
    assert!(declared > 200, "{declared}");
    for name in MODULE_TOOLS.iter().chain(asc_mcp::safety::GUARDED) {
        schema_of(&server(&mock), name);
    }
}

#[tokio::test]
async fn results_without_a_stable_document_declare_nothing() {
    let mock = MockServer::start();
    let tools = server(&mock).tools_all();
    for name in [
        "get_in_app_purchase_offer_code_one_time_use_code_values",
        "list_diagnostic_logs",
        "list_perf_power_metrics",
        "upload_app_screenshot",
        "upload_build_file",
        "update_app",
    ] {
        let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
        assert!(tool.get("outputSchema").is_none(), "{name}");
    }
}

#[test]
fn enhancing_twice_is_stable_and_keeps_an_existing_schema() {
    let own = json!({"type":"object","properties":{"x":{}}});
    let mut tools = vec![
        json!({"name":"get_sales_report","inputSchema":{"type":"object","properties":{}}}),
        json!({"name":"get_certificate","outputSchema":own}),
        json!({"name":"not_a_tool"}),
    ];
    expansion::enhance(&mut tools);
    let once = tools.clone();
    expansion::enhance(&mut tools);
    assert_eq!(tools, once);
    assert!(tools[0]["outputSchema"]["properties"]["rows"].is_object());
    assert_eq!(tools[1]["outputSchema"], own);
    assert!(tools[2].get("outputSchema").is_none());
}

#[test]
fn the_validator_rejects_wrong_shapes() {
    let mock = MockServer::start();
    let schema = schema_of(&server(&mock), "list_apps");
    for wrong in [
        json!({}),
        json!({"data":{}}),
        json!({"data":[{"id":7}]}),
        json!({"data":[],"next_cursor":1}),
    ] {
        assert!(check(&schema, &wrong, "list_apps").is_err(), "{wrong}");
    }
}

fn app(id: usize, attributes: Value) -> Value {
    json!({"type":"apps","id":format!("A{id}"),"attributes":attributes})
}

#[tokio::test]
async fn list_reads_match_full_compact_and_paged() {
    let mock = MockServer::start();
    let apps: Vec<Value> = (0..60)
        .map(|i| app(i, json!({"name":"n".repeat(1_500)})))
        .collect();
    let next = format!("{}/v1/apps?cursor=next", mock.base_url());
    let own = format!("{}/v1/apps?limit=60", mock.base_url());
    let page = json!({"data":apps,"links":{"self":own,"next":next}});
    get(&mock, "/v1/apps", 200, page).await;
    let server = server(&mock);

    let full = conforming(&server, "list_apps", json!({"limit":60})).await;
    assert_eq!(full["truncated"], true, "{full}");
    assert!(full.to_string().len() <= output::DEFAULT_MAX_BYTES);
    let rest = json!({"cursor":full["next_cursor"]});
    conforming(&server, "list_apps", rest).await;

    let compact = json!({"limit":60,"output_mode":"compact"});
    let compact = conforming(&server, "list_apps", compact).await;
    assert!(compact["data"][0]["name"].is_string(), "{compact}");
}

#[tokio::test]
async fn single_reads_match_even_when_only_a_preview_is_left() {
    let mock = MockServer::start();
    let small = json!({"data":app(1, json!({"name":"Small"}))});
    get(&mock, "/v1/apps/A1", 200, small).await;
    let attributes: serde_json::Map<String, Value> = (0..2_000)
        .map(|i| (format!("k{i}"), json!("v".repeat(100))))
        .collect();
    let huge = json!({"data":app(2, attributes.into())});
    get(&mock, "/v1/apps/A2", 200, huge).await;
    get(&mock, "/v1/apps/A3", 200, json!({ "data": null })).await;
    mock.mock(|when, then| {
        when.method(GET).path("/v1/apps/A4");
        then.status(200);
    });
    let server = server(&mock);

    let small = conforming(&server, "get_app", json!({"app_id":"A1"})).await;
    assert_eq!(small["data"]["id"], "A1");
    let huge = conforming(&server, "get_app", json!({"app_id":"A2"})).await;
    assert!(huge["preview"].is_string(), "{huge}");
    conforming(&server, "get_app", json!({"app_id":"A3"})).await;
    let empty = conforming(&server, "get_app", json!({"app_id":"A4"})).await;
    assert_eq!(empty["status"], "success");
}

#[tokio::test]
async fn apple_errors_match_the_read_schemas() {
    let mock = MockServer::start();
    get(&mock, "/v1/apps", 403, apple_error(403)).await;
    let server = server(&mock);
    let result = call(&server, "list_apps", json!({})).await;
    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(result["structuredContent"]["status"], 403);
    assert_matches(&server, "list_apps", &result["structuredContent"]);
}
