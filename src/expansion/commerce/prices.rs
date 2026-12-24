//! `set_subscription_prices`: preview with GETs, then one POST per territory.
use super::{
    confirm,
    price_reads::{Existing, Point, existing_prices, new_points, query},
    spec::{self, PLAN_TYPES, annotations, id, known_keys, relation, territory},
};
use crate::{api_tools::resource_segment, client::ApiClient};
use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::{NaiveDate, Utc};
use serde_json::{Value, json};
use std::{
    cmp::Ordering,
    time::{Duration, Instant},
};

pub const NAME: &str = "set_subscription_prices";
const MAX_PRICES: usize = 50;
/// No new write starts after this, so the 180-second dispatch timeout cannot
/// cut a batch short without a report.
const WRITE_BUDGET: Duration = Duration::from_secs(110);

pub fn tool() -> Value {
    json!({"name":NAME,"title":"Set Subscription Prices",
        "description":"Set or schedule subscription prices, in two steps. The default dry_run sends no write and returns, per territory, the currency, old price, new price and the effect on existing subscribers, plus a confirmation_token valid for 15 minutes. Show the preview to the user, then repeat the same arguments with dry_run=false and the token. The token proves a preview, not approval. Prices are written one territory at a time; if one fails the rest are not sent, and a new dry run shows what remains. Get price points from list_subscription_price_points or list_subscription_price_point_equalizations.",
        "inputSchema":{"type":"object","additionalProperties":false,"required":["subscription_id","prices"],"properties":{
            "subscription_id":spec::id_schema("Subscription ID."),
            "prices":{"type":"array","minItems":1,"maxItems":MAX_PRICES,"description":"One entry per territory.","items":{"type":"object","additionalProperties":false,"required":["territory_id","price_point_id"],"properties":{
                "territory_id":spec::territory_schema(),
                "price_point_id":spec::id_schema("Price point of this subscription in that territory.")}}},
            "start_date":{"type":"string","format":"date","description":"First day of the new prices (YYYY-MM-DD). Omit for an immediate or initial price."},
            "preserve_current_price":{"type":"boolean","description":"Required when a price goes up. true: existing subscribers keep their price. false: they move to the new price. Apple does not allow true for a decrease."},
            "plan_type":{"type":"string","enum":PLAN_TYPES,"description":"Plan the prices apply to. Without it, UPFRONT prices are compared."},
            "dry_run":{"type":"boolean","default":true},
            "confirmation_token":{"type":"string","description":"Token from the dry run; required when dry_run is false."}}},
        "annotations":annotations("Set Subscription Prices", false, true, false)})
}

struct Args<'a> {
    subscription: &'a str,
    prices: Vec<(&'a str, &'a str)>,
    start: Option<NaiveDate>,
    preserve: Option<bool>,
    plan: Option<&'a str>,
    token: Option<&'a str>,
}
fn boolean(args: &Value, key: &str) -> Result<Option<bool>> {
    args.get(key)
        .map(|v| {
            v.as_bool()
                .with_context(|| format!("{key} must be a boolean"))
        })
        .transpose()
}
fn parse(args: &Value) -> Result<Args<'_>> {
    known_keys(
        args,
        &[
            "subscription_id",
            "prices",
            "start_date",
            "preserve_current_price",
            "plan_type",
            "dry_run",
            "confirmation_token",
        ],
    )?;
    let list = args["prices"]
        .as_array()
        .filter(|p| !p.is_empty() && p.len() <= MAX_PRICES)
        .with_context(|| format!("prices must be an array of 1 to {MAX_PRICES} entries"))?;
    let mut prices: Vec<(&str, &str)> = Vec::new();
    for (index, price) in list.iter().enumerate() {
        known_keys(price, &["territory_id", "price_point_id"])
            .with_context(|| format!("invalid prices[{index}]"))?;
        let place = territory(price, "territory_id")?;
        ensure!(
            prices.iter().all(|(t, _)| *t != place),
            "territory {place} is listed twice"
        );
        prices.push((place, id(price, "price_point_id")?));
    }
    let plan = args
        .get("plan_type")
        .map(|v| {
            v.as_str()
                .filter(|s| PLAN_TYPES.contains(s))
                .context("plan_type must be MONTHLY or UPFRONT")
        })
        .transpose()?;
    let dry_run = boolean(args, "dry_run")?.unwrap_or(true);
    let token = args.get("confirmation_token").and_then(Value::as_str);
    ensure!(
        dry_run != token.is_some(),
        "confirmation_token is required with dry_run=false and not allowed otherwise"
    );
    Ok(Args {
        subscription: id(args, "subscription_id")?,
        prices,
        start: spec::date(args, "start_date")?,
        preserve: boolean(args, "preserve_current_price")?,
        plan,
        token,
    })
}

