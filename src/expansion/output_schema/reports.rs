//! Sales, finance, analytics and performance reports. Report columns are
//! Apple's and vary by report, so rows are described by cell type only.
use super::shapes::*;
use serde_json::{Value, json};

const ANALYTICS_STATES: &[&str] = &[
    "available",
    "pending",
    "unavailable",
    "no_data",
    "report_not_found",
    "permission_denied",
];

pub fn schema(name: &str) -> Option<Value> {
    Some(match name {
        "get_sales_report" | "get_finance_report" => financial(),
        "get_analytics_report" => analytics(),
        "get_app_usage_report" => usage("sessions_total"),
        "get_app_crash_report" => usage("crashes_total"),
        "get_performance_regression_summary" => performance(),
        _ => return None,
    })
}

/// Paged table of `analytics::table::Shape::render`.
fn table() -> Value {
    let cell = json!({"type":["string","integer","null"]});
    json!({
        "column_names":array_of(string()),
        "columns":array_of(record(json!({"name":string(),"type":string()}))),
        "rows":array_of(json!({"type":"object","additionalProperties":cell})),
        "total_row_count":integer(),
        "returned_row_count":integer(),
        "offset":integer(),
        "next_offset":integer(),
        "totals":array_of(record(json!({"column":string(),"groups":array()}))),
        "groups":array_of(record(json!({"by":object(),"rows":integer()}))),
        "totals_cover":string()
    })
}

fn financial() -> Value {
    let mut properties = table();
    properties["status"] = status();
    properties["tool"] = string();
    properties["filters"] = object();
    properties["report_totals_from_apple"] = object();
    properties["message"] = string();
    properties["error"] = record(json!({"status":integer(),"errors":array()}));
    root(
        properties,
        vec![
            when(&["available"], &["rows", "total_row_count"]),
            when(&["no_report"], &["message", "error"]),
        ],
    )
}

/// Keys every analytics result has, and those of the non-available states.
fn states(properties: &mut Value) {
    for key in ["tool", "app_id", "granularity", "action", "reason"] {
        properties[key] = string();
    }
    properties["message"] = string();
    properties["limits"] = object();
    properties["status"] = status();
    properties["report_name"] = string();
    properties["report_date"] = string();
    properties["processing_date"] = string();
    properties["provenance"] = object();
    properties["warnings"] = array_of(string());
}

fn analytics() -> Value {
    let mut properties = table();
    states(&mut properties);
    properties["category"] = nullable("string");
    properties["available_reports"] = array_of(object());
    properties["error"] = object();
    root(properties, vec![when(ANALYTICS_STATES, &["app_id"])])
}

fn usage(total: &str) -> Value {
    let mut properties = json!({
        "rows":array_of(record(json!({"dimensions":object(),"unique_devices":integer()}))),
        "row_count":integer(),
        "rows_truncated":boolean(),
        "unique_devices_total":{"type":"null"},
        "error":object()
    });
    states(&mut properties);
    properties[total] = nullable("integer");
    root(
        properties,
        vec![when(ANALYTICS_STATES, &["app_id", "rows"])],
    )
}

fn performance() -> Value {
    root(
        json!({
            "status":status(),
            "app_id":string(),
            "build_id":string(),
            "regressions":array(),
            "regression_count":integer(),
            "trending_up":array(),
            "trending_up_count":integer(),
            "measured_metric_count":integer(),
            "measured_metrics":array_of(object()),
            "note":string()
        }),
        vec![when(
            &["available", "no_data"],
            &["regressions", "measured_metrics"],
        )],
    )
}
