//! Commerce setup (gap C1): subscription groups and products, prices, offers,
//! offer codes, billing grace period and App Review screenshots. Contracts
//! follow Apple's App Store Connect OpenAPI 4.6.1. Versions, localizations,
//! plan availability and review submission items stay with the existing tools.
use crate::client::ApiClient;
use anyhow::Result;
use serde_json::{Value, json};

mod codes;
mod confirm;
mod offer_table;
mod offers;
mod price_reads;
mod prices;
mod spec;
mod table;
mod uploads;

/// MCP descriptors for every tool this module adds.
pub fn tools() -> Vec<Value> {
    let mut tools: Vec<Value> = table::all().map(spec::descriptor).collect();
    tools.push(prices::tool());
    tools.push(codes::tool());
    tools.extend(uploads::tools());
    tools.extend(offers::tools());
    tools
}

/// Runs a commerce tool; `Ok(None)` when `name` belongs to another module.
pub async fn handle(client: &ApiClient, name: &str, args: &Value) -> Result<Option<Value>> {
    let value = if let Some(tool) = table::all().find(|t| t.name == name) {
        spec::execute(client, spec::build(tool, args)?).await?
    } else if name == prices::NAME {
        prices::call(client, args).await?
    } else if name == codes::NAME {
        codes::call(client, args).await?
    } else if uploads::handles(name) {
        uploads::call(client, name, args).await?
    } else if offers::handles(name) {
        spec::execute(client, offers::build(name, args)?).await?
    } else {
        return Ok(None);
    };
    Ok(Some(value))
}

const POINTERS: &[(&str, &str)] = &[
    (
        "list_subscriptions",
        "Read prices with list_subscription_prices and offers with list_subscription_introductory_offers or list_subscription_promotional_offers.",
    ),
    (
        "create_subscription_version",
        "The first submission also needs a price (set_subscription_prices) and a review screenshot (upload_subscription_review_screenshot).",
    ),
    (
        "create_subscription_offer_code",
        "Then create redeemable codes with create_subscription_offer_code_custom_code or create_subscription_offer_code_one_time_use_code.",
    ),
];

/// Adds next-step pointers to existing descriptions. Schemas, annotations and
/// dispatch of existing tools are unchanged; applying it twice is harmless.
pub fn enhance(tools: &mut [Value]) {
    for tool in tools {
        let Some((_, pointer)) = POINTERS.iter().find(|(name, _)| tool["name"] == *name) else {
            continue;
        };
        let current = tool["description"].as_str().unwrap_or_default();
        if !current.contains(pointer) {
            let current = current.trim_end().trim_end_matches('.');
            tool["description"] = json!(format!("{current}. {pointer}"));
        }
    }
}

#[cfg(test)]
mod tests;
