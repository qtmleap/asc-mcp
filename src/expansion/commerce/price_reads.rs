//! GET-only reads behind the `set_subscription_prices` preview.
use super::spec;
use crate::client::ApiClient;
use anyhow::{Context, Result};
use chrono::NaiveDate;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// Territories per price point query: each has about 800 points, Apple pages
/// at 8000.
const POINT_BATCH: usize = 10;

/// Attributes needed to show one price point.
pub struct Point {
    pub id: String,
    pub price: String,
}
pub struct Existing {
    pub start: Option<NaiveDate>,
    pub point: Point,
}
fn related<'a>(item: &'a Value, name: &str) -> Result<&'a str> {
    item["relationships"][name]["data"]["id"]
        .as_str()
        .with_context(|| format!("App Store Connect returned a price without its {name}"))
}
fn customer_price(item: &Value) -> Result<String> {
    item["attributes"]["customerPrice"]
        .as_str()
        .map(str::to_owned)
        .context("App Store Connect returned a price point without a price")
}
pub fn query(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}
/// New prices by territory plus territory currencies. A price point that is not
/// offered for this subscription and territory is an error.
pub async fn new_points(
    client: &ApiClient,
    base: &str,
    prices: &[(&str, &str)],
    plan: Option<&str>,
) -> Result<(HashMap<String, Point>, HashMap<String, String>)> {
    let (mut points, mut currencies) = (HashMap::new(), HashMap::new());
    let path = format!("{base}/pricePoints");
    for batch in prices.chunks(POINT_BATCH) {
        let territories: Vec<&str> = batch.iter().map(|(t, _)| *t).collect();
        let joined = territories.join(",");
        let mut filters = query(&[
            ("filter[territory]", &joined),
            ("include", "territory"),
            ("fields[subscriptionPricePoints]", "customerPrice,territory"),
            ("fields[territories]", "currency"),
            ("limit", "8000"),
        ]);
        if let Some(plan) = plan {
            filters.push(("filter[planType]".into(), plan.into()));
        }
        let (data, included) = spec::read_all(client, &path, filters).await?;
        for item in &included {
            if let (Some(id), Some(currency)) =
                (item["id"].as_str(), item["attributes"]["currency"].as_str())
            {
                currencies.insert(id.to_owned(), currency.to_owned());
            }
        }
        for (place, wanted) in batch {
            let found = data
                .iter()
                .find(|p| p["id"] == *wanted && related(p, "territory").is_ok_and(|t| t == *place))
                .with_context(|| {
                    format!("price point {wanted} is not offered for this subscription in {place}")
                })?;
            points.insert(
                place.to_string(),
                Point {
                    id: wanted.to_string(),
                    price: customer_price(found)?,
                },
            );
        }
    }
    Ok((points, currencies))
}
/// Prices for new customers by territory; rows preserved for existing
/// subscribers are left out.
pub async fn existing_prices(
    client: &ApiClient,
    base: &str,
    prices: &[(&str, &str)],
    plan: Option<&str>,
) -> Result<BTreeMap<String, Vec<Existing>>> {
    let territories: Vec<&str> = prices.iter().map(|(t, _)| *t).collect();
    let filters = query(&[
        ("filter[territory]", &territories.join(",")),
        ("include", "territory,subscriptionPricePoint"),
        ("limit", "200"),
    ]);
    let (data, included) = spec::read_all(client, &format!("{base}/prices"), filters).await?;
    let mut result: BTreeMap<String, Vec<Existing>> = BTreeMap::new();
    for item in &data {
        let attributes = &item["attributes"];
        let row_plan = attributes["planType"].as_str().unwrap_or("UPFRONT");
        if attributes["preserved"] == true || row_plan != plan.unwrap_or("UPFRONT") {
            continue;
        }
        let point = related(item, "subscriptionPricePoint")?;
        let detail = included
            .iter()
            .find(|i| i["type"] == "subscriptionPricePoints" && i["id"] == point)
            .context("App Store Connect returned a price without its price point")?;
        let start = match &attributes["startDate"] {
            Value::Null => None,
            _ => spec::date(attributes, "startDate")?,
        };
        result
            .entry(related(item, "territory")?.to_owned())
            .or_default()
            .push(Existing {
                start,
                point: Point {
                    id: point.to_owned(),
                    price: customer_price(detail)?,
                },
            });
    }
    Ok(result)
}
