//! Applies the generated OpenAPI facts and the reviewed overrides to the
//! exported catalogue.
//!
//! `generated.json` is derived from the bundled Apple specification by
//! `derive.rs`; never edit it by hand. `overrides.json` holds the reviewed
//! exceptions, each with a reason. Overrides are applied first, except for
//! `enum_extra`, which extends the generated enums.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, sync::OnceLock};

/// What Apple's operation accepts for one tool.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Facts {
    /// Allowed `filter` keys; a non-empty list restricts the values.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter: Option<BTreeMap<String, Vec<String>>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub filter_required: Vec<String>,
    /// Allowed `fields` keys (resource types).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sort: Vec<String>,
    /// Generic list arguments that Apple's operation does not define.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub drop: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub enums: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Generated {
    pub openapi_version: String,
    /// Attribute names per resource type, shared by all `fields` arguments.
    pub fields: BTreeMap<String, Vec<String>>,
    /// Enums too long to publish: `tool.argument` and the number of values.
    pub unpublished: BTreeMap<String, usize>,
    pub tools: BTreeMap<String, Facts>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Override {
    pub reason: String,
    pub description: Option<String>,
    /// Merged key by key into the advertised properties.
    pub properties: Map<String, Value>,
    /// Withdrawn arguments and what a caller should know instead.
    pub drop: BTreeMap<String, String>,
    pub require: Vec<String>,
    pub unrequire: Vec<String>,
    /// Advice for keys that were never arguments of this tool.
    pub hints: BTreeMap<String, String>,
    /// Arguments whose enum lives in a request built outside the recipes.
    pub enum_from: BTreeMap<String, String>,
    /// Values Apple accepts that the bundled document does not list yet, added
    /// after the generated ones. Keys are `argument` or `filter.key`.
    pub enum_extra: BTreeMap<String, Vec<String>>,
}

pub(super) fn generated() -> &'static Generated {
    static DATA: OnceLock<Generated> = OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_str(include_str!("generated.json")).expect("generated schema facts")
    })
}

pub(super) fn overrides() -> &'static BTreeMap<String, Override> {
    static DATA: OnceLock<BTreeMap<String, Override>> = OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_str(include_str!("overrides.json")).expect("reviewed schema overrides")
    })
}

/// Why `key` is not an argument of `tool`, when that is known.
pub(super) fn advice(tool: &str, key: &str) -> Option<String> {
    if let Some(entry) = overrides().get(tool)
        && let Some(text) = entry.drop.get(key).or_else(|| entry.hints.get(key))
    {
        return Some(text.clone());
    }
    generated()
        .tools
        .get(tool)
        .is_some_and(|facts| facts.drop.iter().any(|dropped| dropped == key))
        .then(|| format!("Apple's operation has no {key} parameter"))
}

fn string_array(values: &[String]) -> Value {
    if values.is_empty() {
        json!({"type":"array","items":{"type":"string"}})
    } else {
        json!({"type":"array","items":{"type":"string","enum":values}})
    }
}

fn remove(schema: &mut Value, key: &str) {
    if let Some(properties) = schema["properties"].as_object_mut() {
        properties.remove(key);
    }
    if let Some(required) = schema.get_mut("required").and_then(Value::as_array_mut) {
        required.retain(|name| name != key);
    }
}

fn apply_override(tool: &mut Value, entry: &Override) {
    if let Some(description) = &entry.description {
        tool["description"] = json!(description);
    }
    let schema = &mut tool["inputSchema"];
    for key in entry.drop.keys() {
        remove(schema, key);
    }
    for (key, patch) in &entry.properties {
        let property = &mut schema["properties"][key];
        for (field, value) in patch.as_object().expect("property patch") {
            property[field] = value.clone();
        }
    }
    if !schema["required"].is_array() {
        schema["required"] = json!([]);
    }
    let required = schema["required"].as_array_mut().expect("required list");
    required.retain(|name| !entry.unrequire.iter().any(|dropped| name == dropped));
    for key in &entry.require {
        if !required.iter().any(|name| name == key) {
            required.push(json!(key));
        }
    }
}

fn apply_facts(tool: &mut Value, facts: &Facts) {
    let schema = &mut tool["inputSchema"];
    for key in &facts.drop {
        remove(schema, key);
    }
    // `get_mut`, because indexing a missing key mutably would insert a null.
    let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) else {
        return;
    };
    if let Some(keys) = &facts.filter {
        let keys: Map<String, Value> = keys
            .iter()
            .map(|(key, values)| (key.clone(), string_array(values)))
            .collect();
        let mut property = json!({
            "type": "object",
            "description": "Filters. Each value is an array of strings.",
            "properties": keys,
            "additionalProperties": false,
        });
        if !facts.filter_required.is_empty() {
            property["required"] = json!(facts.filter_required);
            property["description"] = json!(format!(
                "Filters. Each value is an array of strings. Apple requires {} unless cursor is given.",
                facts.filter_required.join(", ")
            ));
        }
        properties.insert("filter".into(), property);
    }
    if let Some(types) = &facts.fields {
        let types: Map<String, Value> = types
            .iter()
            .map(|name| (name.clone(), string_array(&[])))
            .collect();
        properties.insert(
            "fields".into(),
            json!({
                "type": "object",
                "description": "Sparse fieldsets: attribute names to return per resource type.",
                "properties": types,
                "additionalProperties": false,
            }),
        );
    }
    let lists = [("include", &facts.include), ("sort", &facts.sort)];
    let enums = facts.enums.iter().map(|(k, v)| (k.as_str(), v));
    for (key, values) in lists.into_iter().chain(enums) {
        if values.is_empty() {
            continue;
        }
        if let Some(property) = properties.get_mut(key) {
            if property["type"] == "array" {
                property["items"]["type"] = json!("string");
                property["items"]["enum"] = json!(values);
            } else {
                property["enum"] = json!(values);
            }
        }
    }
}

/// The enum published for `argument` or `filter.key`, on the property itself or
/// on its array items.
pub(super) fn published_enum<'a>(schema: &'a mut Value, key: &str) -> Option<&'a mut Vec<Value>> {
    let property = match key.strip_prefix("filter.") {
        Some(key) => schema
            .pointer_mut("/properties/filter/properties")?
            .get_mut(key)?,
        None => schema.get_mut("properties")?.get_mut(key)?,
    };
    let holder = if property["type"] == "array" {
        property.get_mut("items")?
    } else {
        property
    };
    holder.get_mut("enum")?.as_array_mut()
}

fn apply_extra(tool: &mut Value, entry: &Override) {
    for (key, extra) in &entry.enum_extra {
        let values = published_enum(&mut tool["inputSchema"], key).expect("published enum");
        for value in extra {
            if !values.iter().any(|known| known == value) {
                values.push(json!(value));
            }
        }
    }
}

/// Completes the exported descriptors in place.
pub(super) fn apply(tools: &mut [Value]) {
    for tool in tools {
        let name = tool["name"].as_str().expect("tool name").to_owned();
        if let Some(entry) = overrides().get(&name) {
            apply_override(tool, entry);
        }
        if let Some(facts) = generated().tools.get(&name) {
            apply_facts(tool, facts);
        }
        if let Some(entry) = overrides().get(&name) {
            apply_extra(tool, entry);
        }
        tool["inputSchema"]["additionalProperties"] = json!(false);
    }
}
