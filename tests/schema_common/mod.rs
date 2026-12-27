//! Offline helpers: sample arguments from an advertised schema, and a small
//! validator for the parts of Apple's OpenAPI document that requests use.
#![allow(dead_code)] // each test binary uses a part of this module
use serde_json::{Map, Value, json};

pub struct Spec(Value);

impl Spec {
    pub fn load() -> Self {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/doc/references/apple-asc/openapi.oas.json"
        );
        Self(serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap())
    }
    fn resolve<'a>(&'a self, mut node: &'a Value) -> &'a Value {
        while let Some(reference) = node["$ref"].as_str() {
            node = self.0.pointer(reference.trim_start_matches('#')).unwrap();
        }
        node
    }
    pub fn operation(&self, method: &str, path: &str) -> Option<&Value> {
        let parts: Vec<&str> = path.split('/').collect();
        let matches = |template: &str| {
            let template: Vec<&str> = template.split('/').collect();
            template.len() == parts.len()
                && template
                    .iter()
                    .zip(&parts)
                    .all(|(t, p)| t.starts_with('{') || t == p)
        };
        self.0["paths"]
            .as_object()?
            .iter()
            .filter(|(template, _)| matches(template))
            .find_map(|(_, item)| item.get(method.to_lowercase()))
    }
    /// Query parameters as `(name, required)`.
    pub fn query(&self, operation: &Value) -> Vec<(String, bool)> {
        operation["parameters"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| self.resolve(p))
            .filter(|p| p["in"] == "query")
            .map(|p| {
                (
                    p["name"].as_str().unwrap().to_owned(),
                    p["required"] == true,
                )
            })
            .collect()
    }
    pub fn check_body(&self, operation: &Value, body: &Value) -> Vec<String> {
        let schema = &operation["requestBody"]["content"]["application/json"]["schema"];
        let mut errors = Vec::new();
        self.check(schema, body, "$", &mut errors);
        errors
    }
    fn check(&self, outer: &Value, value: &Value, path: &str, errors: &mut Vec<String>) {
        let schema = self.resolve(outer);
        if value.is_null() {
            if outer["nullable"] != true && schema["nullable"] != true {
                errors.push(format!("{path} is null"));
            }
            return;
        }
        if let Some(options) = schema["oneOf"].as_array().or(schema["anyOf"].as_array()) {
            let fits = options.iter().any(|option| {
                let mut nested = Vec::new();
                self.check(option, value, path, &mut nested);
                nested.is_empty()
            });
            if !fits {
                errors.push(format!("{path} matches no alternative"));
            }
            return;
        }
        let typed = match schema["type"].as_str() {
            Some("string") => value.is_string(),
            Some("integer") => value.is_i64(),
            Some("number") => value.is_number(),
            Some("boolean") => value.is_boolean(),
            Some("array") => value.is_array(),
            Some("object") => value.is_object(),
            _ => true,
        };
        if !typed {
            errors.push(format!("{path} has the wrong type"));
        }
        if let Some(allowed) = schema["enum"].as_array()
            && !allowed.contains(value)
        {
            errors.push(format!("{path}={value} is not in the enum"));
        }
        for (index, item) in value.as_array().into_iter().flatten().enumerate() {
            self.check(&schema["items"], item, &format!("{path}[{index}]"), errors);
        }
        let Some(object) = value.as_object() else {
            return;
        };
        for key in schema["required"].as_array().into_iter().flatten() {
            if !object.contains_key(key.as_str().unwrap()) {
                errors.push(format!("{path}.{} is missing", key.as_str().unwrap()));
            }
        }
        for (key, item) in object {
            let child = format!("{path}.{key}");
            if let Some(property) = schema["properties"].get(key) {
                self.check(property, item, &child, errors);
            } else if schema["additionalProperties"].is_object() {
                self.check(&schema["additionalProperties"], item, &child, errors);
            } else {
                errors.push(format!("{child} is unknown"));
            }
        }
    }
}

/// Sample values for one property, most ordinary first.
pub fn samples(key: &str, spec: &Value) -> Vec<Value> {
    if let Some(values) = spec["enum"].as_array() {
        return values.clone();
    }
    match spec["type"].as_str() {
        Some("boolean") => vec![json!(true), json!(false)],
        Some("integer" | "number") => vec![json!(7)],
        Some("array") => vec![json!([samples(key, &spec["items"])[0]])],
        Some("object") => {
            let properties = spec["properties"].as_object();
            let mut object: Map<String, Value> = properties
                .into_iter()
                .flatten()
                .map(|(k, v)| (k.clone(), samples(k, v)[0].clone()))
                .collect();
            if key == "fields" {
                // Attribute names are checked too; an empty list is no filter.
                object.values_mut().for_each(|v| *v = json!([]));
            }
            if spec["additionalProperties"].is_object() {
                object.insert("custom".into(), json!("value"));
            }
            vec![Value::Object(object)]
        }
        _ if key == "cursor" => {
            vec![json!(
                "https://api.appstoreconnect.apple.com/v1/apps?cursor=next"
            )]
        }
        _ if key.ends_with("url") => vec![json!("https://example.com/sample")],
        _ if key == "territory" => vec![json!("JPN")],
        _ => vec![json!("sample-1")],
    }
}

/// The advertised required arguments, plus `extra` ones.
pub fn minimal(tool: &Value, extra: &[&str]) -> Map<String, Value> {
    let schema = &tool["inputSchema"];
    schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .chain(extra.iter().copied())
        .map(|key| {
            let value = samples(key, &schema["properties"][key])[0].clone();
            (key.to_owned(), value)
        })
        .collect()
}
