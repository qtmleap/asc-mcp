//! Schema fragments and a strict validator for the subset of JSON Schema that
//! this module's descriptors use. Errors name the argument, never its value.
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};

const ID: &str = "^[A-Za-z0-9._=-]{1,256}$";
const LOCALE: &str = "^[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8})*$";
const HTTP: &str = "^https?://";

pub fn id(description: &str) -> Value {
    json!({"type":"string","pattern":ID,"description":description})
}
pub fn locale() -> Value {
    json!({"type":"string","pattern":LOCALE,"description":"App Store locale code, e.g. en-US or ja"})
}
pub fn text(description: &str) -> Value {
    json!({"type":"string","minLength":1,"description":description})
}
pub fn text_max(max: usize, description: &str) -> Value {
    json!({"type":"string","minLength":1,"maxLength":max,"description":description})
}
pub fn uri(description: &str) -> Value {
    json!({"type":"string","format":"uri","description":description})
}
pub fn http_url(description: &str) -> Value {
    json!({"type":"string","format":"uri","pattern":HTTP,"description":description})
}
pub fn date_time(description: &str) -> Value {
    json!({"type":"string","format":"date-time","description":description})
}
pub fn flag(description: &str) -> Value {
    json!({"type":"boolean","description":description})
}
pub fn one_of(values: &[&str], description: &str) -> Value {
    json!({"type":"string","enum":values,"description":description})
}
pub fn list(items: Value, min: usize, max: usize, description: &str) -> Value {
    json!({"type":"array","items":items,"minItems":min,"maxItems":max,"description":description})
}
pub fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}
/// Also accept null, which clears the attribute.
pub fn nullable(mut schema: Value) -> Value {
    schema["type"] = json!([schema["type"], "null"]);
    if let Some(values) = schema.get_mut("enum").and_then(Value::as_array_mut) {
        values.push(Value::Null);
    }
    schema
}

fn is_type(name: &str, value: &Value) -> bool {
    match name {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "null" => value.is_null(),
        _ => false,
    }
}
fn matches_pattern(pattern: &str, value: &str) -> Result<bool> {
    Ok(match pattern {
        ID => {
            (1..=256).contains(&value.len())
                && value
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._=-".contains(&c))
                && crate::api_tools::resource_segment(value).is_ok()
        }
        LOCALE => {
            let mut parts = value.split('-');
            parts.next().is_some_and(|first| {
                (2..=3).contains(&first.len()) && first.bytes().all(|c| c.is_ascii_alphabetic())
            }) && parts.all(|part| {
                (2..=8).contains(&part.len()) && part.bytes().all(|c| c.is_ascii_alphanumeric())
            })
        }
        HTTP => value.starts_with("https://") || value.starts_with("http://"),
        _ => bail!("unsupported schema pattern"),
    })
}
fn child(at: &str, key: &str) -> String {
    if at.is_empty() {
        key.to_owned()
    } else {
        format!("{at}.{key}")
    }
}
fn bound(schema: &Value, key: &str, default: u64) -> usize {
    schema[key].as_u64().unwrap_or(default) as usize
}

pub fn check(schema: &Value, value: &Value, at: &str) -> Result<()> {
    let label = if at.is_empty() { "arguments" } else { at };
    let typed = match &schema["type"] {
        Value::String(name) => is_type(name, value),
        Value::Array(names) => names
            .iter()
            .filter_map(Value::as_str)
            .any(|name| is_type(name, value)),
        _ => true,
    };
    ensure!(typed, "{label} has the wrong type");
    if value.is_null() {
        return Ok(());
    }
    if let Some(allowed) = schema["enum"].as_array() {
        ensure!(
            allowed.contains(value),
            "{label} must be one of {}",
            allowed
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    match value {
        Value::String(value) => {
            let length = value.chars().count();
            let (min, max) = (
                bound(schema, "minLength", 0),
                bound(schema, "maxLength", u64::MAX),
            );
            ensure!(length >= min, "{label} must not be empty");
            ensure!(
                length <= max,
                "{label} has {length} characters; the limit is {max}"
            );
            if let Some(pattern) = schema["pattern"].as_str() {
                ensure!(matches_pattern(pattern, value)?, "{label} is not valid");
            }
            match schema["format"].as_str() {
                Some("uri") => ensure!(
                    url::Url::parse(value).is_ok(),
                    "{label} must be an absolute URL"
                ),
                Some("date-time") => ensure!(
                    chrono::DateTime::parse_from_rfc3339(value).is_ok(),
                    "{label} must be an RFC 3339 date-time with an offset"
                ),
                _ => {}
            }
        }
        Value::Number(number) => {
            let number = number.as_f64().unwrap_or(f64::NAN);
            ensure!(
                schema["minimum"].as_f64().is_none_or(|min| number >= min)
                    && schema["maximum"].as_f64().is_none_or(|max| number <= max),
                "{label} is out of range"
            );
        }
        Value::Array(items) => {
            let (min, max) = (
                bound(schema, "minItems", 0),
                bound(schema, "maxItems", u64::MAX),
            );
            ensure!(
                (min..=max).contains(&items.len()),
                "{label} must have {min} to {max} items"
            );
            for (index, item) in items.iter().enumerate() {
                check(&schema["items"], item, &format!("{label}[{index}]"))?;
            }
        }
        Value::Object(map) => {
            for key in schema["required"].as_array().into_iter().flatten() {
                let key = key.as_str().unwrap_or_default();
                ensure!(map.contains_key(key), "{} is required", child(at, key));
            }
            for (key, item) in map {
                match schema["properties"].get(key) {
                    Some(property) => check(property, item, &child(at, key))?,
                    None => bail!("{label} has an unknown field: {}", shown(key)),
                }
            }
        }
        _ => {}
    }
    Ok(())
}
/// Unknown keys come from the caller; keep only a short plain prefix.
fn shown(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(40)
        .collect()
}
