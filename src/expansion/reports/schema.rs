//! Tool descriptors. Enumerations follow Apple's App Store Connect OpenAPI.
use serde_json::{Map, Value, json};

pub(super) const SALES_TYPES: &[&str] = &[
    "SALES",
    "PRE_ORDER",
    "NEWSSTAND",
    "SUBSCRIPTION",
    "SUBSCRIPTION_EVENT",
    "SUBSCRIBER",
    "SUBSCRIPTION_OFFER_CODE_REDEMPTION",
    "INSTALLS",
    "FIRST_ANNUAL",
    "WIN_BACK_ELIGIBILITY",
];
pub(super) const SALES_SUB_TYPES: &[&str] = &[
    "SUMMARY",
    "DETAILED",
    "SUMMARY_INSTALL_TYPE",
    "SUMMARY_TERRITORY",
    "SUMMARY_CHANNEL",
];
pub(super) const FREQUENCIES: &[&str] = &["DAILY", "WEEKLY", "MONTHLY", "YEARLY"];
pub(super) const FINANCE_TYPES: &[&str] = &["FINANCIAL", "FINANCE_DETAIL"];
pub(super) const PLATFORMS: &[&str] = &["IOS"];
pub(super) const METRIC_TYPES: &[&str] = &[
    "DISK",
    "HANG",
    "BATTERY",
    "LAUNCH",
    "MEMORY",
    "ANIMATION",
    "TERMINATION",
    "STORAGE",
];

fn text(description: &str) -> Value {
    json!({"type":"string","description":description})
}
fn choice(values: &[&str], description: &str) -> Value {
    json!({"type":"string","enum":values,"description":description})
}
fn names(description: &str) -> Value {
    json!({"type":"array","items":{"type":"string"},"description":description})
}
/// Arguments shared by every tabular report.
fn shape_properties() -> [(&'static str, Value); 6] {
    [
        (
            "columns",
            names("Column names to return, exactly as in column_names. Default: all."),
        ),
        (
            "group_by",
            names(
                "Column names to group totals by (or to count rows by when no sums are requested).",
            ),
        ),
        (
            "sum_columns",
            names(
                "Additive columns to total over every row. Amounts are kept apart by currency columns; unique counts are refused.",
            ),
        ),
        (
            "weighted_sums",
            json!({"type":"array","items":{"type":"object","properties":{"column":{"type":"string"},"times":{"type":"string"}},"required":["column","times"],"additionalProperties":false},
                "description":"Multiply per-unit amounts by an additive count column, e.g. [{\"column\":\"Developer Proceeds\",\"times\":\"Units\"}]."}),
        ),
        (
            "limit",
            json!({"type":"integer","minimum":0,"maximum":2000,"description":"Rows to return (default 100). truncated reports omissions."}),
        ),
        (
            "offset",
            json!({"type":"integer","minimum":0,"description":"Rows to skip."}),
        ),
    ]
}
fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({"name":name,"description":description,
        "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
        "annotations":{"readOnlyHint":true,"destructiveHint":false,"openWorldHint":true}})
}

pub(super) fn tools() -> Vec<Value> {
    let properties: Map<String, Value> = [
        ("app_id", text("The app ID.")),
        (
            "report_name",
            text(
                "Exact Apple report name. An unknown name returns report_not_found with available_reports.",
            ),
        ),
        (
            "category",
            choice(
                &[
                    "APP_USAGE",
                    "APP_STORE_ENGAGEMENT",
                    "COMMERCE",
                    "FRAMEWORK_USAGE",
                    "PERFORMANCE",
                ],
                "Narrows the report lookup.",
            ),
        ),
        (
            "report_date",
            text("Event date YYYY-MM-DD (Monday for WEEKLY, day 1 for MONTHLY). Default: latest."),
        ),
        (
            "granularity",
            choice(&["DAILY", "WEEKLY", "MONTHLY"], "Default DAILY."),
        ),
    ]
    .into_iter()
    .chain(shape_properties())
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    let performance = json!({
        "app_id": text("The app ID. Provide this or build_id."),
        "build_id": text("A build ID. Provide this or app_id."),
        "platform": choice(PLATFORMS, "Apple offers iOS only."),
        "metric_type": choice(METRIC_TYPES, "Restrict to one metric category."),
        "device_type": text("Apple device type, e.g. iPhone15,2."),
    });
    vec![
        tool(
            "get_analytics_report",
            "Read one App Analytics report by name (downloads, discovery, commerce and others) for one event date, from an existing analytics report request. Rows are typed and bounded; totals only on request. Pending, missing and zero are distinct.",
            Value::Object(properties),
            &["app_id", "report_name"],
        ),
        tool(
            "get_performance_regression_summary",
            "Summarize Apple's build-over-build performance and power regressions and upward trends for an app or build.",
            performance,
            &[],
        ),
    ]
}

/// Adjust the existing report tools' listed schemas.
pub(super) fn enhance(tools: &mut [Value]) {
    for tool in tools {
        let name = tool["name"].as_str().unwrap_or_default().to_owned();
        match name.as_str() {
            "get_sales_report" => {
                tool["description"] = json!(
                    "Sales and trends report as typed rows with column names, total_row_count and truncated. status no_report is distinct from zero sales. Developer Proceeds and Customer Price are per unit."
                );
                let schema = &mut tool["inputSchema"];
                let properties = &mut schema["properties"];
                properties["report_type"] = choice(SALES_TYPES, "Report type.");
                properties["report_sub_type"] = choice(SALES_SUB_TYPES, "Report sub-type.");
                properties["frequency"] = choice(FREQUENCIES, "Report frequency.");
                properties["report_date"] = text(
                    "Optional. YYYY-MM-DD (daily, weekly), YYYY-MM (monthly) or YYYY (yearly).",
                );
                properties["version"] = text("Optional report format version, e.g. 1_0.");
                for (key, value) in shape_properties() {
                    properties[key] = value;
                }
                schema["required"] = json!([
                    "vendor_number",
                    "report_type",
                    "report_sub_type",
                    "frequency"
                ]);
                schema["additionalProperties"] = json!(false);
            }
            "get_finance_report" => {
                tool["description"] = json!(
                    "Financial report as typed rows with column names, total_row_count and truncated. Use sum_columns for totals, kept apart by currency. status no_report is distinct from zero."
                );
                let schema = &mut tool["inputSchema"];
                let properties = &mut schema["properties"];
                properties["report_type"] = choice(FINANCE_TYPES, "Report type.");
                for (key, value) in shape_properties() {
                    properties[key] = value;
                }
                schema["additionalProperties"] = json!(false);
            }
            // Its schema (typed filter, no paging) belongs to the catalogue.
            "list_perf_power_metrics" => {
                tool["description"] = json!(
                    "Raw Xcode performance and power metrics of an app. See get_performance_regression_summary for a summary."
                );
            }
            // Apple's operation returns no next link, so there is no cursor.
            "list_diagnostic_logs" => {
                if let Some(properties) = tool["inputSchema"]["properties"].as_object_mut() {
                    properties.remove("cursor");
                }
            }
            _ => {}
        }
    }
}
