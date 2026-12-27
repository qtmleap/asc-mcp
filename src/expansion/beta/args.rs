//! Argument validation and request shaping shared by the beta tools.
use crate::{api_tools::resource_segment, client::ApiClient};
use anyhow::{Result, anyhow, bail, ensure};
use serde_json::{Map, Value, json};
use url::Url;

/// Enforce a descriptor's `inputSchema`: unknown keys, required keys, types,
/// enums, bounds and array items. Null is never accepted.
pub fn check(schema: &Value, arguments: &Value) -> Result<()> {
    let object = arguments
        .as_object()
        .ok_or_else(|| anyhow!("arguments must be an object"))?;
    let properties = &schema["properties"];
    for key in schema["required"].as_array().into_iter().flatten() {
        let key = key.as_str().unwrap_or_default();
        ensure!(object.contains_key(key), "{key} is required");
    }
    for (key, value) in object {
        let Some(property) = properties.get(key) else {
            bail!("unknown argument: {key}");
        };
        check_value(key, property, value)?;
    }
    Ok(())
}

pub fn check_value(key: &str, property: &Value, value: &Value) -> Result<()> {
    match property["type"].as_str() {
        Some("boolean") => ensure!(value.is_boolean(), "{key} must be a boolean"),
        Some("integer") => {
            let number = value
                .as_i64()
                .ok_or_else(|| anyhow!("{key} must be an integer"))?;
            if let Some(minimum) = property["minimum"].as_i64() {
                ensure!(number >= minimum, "{key} must be at least {minimum}");
            }
            if let Some(maximum) = property["maximum"].as_i64() {
                ensure!(number <= maximum, "{key} must be at most {maximum}");
            }
        }
        Some("string") => {
            let text = value
                .as_str()
                .ok_or_else(|| anyhow!("{key} must be a string"))?;
            if property["minLength"].as_u64().is_some_and(|n| n > 0) {
                ensure!(!text.trim().is_empty(), "{key} must not be blank");
            }
            if let Some(allowed) = property["enum"].as_array() {
                ensure!(
                    allowed.contains(value),
                    "{key} must be one of {}",
                    Value::Array(allowed.clone())
                );
            }
        }
        Some("array") => {
            let items = value
                .as_array()
                .ok_or_else(|| anyhow!("{key} must be an array"))?;
            ensure!(!items.is_empty(), "{key} must not be empty");
            for (index, item) in items.iter().enumerate() {
                check_value(key, &property["items"], item)?;
                ensure!(!items[..index].contains(item), "{key} has a duplicate ID");
            }
        }
        _ => {}
    }
    Ok(())
}

/// A validated resource ID, unencoded, for request bodies and query values.
pub fn id<'a>(arguments: &'a Value, key: &str) -> Result<&'a str> {
    let value = arguments[key]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| anyhow!("{key} is required"))?;
    resource_segment(value)?;
    Ok(value)
}

/// A validated resource ID, percent-encoded for use as one path segment.
pub fn segment(arguments: &Value, key: &str) -> Result<String> {
    resource_segment(id(arguments, key)?)
}

pub fn linkages(kind: &str, arguments: &Value, key: &str) -> Result<Value> {
    let mut data = Vec::new();
    for value in arguments[key].as_array().into_iter().flatten() {
        let value = value
            .as_str()
            .ok_or_else(|| anyhow!("{key} must contain strings"))?;
        resource_segment(value)?;
        data.push(json!({"type":kind,"id":value}));
    }
    ensure!(!data.is_empty(), "{key} must not be empty");
    Ok(json!({"data":data}))
}

/// Copy present arguments to Apple attribute names, keeping `false`.
pub fn attributes(arguments: &Value, fields: &[(&str, &str)]) -> Map<String, Value> {
    fields
        .iter()
        .filter_map(|(argument, apple)| {
            arguments
                .get(*argument)
                .filter(|value| !value.is_null())
                .map(|value| ((*apple).to_owned(), value.clone()))
        })
        .collect()
}

/// One page of a collection. A cursor must name the same collection path, so it
/// cannot be used to read another endpoint.
pub async fn page(
    client: &ApiClient,
    path: &str,
    arguments: &Value,
    query: Vec<(String, String)>,
) -> Result<Value> {
    let Some(cursor) = arguments["cursor"].as_str() else {
        let mut query = query;
        if let Some(limit) = arguments["limit"].as_u64() {
            query.push(("limit".into(), limit.to_string()));
        }
        return client.request("GET", path, query, None).await;
    };
    ensure!(
        arguments.get("limit").is_none() && query.is_empty(),
        "cursor cannot be combined with limit or filters"
    );
    let url = Url::parse(cursor).map_err(|_| anyhow!("invalid pagination cursor"))?;
    ensure!(
        url.path() == path,
        "pagination cursor does not belong to this collection"
    );
    client.request("GET", url.as_str(), Vec::new(), None).await
}
