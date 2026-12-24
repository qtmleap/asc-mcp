//! One-time-use code values, which Apple returns as CSV rather than JSON.
use super::spec::{annotations, id, id_schema, known_keys};
use crate::{api_tools::resource_segment, client::ApiClient};
use anyhow::{Context, Result};
use serde_json::{Value, json};

pub const NAME: &str = "get_subscription_offer_code_one_time_use_code_values";
const MAX_LIMIT: u64 = 1000;

pub fn tool() -> Value {
    let title = "Get Subscription Offer Code One Time Use Code Values";
    json!({"name":NAME,"title":title,
        "description":"Read the generated codes of a one-time-use batch. Anyone holding a code can redeem it, so by default only the CSV line count is returned; set include_values to receive the lines.",
        "inputSchema":{"type":"object","additionalProperties":false,"required":["one_time_use_code_id"],"properties":{
            "one_time_use_code_id":id_schema("One-time-use code batch ID."),
            "include_values":{"type":"boolean","default":false,"description":"Return the redeemable codes."},
            "offset":{"type":"integer","minimum":0,"default":0,"description":"CSV lines to skip."},
            "limit":{"type":"integer","minimum":1,"maximum":MAX_LIMIT,"default":100,"description":"CSV lines to return."}}},
        "annotations":annotations(title, true, false, true)})
}
pub async fn call(client: &ApiClient, args: &Value) -> Result<Value> {
    known_keys(
        args,
        &["one_time_use_code_id", "include_values", "offset", "limit"],
    )?;
    let batch = id(args, "one_time_use_code_id")?;
    let include = match args.get("include_values") {
        None => false,
        Some(v) => v.as_bool().context("include_values must be a boolean")?,
    };
    let number = |key: &str, default: u64, range: std::ops::RangeInclusive<u64>| match args.get(key)
    {
        None => Ok(default),
        Some(v) => v
            .as_u64()
            .filter(|n| range.contains(n))
            .with_context(|| format!("{key} is out of range")),
    };
    let offset = number("offset", 0, 0..=u32::MAX.into())? as usize;
    let limit = number("limit", 100, 1..=MAX_LIMIT)? as usize;
    let path = format!(
        "/v1/subscriptionOfferCodeOneTimeUseCodes/{}/values",
        resource_segment(batch)?
    );
    let response = client.raw_request("GET", &path, Vec::new(), None).await?;
    let csv = std::str::from_utf8(&response.body)
        .map_err(|_| anyhow::anyhow!("Apple returned code values that are not UTF-8 CSV"))?;
    let lines: Vec<&str> = csv.lines().filter(|l| !l.trim().is_empty()).collect();
    let mut result = json!({"one_time_use_code_id":batch,"line_count":lines.len()});
    if include {
        let page: Vec<&str> = lines.iter().skip(offset).take(limit).copied().collect();
        let end = offset + page.len();
        if end < lines.len() && !page.is_empty() {
            result["next_offset"] = json!(end);
        }
        result["offset"] = json!(offset);
        result["csv_lines"] = json!(page);
    }
    Ok(result)
}