fn compare(old: &str, new: &str) -> Result<Ordering> {
    let number = |s: &str| s.parse::<f64>().ok().filter(|n| n.is_finite());
    number(old)
        .zip(number(new))
        .and_then(|(old, new)| new.partial_cmp(&old))
        .context("App Store Connect returned a price that is not a number")
}
struct Change {
    territory: String,
    view: Value,
    /// `None` when the requested price is already in place.
    body: Option<Value>,
}
fn change(
    args: &Args<'_>,
    today: NaiveDate,
    place: &str,
    new: &Point,
    currency: &str,
    existing: &[Existing],
) -> Result<Change> {
    // Checked first: comparing only with the earlier price would hide a
    // different price that already starts on the requested day.
    if let Some(start) = args.start
        && let Some(other) = existing
            .iter()
            .find(|e| e.start == Some(start) && e.point.id != new.id)
    {
        bail!(
            "{place} already has a different price ({}) starting {start}; delete it with delete_subscription_price (ID from list_subscription_prices) or choose another start_date",
            other.point.price
        );
    }
    // The price this change replaces: the latest one in force before it starts.
    let old = existing
        .iter()
        .filter(|e| {
            e.start
                .is_none_or(|d| d <= today || args.start.is_some_and(|s| d < s))
        })
        .max_by_key(|e| e.start);
    let same_start = args.start.is_some()
        && existing
            .iter()
            .any(|e| e.start == args.start && e.point.id == new.id);
    let direction = old
        .map(|o| compare(&o.point.price, &new.price))
        .transpose()?;
    let unchanged = same_start || old.is_some_and(|o| o.point.id == new.id);
    let mut attributes = json!({});
    let (kind, effect) = match direction {
        _ if unchanged => ("NONE", "Already set; nothing will be sent."),
        None => ("INITIAL", "No current price in this territory."),
        Some(Ordering::Greater) => {
            let preserve = args.preserve.with_context(|| {
                format!("the price goes up in {place}; set preserve_current_price to say whether existing subscribers keep their price")
            })?;
            attributes["preserveCurrentPrice"] = json!(preserve);
            if preserve {
                ("INCREASE", "Existing subscribers keep their current price.")
            } else {
                (
                    "INCREASE",
                    "Existing subscribers move to the new price; Apple may require notice or consent.",
                )
            }
        }
        Some(Ordering::Less) => {
            ensure!(
                args.preserve != Some(true),
                "the price goes down in {place}; Apple does not preserve prices on a decrease, so send it separately without preserve_current_price"
            );
            ("DECREASE", "Existing subscribers move to the lower price.")
        }
        Some(Ordering::Equal) => (
            "SAME_AMOUNT",
            "The amount stays the same with a different price point.",
        ),
    };
    if let Some(start) = args.start {
        attributes["startDate"] = json!(start.to_string());
    }
    if let Some(plan) = args.plan {
        attributes["planType"] = json!(plan);
    }
    let scheduled: Vec<Value> = existing
        .iter()
        .filter(|e| e.start.is_some_and(|d| d > today))
        .map(|e| json!({"start_date":e.start.map(|d| d.to_string()),"price":e.point.price}))
        .collect();
    let view = json!({"territory":place,"currency":currency,"old_price":old.map(|o| &o.point.price),
        "new_price":new.price,"price_point_id":new.id,"change":kind,"existing_subscribers":effect,
        "already_scheduled":scheduled});
    let body = json!({"data":{"type":"subscriptionPrices","attributes":attributes,"relationships":{
        "subscription":relation("subscriptions", args.subscription),
        "territory":relation("territories", place),
        "subscriptionPricePoint":relation("subscriptionPricePoints", &new.id)}}});
    Ok(Change {
        territory: place.to_owned(),
        view,
        body: (!unchanged).then_some(body),
    })
}

