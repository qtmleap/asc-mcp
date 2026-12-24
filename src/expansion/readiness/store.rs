//! Price schedule and territory availability.
use super::{
    Target,
    fetch::{self, Fetch},
    report::Check,
};
use crate::client::ApiClient;
use chrono::{NaiveDate, Utc};
use serde_json::Value;

fn date(price: &Value, key: &str) -> Result<Option<NaiveDate>, String> {
    match &price["attributes"][key] {
        Value::Null => Ok(None),
        value => value
            .as_str()
            .filter(|v| v.len() == 10)
            .and_then(|v| NaiveDate::parse_from_str(v, "%Y-%m-%d").ok())
            .map(Some)
            .ok_or_else(|| format!("a price has an unreadable {key}")),
    }
}

/// Start and end date of a price; an absent bound is open.
fn period(price: &Value) -> Result<(Option<NaiveDate>, Option<NaiveDate>), String> {
    if fetch::id_of(price, "appPrices").is_none() || !price["attributes"].is_object() {
        return Err("a price in the schedule is not readable".into());
    }
    let (start, end) = (date(price, "startDate")?, date(price, "endDate")?);
    if start.zip(end).is_some_and(|(start, end)| start > end) {
        return Err("a price ends before it starts".into());
    }
    Ok((start, end))
}

/// The schedule needs a price in effect on `today`. Any unreadable price makes
/// the result unknown, because it might be the one that matters.
fn active_price(prices: &[Value], today: NaiveDate, check: &mut Check) {
    let periods: Vec<_> = match prices.iter().map(period).collect() {
        Ok(periods) => periods,
        Err(reason) => return check.unknown(reason),
    };
    let started = || {
        periods
            .iter()
            .filter(|(start, _)| start.is_none_or(|start| start <= today))
    };
    if started().any(|(_, end)| end.is_none_or(|end| end > today)) {
    } else if started().any(|(_, end)| *end == Some(today)) {
        check.unknown("the only price in effect ends today");
    } else {
        check.fail("the price schedule has no price in effect today");
    }
}

pub async fn price(client: &ApiClient, target: &Target) -> Check {
    let mut check = Check::new(
        "price",
        &["list_app_price_points", "set_app_price_schedule"],
    );
    let path = format!("/v1/apps/{}/appPriceSchedule", target.app_segment);
    match fetch::get(client, &path, &[]).await {
        Fetch::Missing => check.fail("no price schedule"),
        Fetch::Unreadable(reason) => check.unknown(reason),
        Fetch::Found(value) => {
            let prices = match fetch::child(
                "/v1/appPriceSchedules",
                &value["data"]["id"],
                "/manualPrices",
            ) {
                Ok(path) => fetch::list(client, &path, &[]).await,
                Err(reason) => Err(reason),
            };
            match prices {
                Ok(items) if items.is_empty() => check.fail("the price schedule has no price"),
                Ok(items) => active_price(&items, Utc::now().date_naive(), &mut check),
                Err(reason) => check.unknown(reason),
            }
        }
    }
    check
}

pub async fn availability(client: &ApiClient, target: &Target) -> Check {
    let mut check = Check::new("availability", &["create_app_availability"]);
    let path = format!("/v1/apps/{}/appAvailabilityV2", target.app_segment);
    match fetch::get(client, &path, &[]).await {
        Fetch::Missing => check.fail("availability is not set up"),
        Fetch::Unreadable(reason) => check.unknown(reason),
        Fetch::Found(value) => {
            let territories = match fetch::child(
                "/v2/appAvailabilities",
                &value["data"]["id"],
                "/territoryAvailabilities",
            ) {
                Ok(path) => fetch::list(client, &path, &[]).await,
                Err(reason) => Err(reason),
            };
            match territories {
                Err(reason) => check.unknown(reason),
                Ok(items) => {
                    let flag = |want: Option<bool>| {
                        items
                            .iter()
                            .any(|t| t["attributes"]["available"].as_bool() == want)
                    };
                    if flag(Some(true)) {
                    } else if flag(None) {
                        check.unknown("territory availability is not readable");
                    } else {
                        check.fail("the app is available in no territory");
                    }
                }
            }
        }
    }
    check
}
