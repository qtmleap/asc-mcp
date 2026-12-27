//! Offers whose requests need cross-field checks or inline prices.
use super::offer_table;
use super::spec::{
    self, DURATIONS, OFFER_MODES, PLAN_TYPES, Request, annotations, id, known_keys, object_schema,
    relation, territory,
};
use crate::api_tools::resource_segment;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

const CREATE: &str = "create_subscription_promotional_offer";
const UPDATE: &str = "update_subscription_promotional_offer";
const MAX_PRICES: usize = 200;

pub fn handles(name: &str) -> bool {
    name == offer_table::INTRODUCTORY.name || matches!(name, CREATE | UPDATE)
}
fn prices_schema(doc: &str) -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_PRICES,"description":doc,"items":{
        "type":"object","additionalProperties":false,"required":["territory_id"],"properties":{
            "territory_id":spec::territory_schema(),
            "price_point_id":spec::id_schema("Subscription price point ID for the territory (from list_subscription_price_points). Omit only for FREE_TRIAL.")}}})
}
fn object(properties: Value, required: &[&str]) -> Value {
    let properties: Map<String, Value> = properties.as_object().cloned().unwrap_or_default();
    object_schema(properties, required)
}
pub fn tools() -> Vec<Value> {
    let text = |doc: &str| json!({"type":"string","minLength":1,"maxLength":255,"description":doc});
    vec![
        spec::descriptor(&offer_table::INTRODUCTORY),
        json!({"name":CREATE,"title":"Create Subscription Promotional Offer",
            "description":"Create a promotional offer for existing or lapsed subscribers. The app must sign the offer code at purchase time. List every territory the offer covers in prices.",
            "inputSchema":object(json!({
                "subscription_id":spec::id_schema("Subscription ID."),
                "name":text("Internal reference name."),
                "offer_code":text("Offer identifier used by StoreKit when signing the offer."),
                "offer_mode":{"type":"string","enum":OFFER_MODES,"description":"How the customer pays during the offer."},
                "duration":{"type":"string","enum":DURATIONS,"description":"Length of one offer period."},
                "number_of_periods":{"type":"integer","minimum":1,"description":"Number of periods. Use 1 for FREE_TRIAL and PAY_UP_FRONT."},
                "plan_type":{"type":"string","enum":PLAN_TYPES,"description":"Subscription plan type the offer targets."},
                "prices":prices_schema("Offer price per territory.")}),
                &["subscription_id","name","offer_code","offer_mode","duration","number_of_periods","prices"]),
            "annotations":annotations("Create Subscription Promotional Offer", false, false, false)}),
        json!({"name":UPDATE,"title":"Update Subscription Promotional Offer",
            "description":"Change the prices of a promotional offer, the only part Apple allows to change. Treat it as a full replacement: read the current prices with list_subscription_promotional_offer_prices, send the complete list, then read it again.",
            "inputSchema":object(json!({
                "promotional_offer_id":spec::id_schema("Promotional offer ID."),
                "prices":prices_schema("Complete new price list.")}),
                &["promotional_offer_id","prices"]),
            "annotations":annotations("Update Subscription Promotional Offer", false, true, true)}),
    ]
}
/// Relationship data and `included` items joined by `${local-id}` references.
fn inline_prices(args: &Value, free: Option<bool>) -> Result<(Value, Value)> {
    let prices = args["prices"]
        .as_array()
        .filter(|p| !p.is_empty() && p.len() <= MAX_PRICES)
        .with_context(|| format!("prices must be an array of 1 to {MAX_PRICES} entries"))?;
    let (mut data, mut included, mut seen) = (Vec::new(), Vec::new(), HashSet::new());
    for (index, price) in prices.iter().enumerate() {
        known_keys(price, &["territory_id", "price_point_id"])
            .with_context(|| format!("invalid prices[{index}]"))?;
        let place = territory(price, "territory_id")?;
        ensure!(seen.insert(place), "territory {place} is listed twice");
        let mut relationships = json!({"territory":relation("territories", place)});
        match (price.get("price_point_id").is_some(), free) {
            (true, Some(true)) => bail!("FREE_TRIAL offers take no price_point_id ({place})"),
            (false, Some(false)) => bail!("price_point_id is required for {place}"),
            (true, _) => {
                relationships["subscriptionPricePoint"] =
                    relation("subscriptionPricePoints", id(price, "price_point_id")?);
            }
            (false, _) => {}
        }
        let local = format!("${{price-{index}}}");
        data.push(json!({"type":"subscriptionPromotionalOfferPrices","id":local}));
        included.push(json!({"type":"subscriptionPromotionalOfferPrices","id":local,"relationships":relationships}));
    }
    Ok((json!({ "data": data }), Value::Array(included)))
}
fn one_of<'a>(args: &'a Value, key: &str, allowed: &[&str]) -> Result<&'a str> {
    args[key]
        .as_str()
        .filter(|s| allowed.contains(s))
        .with_context(|| format!("invalid {key}; expected {}", allowed.join(", ")))
}
pub fn build(name: &str, args: &Value) -> Result<Request> {
    if name == offer_table::INTRODUCTORY.name {
        return introductory(args);
    }
    if name == UPDATE {
        known_keys(args, &["promotional_offer_id", "prices"])?;
        let offer = id(args, "promotional_offer_id")?;
        let (prices, included) = inline_prices(args, None)?;
        return Ok(Request {
            method: "PATCH",
            path: format!(
                "/v1/subscriptionPromotionalOffers/{}",
                resource_segment(offer)?
            ),
            query: Vec::new(),
            body: Some(
                json!({"data":{"type":"subscriptionPromotionalOffers","id":offer,"relationships":{"prices":prices}},"included":included}),
            ),
        });
    }
    known_keys(
        args,
        &[
            "subscription_id",
            "name",
            "offer_code",
            "offer_mode",
            "duration",
            "number_of_periods",
            "plan_type",
            "prices",
        ],
    )?;
    let subscription = id(args, "subscription_id")?;
    let mode = one_of(args, "offer_mode", OFFER_MODES)?;
    let mut attributes = json!({"offerMode":mode,"duration":one_of(args, "duration", DURATIONS)?});
    for (key, target) in [("name", "name"), ("offer_code", "offerCode")] {
        attributes[target] = json!(
            args[key]
                .as_str()
                .filter(|s| !s.trim().is_empty() && s.chars().count() <= 255)
                .with_context(|| format!("{key} must be a nonblank string"))?
        );
    }
    attributes["numberOfPeriods"] = json!(
        args["number_of_periods"]
            .as_i64()
            .filter(|n| *n >= 1)
            .context("number_of_periods must be an integer of at least 1")?
    );
    if args.get("plan_type").is_some() {
        attributes["targetSubscriptionPlanType"] = json!(one_of(args, "plan_type", PLAN_TYPES)?);
    }
    let (prices, included) = inline_prices(args, Some(mode == "FREE_TRIAL"))?;
    Ok(Request {
        method: "POST",
        path: "/v1/subscriptionPromotionalOffers".into(),
        query: Vec::new(),
        body: Some(
            json!({"data":{"type":"subscriptionPromotionalOffers","attributes":attributes,
            "relationships":{"subscription":relation("subscriptions", subscription),"prices":prices}},"included":included}),
        ),
    })
}
fn introductory(args: &Value) -> Result<Request> {
    let request = spec::build(&offer_table::INTRODUCTORY, args)?;
    if args.get("territory_id").is_some() {
        territory(args, "territory_id")?;
    }
    let priced = args.get("price_point_id").is_some();
    if args["offer_mode"] == "FREE_TRIAL" {
        ensure!(!priced, "FREE_TRIAL offers take no price_point_id");
    } else {
        ensure!(
            priced && args.get("territory_id").is_some(),
            "paid introductory offers require territory_id and price_point_id"
        );
    }
    if let (Some(start), Some(end)) = (
        spec::date(args, "start_date")?,
        spec::date(args, "end_date")?,
    ) {
        ensure!(start <= end, "end_date must not be before start_date");
    }
    Ok(request)
}