pub async fn call(client: &ApiClient, args: &Value) -> Result<Value> {
    let started = Instant::now();
    let args = parse(args)?;
    let base = format!("/v1/subscriptions/{}", resource_segment(args.subscription)?);
    let subscription = client
        .request(
            "GET",
            &base,
            query(&[("fields[subscriptions]", "name,productId,state")]),
            None,
        )
        .await?;
    let (points, currencies) = new_points(client, &base, &args.prices, args.plan).await?;
    let existing = existing_prices(client, &base, &args.prices, args.plan).await?;
    let today = Utc::now().date_naive();
    let changes = args
        .prices
        .iter()
        .map(|(place, _)| {
            let new = points.get(*place).context("missing price point")?;
            let rows = existing.get(*place).map(Vec::as_slice).unwrap_or_default();
            let currency = currencies
                .get(*place)
                .with_context(|| format!("App Store Connect returned no currency for {place}"))?;
            change(&args, today, place, new, currency, rows)
        })
        .collect::<Result<Vec<_>>>()?;
    let views: Vec<&Value> = changes.iter().map(|c| &c.view).collect();
    let writes: Vec<(&str, &Value)> = changes
        .iter()
        .filter_map(|c| Some((c.territory.as_str(), c.body.as_ref()?)))
        .collect();
    let attributes = &subscription["data"]["attributes"];
    let mut result = json!({"subscription":{"id":args.subscription,"name":attributes["name"],
        "product_id":attributes["productId"],"state":attributes["state"]},
        "start_date":args.start.map(|d| d.to_string()),"plan_type":args.plan,"changes":views});
    // Covers the observed prices as well as the request, so either changing
    // invalidates the token.
    let bound = json!([result, writes]).to_string();
    let Some(token) = args.token else {
        result["dry_run"] = json!(true);
        result["requests"] = writes
            .iter()
            .map(|(_, body)| json!({"method":"POST","path":"/v1/subscriptionPrices","body":body}))
            .collect();
        if writes.is_empty() {
            result["status"] = json!("no_changes");
        } else {
            result["status"] = json!("preview");
            result["confirmation_token"] = json!(confirm::issue(&bound, confirm::now()?)?);
            result["token_expires_in_seconds"] = json!(confirm::TTL_SECONDS);
        }
        return Ok(result);
    };
    confirm::consume(token, &bound, confirm::now()?)?;
    apply(client, &writes, started).await?;
    result["dry_run"] = json!(false);
    result["status"] = json!("applied");
    Ok(result)
}
async fn apply(client: &ApiClient, writes: &[(&str, &Value)], started: Instant) -> Result<()> {
    for (index, (place, body)) in writes.iter().enumerate() {
        let names = |part: &[(&str, &Value)]| match part {
            [] => "none".to_owned(),
            _ => part.iter().map(|(t, _)| *t).collect::<Vec<_>>().join(", "),
        };
        let done = names(&writes[..index]);
        if started.elapsed() > WRITE_BUDGET {
            bail!(
                "stopped to stay within the time limit. Applied: {done}. Not sent: {}. Run a new dry run with the same prices to continue",
                names(&writes[index..])
            );
        }
        let sent = client
            .request(
                "POST",
                "/v1/subscriptionPrices",
                Vec::new(),
                Some((*body).clone()),
            )
            .await;
        if let Err(e) = sent {
            let outcome = if spec::rejected(&e) {
                "rejected"
            } else {
                "outcome uncertain"
            };
            let text = format!(
                "price for {place}: {outcome}. Applied: {done}. Not sent: {}. Run a new dry run to see the current prices before retrying",
                names(&writes[index + 1..])
            );
            return Err(
                if e.downcast_ref::<crate::api_error::ApiError>().is_some() {
                    e.context(text)
                } else {
                    anyhow!("{text}: {e}")
                },
            );
        }
    }
    Ok(())
}
