//! Previews for app availability and the app price schedule.
use super::plan::{self, Plan, get, included, linked, list, optional, pick, shown, text};
use crate::client::ApiClient;
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub async fn availability(client: &ApiClient, args: &Value) -> Result<Plan> {
    let app_id = text(args, "app_id")?;
    let request = plan::request("create_app_availability", args)?;
    let body = request.body.as_ref().unwrap_or(&Value::Null);
    if !body["data"]["relationships"]["territoryAvailabilities"]["data"].is_array() {
        bail!("territory_ids is required: list every territory where the app should be available");
    }
    let requested: BTreeSet<&str> = args["territory_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let app = plan::app(client, app_id).await?;
    // 404 means no availability is set yet; the app itself was found above.
    let existing = optional(
        get(
            client,
            &plan::path("v1/apps", app_id, "/appAvailabilityV2")?,
            &[],
        )
        .await,
    )?;
    let mut available = BTreeSet::new();
    let mut pre_order = BTreeSet::new();
    let mut current = Value::Null;
    if let Some(existing) = &existing {
        let id = existing["data"]["id"]
            .as_str()
            .ok_or_else(|| anyhow!("App Store Connect returned no availability ID"))?;
        let territories = list(
            client,
            &plan::path("v2/appAvailabilities", id, "/territoryAvailabilities")?,
            &[("include", "territory")],
        )
        .await?;
        for item in plan::rows(&territories) {
            let territory = linked(item, "territory")
                .ok_or_else(|| anyhow!("App Store Connect returned an unnamed territory"))?
                .to_owned();
            if item["attributes"]["preOrderEnabled"] == true {
                pre_order.insert(territory.clone());
            }
            if item["attributes"]["available"] == true {
                available.insert(territory);
            }
        }
        current = pick(&existing["data"], &["availableInNewTerritories"]);
        current["available_territories"] = json!(available);
        current["pre_order_territories"] = json!(pre_order);
    }
    let added: Vec<_> = requested
        .iter()
        .filter(|id| !available.contains(**id))
        .collect();
    let not_listed: Vec<_> = available
        .iter()
        .filter(|id| !requested.contains(id.as_str()))
        .collect();
    let mut warnings = Vec::new();
    if !not_listed.is_empty() {
        warnings.push(format!(
            "The app is available in {} territories that the request does not list. The request posts a new availability set, so expect the app to leave sale there.",
            not_listed.len()
        ));
    }
    if !pre_order.is_empty() {
        warnings.push(
            "Some territories have a pre-order, and the request carries no pre-order settings."
                .to_owned(),
        );
    }
    Ok(Plan {
        target: json!({"app": app}),
        current: json!({"availability": current}),
        change: json!({
            "action": "replace the app's territory availability",
            "available_in_new_territories": body["data"]["attributes"]["availableInNewTerritories"],
            "requested_territory_count": requested.len(),
            "territories_added": added,
            "territories_no_longer_listed": not_listed,
        }),
        requests: vec![shown(&request)],
        warnings,
        bound: Value::Null,
    })
}

fn price(body: &Value, item: &Value) -> Value {
    let point = included(body, item, "appPricePoint");
    let mut out = pick(item, &["startDate", "endDate"]);
    out["territory"] = json!(linked(item, "territory"));
    out["price_point"] = json!(linked(item, "appPricePoint"));
    out["customer_price"] = point["attributes"]["customerPrice"].clone();
    out
}

pub async fn schedule(client: &ApiClient, args: &Value) -> Result<Plan> {
    let (app_id, base) = (text(args, "app_id")?, text(args, "base_territory_id")?);
    let request = plan::request("set_app_price_schedule", args)?;
    let app = plan::app(client, app_id).await?;
    let existing = optional(
        get(
            client,
            &plan::path("v1/apps", app_id, "/appPriceSchedule")?,
            &[("include", "baseTerritory")],
        )
        .await,
    )?;
    let mut current = Value::Null;
    if let Some(existing) = &existing {
        let id = existing["data"]["id"]
            .as_str()
            .ok_or_else(|| anyhow!("App Store Connect returned no price schedule ID"))?;
        let manual = list(
            client,
            &plan::path("v1/appPriceSchedules", id, "/manualPrices")?,
            &[("include", "appPricePoint,territory")],
        )
        .await?;
        let mut prices: Vec<_> = plan::rows(&manual)
            .map(|item| price(&manual, item))
            .collect();
        prices.sort_by_key(|item| item["id"].as_str().unwrap_or_default().to_owned());
        current = json!({
            "id": id,
            "base_territory": linked(&existing["data"], "baseTerritory"),
            "manual_prices": prices,
        });
    }
    let mut proposed = Vec::new();
    let mut base_priced = false;
    let prices = args["prices"].as_array().cloned().unwrap_or_default();
    let ids = prices
        .iter()
        .map(|item| text(item, "price_point_id"))
        .collect::<Result<Vec<_>>>()?;
    let points = plan::resources(
        client,
        "v3",
        "appPricePoints",
        &ids,
        &[("include", "app,territory")],
    )
    .await?;
    for ((item, id), body) in prices.iter().zip(&ids).zip(&points) {
        let point = &body["data"];
        if linked(point, "app") != Some(app_id) {
            bail!("price point {id} does not belong to app_id; nothing was sent");
        }
        let territory = linked(point, "territory");
        base_priced |= territory == Some(base);
        proposed.push(json!({
            "price_point": id,
            "territory": territory,
            "currency": included(body, point, "territory")["attributes"]["currency"],
            "customer_price": point["attributes"]["customerPrice"],
            "start_date": item["start_date"],
            "end_date": item["end_date"],
        }));
    }
    let mut warnings = vec!["This replaces the whole price schedule, including scheduled prices that are not listed. Territories without a manual price follow the base territory.".to_owned()];
    if !base_priced {
        warnings.push(format!(
            "No listed price is for the base territory {base}; Apple may reject the schedule."
        ));
    }
    Ok(Plan {
        target: json!({"app": app, "resolved_price_points": proposed}),
        current: json!({"price_schedule": current}),
        change: json!({"action": "replace the app's price schedule", "base_territory": base, "manual_price_count": proposed.len()}),
        requests: vec![shown(&request)],
        warnings,
        bound: Value::Null,
    })
}
