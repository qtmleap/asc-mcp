//! Report tools: typed sales and finance reports, any App Analytics report by
//! name, and performance regressions. All are read-only.
mod financial;
mod performance;
mod schema;
mod transport;

use crate::client::ApiClient;
use anyhow::Result;
use serde_json::Value;

pub fn tools() -> Vec<Value> {
    schema::tools()
}

/// Update the schemas of the existing report tools this module takes over.
pub fn enhance(tools: &mut [Value]) {
    schema::enhance(tools)
}

pub async fn handle(client: &ApiClient, name: &str, args: &Value) -> Result<Option<Value>> {
    let value = match name {
        "get_sales_report" => financial::call(client, true, args).await,
        "get_finance_report" => financial::call(client, false, args).await,
        "get_analytics_report" => crate::analytics::generic_report(client, args).await,
        "get_performance_regression_summary" => performance::summary(client, args).await,
        "list_perf_power_metrics" => performance::metrics(client, args).await,
        "list_diagnostic_logs" => performance::diagnostic_logs(client, args).await,
        _ => return Ok(None),
    };
    value.map(Some)
}
