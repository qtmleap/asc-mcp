//! Minimal validator over the bundled Apple OpenAPI document. Stricter than the
//! document in one way: keys that a schema does not declare are rejected.
use serde_json::Value;
use std::sync::OnceLock;

fn spec() -> &'static Value {
    static SPEC: OnceLock<Value> = OnceLock::new();
    SPEC.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../doc/references/apple-asc/openapi.oas.json"
        ))
        .expect("bundled Apple OpenAPI document")
    })
}

fn resolve(schema: &'static Value) -> &'static Value {
    match schema["$ref"].as_str() {
        Some(reference) => resolve(
            spec()
                .pointer(reference.trim_start_matches('#'))
                .expect("schema reference"),
        ),
        None => schema,
    }
}

/// The path item whose template matches `path`, preferring literal segments.
fn path_item(path: &str) -> Option<&'static Value> {
    let wanted: Vec<&str> = path.split('/').collect();
    spec()["paths"]
        .as_object()?
        .iter()
        .filter(|(template, _)| {
            let parts: Vec<&str> = template.split('/').collect();
            parts.len() == wanted.len()
                && parts
                    .iter()
                    .zip(&wanted)
                    .all(|(t, w)| t == w || (t.starts_with('{') && !w.is_empty()))
        })
        .min_by_key(|(template, _)| template.matches('{').count())
        .map(|(_, item)| item)
}

/// `Err` explains why Apple's published contract does not allow this request.
pub fn check_request(
    method: &str,
    path: &str,
    query: &[(String, String)],
    body: Option<&Value>,
) -> Result<(), String> {
    let item = path_item(path).ok_or_else(|| format!("no such Apple path: {path}"))?;
    let operation = &item[method.to_ascii_lowercase()];
    if operation.is_null() {
        return Err(format!("Apple does not define {method} {path}"));
    }
    let declared: Vec<&str> = [&item["parameters"], &operation["parameters"]]
        .into_iter()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|p| resolve(p)["name"].as_str())
        .collect();
    for (key, _) in query {
        if !declared.contains(&key.as_str()) {
            return Err(format!("{method} {path} has no query parameter {key}"));
        }
    }
    let schema = &operation["requestBody"]["content"]["application/json"]["schema"];
    match (schema.is_null(), body) {
        (true, None) => Ok(()),
        (true, Some(_)) => Err(format!("{method} {path} takes no body")),
        (false, None) => Err(format!("{method} {path} requires a body")),
        (false, Some(body)) => check(schema, body, "body"),
    }
}

/// Checks a resource object that the fake is about to return.
pub fn check_resource(kind: &str, attributes: &Value) -> Result<(), String> {
    let schema = &resource(kind).ok_or_else(|| format!("unknown Apple type {kind}"))?["properties"]
        ["attributes"];
    if schema.is_null() {
        return match attributes.as_object().is_some_and(|a| a.is_empty()) {
            true => Ok(()),
            false => Err(format!("{kind} has no attributes")),
        };
    }
    check(schema, attributes, kind)
}

fn resource(kind: &str) -> Option<&'static Value> {
    spec()["components"]["schemas"]
        .as_object()?
        .values()
        .find(|s| {
            s["properties"]["type"]["enum"][0] == kind && s["properties"]["links"].is_object()
        })
}

/// Whether `relationship` of `kind` is a list; `None` if Apple has no such one.
pub fn to_many(kind: &str, relationship: &str) -> Option<bool> {
    let declared =
        &resource(kind)?["properties"]["relationships"]["properties"][relationship]["properties"];
    if let Some(shape) = declared["data"]["type"].as_str() {
        return Some(shape == "array");
    }
    let content = &path_item(&format!("/v1/{kind}/x/{relationship}"))?["get"]["responses"]["200"]["content"]
        ["application/json"]["schema"];
    (!content.is_null()).then(|| resolve(content)["properties"]["data"]["type"] == "array")
}

fn check(schema: &'static Value, value: &Value, at: &str) -> Result<(), String> {
    let schema = resolve(schema);
    if value.is_null() && schema["nullable"] == true {
        return Ok(());
    }
    if let Some(options) = schema["oneOf"].as_array() {
        return match options.iter().any(|o| check(o, value, at).is_ok()) {
            true => Ok(()),
            false => Err(format!("{at} matches no allowed shape")),
        };
    }
    let typed = match schema["type"].as_str() {
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        Some("string") => value.is_string(),
        Some("boolean") => value.is_boolean(),
        Some("integer") => value.is_i64() || value.is_u64(),
        Some("number") => value.is_number(),
        _ => true,
    };
    if !typed {
        return Err(format!("{at} must be {}", schema["type"]));
    }
    if let Some(allowed) = schema["enum"].as_array()
        && !allowed.contains(value)
    {
        return Err(format!("{at} has undocumented value {value}"));
    }
    if schema["format"] == "date-time"
        && chrono::DateTime::parse_from_rfc3339(value.as_str().unwrap_or_default()).is_err()
    {
        return Err(format!("{at} is not an RFC 3339 date-time"));
    }
    if let (Some(n), Some(max)) = (value.as_f64(), schema["maximum"].as_f64())
        && n > max
    {
        return Err(format!("{at} exceeds {max}"));
    }
    if let (Some(n), Some(min)) = (value.as_f64(), schema["minimum"].as_f64())
        && n < min
    {
        return Err(format!("{at} is below {min}"));
    }
    if let Some(items) = value.as_array() {
        for (i, item) in items.iter().enumerate() {
            check(&schema["items"], item, &format!("{at}[{i}]"))?;
        }
    }
    let Some(fields) = value.as_object().filter(|_| schema["type"] == "object") else {
        return Ok(());
    };
    for key in schema["required"].as_array().into_iter().flatten() {
        if !fields.contains_key(key.as_str().unwrap_or_default()) {
            return Err(format!("{at} is missing {key}"));
        }
    }
    for (key, item) in fields {
        let property = &schema["properties"][key];
        if property.is_null() {
            return Err(format!("{at}.{key} is not in Apple's schema"));
        }
        check(property, item, &format!("{at}.{key}"))?;
    }
    Ok(())
}

#[test]
fn validator_rejects_what_apple_does_not_document() {
    use serde_json::json;
    let body =
        |attributes: Value| json!({"data":{"type":"builds","id":"b","attributes":attributes}});
    let patch = |b: Value| check_request("PATCH", "/v1/builds/b", &[], Some(&b));
    assert!(patch(body(json!({"usesNonExemptEncryption":false}))).is_ok());
    assert!(patch(body(json!({"usesEncryption":false}))).is_err());
    assert!(patch(body(json!({"expired":"yes"}))).is_err());
    assert!(patch(json!({"data":{"type":"apps","id":"b"}})).is_err());
    assert!(check_request("DELETE", "/v1/builds/b", &[], None).is_err());
    assert!(check_request("GET", "/v1/builds/b/expire", &[], None).is_err());
    let query = [("filter[nope]".to_string(), "1".to_string())];
    assert!(check_request("GET", "/v1/builds", &query, None).is_err());
    assert_eq!(to_many("betaGroups", "betaTesters"), Some(true));
    assert_eq!(to_many("appStoreVersions", "build"), Some(false));
    assert_eq!(to_many("appStoreVersions", "nope"), None);
}
