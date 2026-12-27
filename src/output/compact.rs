//! Compact view of JSON:API documents: attributes are flattened, relationships
//! become ids, and links are dropped.
use serde_json::{Map, Value};

fn identifier(value: &Value) -> Value {
    value.get("id").cloned().unwrap_or_else(|| value.clone())
}

fn resource(value: &Value) -> Value {
    let Some(map) = value.as_object() else {
        return value.clone();
    };
    if !map.contains_key("type") || !map.contains_key("id") {
        return value.clone();
    }
    let mut out = Map::new();
    out.insert("type".into(), map["type"].clone());
    out.insert("id".into(), map["id"].clone());
    if let Some(attributes) = map.get("attributes").and_then(Value::as_object) {
        for (key, value) in attributes {
            let key = if out.contains_key(key) {
                format!("attribute_{key}")
            } else {
                key.clone()
            };
            out.insert(key, value.clone());
        }
    }
    if let Some(relationships) = map.get("relationships").and_then(Value::as_object) {
        for (key, relationship) in relationships {
            let Some(data) = relationship.get("data") else {
                continue;
            };
            let linked = match data.as_array() {
                Some(items) => Value::Array(items.iter().map(identifier).collect()),
                None => identifier(data),
            };
            let key = if out.contains_key(key) {
                format!("rel_{key}")
            } else {
                key.clone()
            };
            out.insert(key, linked);
        }
    }
    Value::Object(out)
}

/// Compact `data` and `included` in place. Other shapes are left alone.
pub fn compact(document: &mut Value) {
    let Some(map) = document.as_object_mut() else {
        return;
    };
    let is_resource = |v: &Value| v.get("type").is_some() && v.get("id").is_some();
    let jsonapi = match map.get("data") {
        Some(Value::Array(items)) => items.iter().all(is_resource),
        Some(data) => is_resource(data),
        None => false,
    };
    if !jsonapi {
        return;
    }
    for key in ["data", "included"] {
        match map.get_mut(key) {
            Some(Value::Array(items)) => items.iter_mut().for_each(|v| *v = resource(v)),
            Some(value) => *value = resource(value),
            None => {}
        }
    }
    map.remove("links");
}
