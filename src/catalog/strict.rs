//! Argument validation against an advertised descriptor.
//!
//! JSON null still means "omitted", and an empty string still leaves an
//! optional argument unset, as in the Go server. Everything else that the
//! schema does not describe is an error, so nothing is dropped silently.
use super::schema;
use anyhow::{Result, bail};
use serde_json::{Map, Value};

const MAX_SHOWN_KEYS: usize = 15;

fn normal(key: &str) -> String {
    key.chars()
        .filter(char::is_ascii_alphanumeric)
        .take(80)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, left) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, right) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (above + 1)
                .min(row[j] + 1)
                .min(diagonal + usize::from(left != *right));
            diagonal = above;
        }
    }
    row[b.len()]
}

/// The closest allowed key, ignoring case and separators. A key that is only
/// the start or end of one allowed key (`id` for `app_id`) also matches.
pub(super) fn nearest<'a>(key: &str, allowed: &[&'a str]) -> Option<&'a str> {
    let wanted = normal(key);
    if wanted.is_empty() {
        return None;
    }
    let best = allowed
        .iter()
        .map(|candidate| (distance(&wanted, &normal(candidate)), *candidate))
        .min()?;
    if best.0 <= (wanted.len() / 3).max(1) && best.0 < wanted.len() {
        return Some(best.1);
    }
    let mut partial = allowed.iter().filter(|candidate| {
        let candidate = normal(candidate);
        wanted.len() >= 2 && (candidate.ends_with(&wanted) || candidate.starts_with(&wanted))
    });
    match (partial.next(), partial.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    }
}

fn shown(key: &str) -> String {
    format!("{:?}", key.chars().take(64).collect::<String>())
}

fn list(values: &[&str]) -> String {
    if values.len() <= MAX_SHOWN_KEYS {
        return values.join(", ");
    }
    format!(
        "{}, … ({} in total)",
        values[..MAX_SHOWN_KEYS].join(", "),
        values.len()
    )
}

fn unknown(tool: &str, path: &str, key: &str, allowed: &[&str]) -> String {
    let place = if path.is_empty() {
        format!("unknown argument {} for {tool}", shown(key))
    } else {
        format!("unknown key {} in {path} for {tool}", shown(key))
    };
    if path.is_empty()
        && let Some(advice) = schema::advice(tool, key)
    {
        return format!("{place}: {advice}");
    }
    if let Some(suggestion) = nearest(key, allowed) {
        return format!("{place}; did you mean {suggestion:?}?");
    }
    if allowed.is_empty() {
        return format!("{place}; it takes no arguments");
    }
    format!("{place}; allowed: {}", list(allowed))
}

fn has_type(kind: Option<&str>, value: &Value) -> bool {
    match kind {
        Some("string") => value.is_string(),
        Some("boolean") => value.is_boolean(),
        Some("integer") => value.is_i64() || value.is_u64(),
        Some("number") => value.is_number(),
        Some("array") => value.is_array(),
        Some("object") => value.is_object(),
        _ => true,
    }
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

fn check_object(tool: &str, path: &str, spec: &Value, object: &Map<String, Value>) -> Result<()> {
    let empty = Map::new();
    let properties = spec["properties"].as_object().unwrap_or(&empty);
    let rest = &spec["additionalProperties"];
    if *rest == false {
        let allowed: Vec<&str> = properties.keys().map(String::as_str).collect();
        if let Some(key) = object.keys().find(|key| !properties.contains_key(*key)) {
            bail!(unknown(tool, path, key, &allowed));
        }
    }
    for key in spec["required"].as_array().into_iter().flatten() {
        let Some(key) = key.as_str() else { continue };
        if object
            .get(key)
            .is_none_or(|value| value.is_null() || value.as_str() == Some(""))
        {
            bail!("{} is required", join(path, key));
        }
    }
    for (key, value) in object {
        let property = properties.get(key).or(rest.is_object().then_some(rest));
        if let Some(property) = property {
            let shown_key = key.chars().take(64).collect::<String>();
            check_value(tool, &join(path, &shown_key), property, value)?;
        }
    }
    Ok(())
}

fn check_value(tool: &str, path: &str, spec: &Value, value: &Value) -> Result<()> {
    if value.is_null() {
        return Ok(());
    }
    if !has_type(spec["type"].as_str(), value) {
        bail!("invalid argument type for {path}");
    }
    if let Some(allowed) = spec["enum"].as_array()
        && value.as_str() != Some("")
        && !allowed.contains(value)
    {
        let allowed: Vec<&str> = allowed.iter().filter_map(Value::as_str).collect();
        bail!("invalid {path}; expected {}", list(&allowed));
    }
    if let Some(items) = value.as_array() {
        if spec["minItems"]
            .as_u64()
            .is_some_and(|minimum| (items.len() as u64) < minimum)
        {
            bail!("{path} must not be empty");
        }
        let item_spec = &spec["items"];
        if item_spec["type"] == "string" && items.iter().any(|item| !item.is_string()) {
            bail!("{path} must contain strings");
        }
        for (index, item) in items.iter().enumerate() {
            check_value(tool, &format!("{path}[{index}]"), item_spec, item)?;
        }
    }
    if let Some(object) = value.as_object() {
        check_object(tool, path, spec, object)?;
    }
    Ok(())
}

/// Validates `args` against a full tool descriptor (`name` and `inputSchema`).
/// Pass the final descriptor: arguments added to it are then accepted.
pub fn validate_schema(tool: &Value, args: &Value) -> Result<()> {
    let name = tool["name"].as_str().unwrap_or("this tool");
    let Some(object) = args.as_object() else {
        bail!("arguments must be an object")
    };
    check_object(name, "", &tool["inputSchema"], object)
}

/// Rules that only the request compiler can apply: filters that Apple requires
/// on the first page, and the attribute names inside `fields`.
pub(super) fn check_query(name: &str, args: &Value) -> Result<()> {
    let generated = schema::generated();
    let Some(facts) = generated.tools.get(name) else {
        return Ok(());
    };
    if args["cursor"].as_str().is_none_or(str::is_empty) {
        for key in &facts.filter_required {
            if args["filter"][key].as_array().is_none_or(Vec::is_empty) {
                bail!("filter.{key} is required unless cursor is given");
            }
        }
    }
    for (kind, wanted) in args["fields"].as_object().into_iter().flatten() {
        let Some(known) = generated.fields.get(kind) else {
            continue;
        };
        let known: Vec<&str> = known.iter().map(String::as_str).collect();
        for field in wanted.as_array().into_iter().flatten() {
            if let Some(field) = field.as_str()
                && !known.contains(&field)
            {
                bail!(unknown(name, &format!("fields.{kind}"), field, &known));
            }
        }
    }
    Ok(())
}
