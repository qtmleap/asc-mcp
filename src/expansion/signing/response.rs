//! Shared reads, pagination and response shaping.
use crate::client::ApiClient;
use anyhow::{Result, anyhow, bail, ensure};
use serde_json::Value;
use std::collections::HashSet;
use url::Url;

/// Apple's largest page for the collections read here.
const PAGE_SIZE: &str = "200";
const MAX_PAGES: usize = 50;

/// Remove `certificateContent` from every certificate resource in a response.
pub fn strip_content(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if map.get("type").and_then(Value::as_str) == Some("certificates")
                && let Some(attributes) = map.get_mut("attributes").and_then(Value::as_object_mut)
            {
                attributes.remove("certificateContent");
            }
            map.values_mut().for_each(strip_content);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_content),
        _ => {}
    }
}

pub async fn get(client: &ApiClient, path: &str, query: Vec<(String, String)>) -> Result<Value> {
    client.request("GET", path, query, None).await
}

/// One page of a collection. A cursor must point at the same collection, so it
/// cannot be used to read another endpoint.
pub async fn list(
    client: &ApiClient,
    path: &str,
    arguments: &Value,
    filters: &[(&str, &str)],
) -> Result<Value> {
    let Some(cursor) = arguments["cursor"].as_str() else {
        let limit = arguments["limit"].as_u64().unwrap_or(50);
        let mut query = vec![("limit".to_owned(), limit.to_string())];
        for (argument, apple) in filters {
            if let Some(value) = arguments[*argument].as_str() {
                query.push(((*apple).to_owned(), value.to_owned()));
            }
        }
        return get(client, path, query).await;
    };
    ensure!(
        arguments.get("limit").is_none() && filters.iter().all(|f| arguments.get(f.0).is_none()),
        "cursor cannot be combined with limit or filters"
    );
    get(client, &same_collection(cursor, path)?, Vec::new()).await
}

fn same_collection(cursor: &str, path: &str) -> Result<String> {
    let url = Url::parse(cursor).map_err(|_| anyhow!("invalid pagination cursor"))?;
    ensure!(
        url.path() == path,
        "pagination cursor does not belong to this collection"
    );
    Ok(url.into())
}

/// Every resource of a collection. Anything that suggests a missing or shifted
/// page is an error, so a confirmation never rests on a partial list.
pub async fn list_all(
    client: &ApiClient,
    path: &str,
    fields: &[(&str, &str)],
) -> Result<Vec<Value>> {
    let mut query = vec![("limit".to_owned(), PAGE_SIZE.to_owned())];
    query.extend(fields.iter().map(|(k, v)| ((*k).into(), (*v).into())));
    let mut target = path.to_owned();
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    for _ in 0..MAX_PAGES {
        let mut page = get(client, &target, std::mem::take(&mut query)).await?;
        let Value::Array(data) = page["data"].take() else {
            bail!("incomplete response from {path}: data is not a list");
        };
        for item in data {
            let id = item["id"].as_str().ok_or_else(|| {
                anyhow!("incomplete response from {path}: resource without an ID")
            })?;
            ensure!(
                seen.insert(id.to_owned()),
                "{path} changed while it was read; try again"
            );
            items.push(item);
        }
        match &page["links"]["next"] {
            Value::String(next) => target = same_collection(next, path)?,
            Value::Null => {
                let paging = &page["meta"]["paging"];
                ensure!(
                    paging["nextCursor"].is_null()
                        && paging["total"]
                            .as_u64()
                            .is_none_or(|total| total <= items.len() as u64),
                    "incomplete response from {path}: more resources exist than were returned"
                );
                return Ok(items);
            }
            _ => bail!("incomplete response from {path}: invalid next link"),
        }
    }
    bail!("{path} has more pages than can be read; nothing was changed")
}
