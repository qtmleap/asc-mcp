//! Strict argument checks, driven by the published input schema so that the
//! descriptor and the runtime cannot disagree. Everything here runs before HTTP.
use crate::api_tools::resource_segment;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::HashSet;

/// A JSON `null` counts as absent, as in the legacy argument decoding.
pub fn present<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    args.get(key).filter(|v| !v.is_null())
}

pub fn check(schema: &Value, args: &Value) -> Result<()> {
    let object = args.as_object().context("arguments must be an object")?;
    let properties = schema["properties"].as_object().context("tool schema")?;
    for key in schema["required"].as_array().into_iter().flatten() {
        let key = key.as_str().context("tool schema")?;
        ensure!(present(args, key).is_some(), "{key} is required");
    }
    for (key, value) in object {
        let property = properties
            .get(key)
            .with_context(|| format!("unknown argument: {key}"))?;
        if !value.is_null() {
            check_value(key, property, value)?;
        }
    }
    Ok(())
}

fn check_value(key: &str, property: &Value, value: &Value) -> Result<()> {
    match property["type"].as_str() {
        Some("string") => {
            let text = value
                .as_str()
                .with_context(|| format!("{key} must be a string"))?;
            ensure!(!text.trim().is_empty(), "{key} must not be blank");
            if let Some(max) = property["maxLength"].as_u64() {
                ensure!(text.chars().count() as u64 <= max, "{key} is too long");
            }
        }
        Some("boolean") => ensure!(value.is_boolean(), "{key} must be a boolean"),
        Some("integer") => {
            let number = value
                .as_u64()
                .with_context(|| format!("{key} must be a positive integer"))?;
            let min = property["minimum"].as_u64().unwrap_or(0);
            let max = property["maximum"].as_u64().unwrap_or(u64::MAX);
            ensure!(
                (min..=max).contains(&number),
                "{key} must be from {min} to {max}"
            );
        }
        Some("array") => {
            let items = value
                .as_array()
                .with_context(|| format!("{key} must be an array"))?;
            let min = property["minItems"].as_u64().unwrap_or(0);
            let max = property["maxItems"].as_u64().unwrap_or(u64::MAX);
            ensure!(
                (min..=max).contains(&(items.len() as u64)),
                "{key} must contain from {min} to {max} values"
            );
            let mut seen = HashSet::new();
            for item in items {
                check_value(key, &property["items"], item)?;
                ensure!(
                    seen.insert(item.to_string()),
                    "{key} contains a repeated value"
                );
            }
        }
        _ => bail!("unsupported schema for {key}"),
    }
    if let Some(allowed) = property["enum"].as_array() {
        ensure!(
            allowed.contains(value),
            "invalid {key}; expected {}",
            allowed
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(())
}

/// A resource ID restricted to the simple alphabet, safe as one path segment.
pub fn id(value: &Value, key: &str) -> Result<String> {
    let text = value
        .as_str()
        .with_context(|| format!("{key} must be a string"))?;
    ensure!(
        !text.is_empty()
            && text.len() <= 128
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')),
        "invalid {key}"
    );
    resource_segment(text)
}

pub fn linkage(kind: &str, value: &Value, key: &str) -> Result<Value> {
    id(value, key)?;
    Ok(json!({"type": kind, "id": value}))
}

/// A to-one relationship object.
pub fn to_one(kind: &str, value: &Value, key: &str) -> Result<Value> {
    Ok(json!({"data": linkage(kind, value, key)?}))
}

pub fn linkages(kind: &str, values: &Value, key: &str) -> Result<Vec<Value>> {
    values
        .as_array()
        .with_context(|| format!("{key} must be an array"))?
        .iter()
        .map(|value| linkage(kind, value, key))
        .collect()
}
