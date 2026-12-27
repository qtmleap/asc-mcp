//! Derives `generated.json` from the bundled Apple OpenAPI document and the
//! runtime request recipes. Compiled for tests only: a test fails when the
//! checked-in file is stale. Regenerate it with
//! `ASC_SCHEMA_WRITE=1 cargo test --lib catalog::derive`.
use super::schema::{Facts, Generated, overrides};
use serde_json::Value;
use std::collections::BTreeMap;

/// Longer enums are left out of the catalogue and listed as unpublished.
const MAX_PUBLISHED: usize = 60;

pub(super) struct Spec(pub Value);

impl Spec {
    /// The bundled specification, or another copy named by `ASC_SCHEMA_SPEC`.
    pub fn load() -> Self {
        let bundled = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/doc/references/apple-asc/openapi.oas.json"
        );
        let path = std::env::var("ASC_SCHEMA_SPEC").unwrap_or_else(|_| bundled.into());
        Self(serde_json::from_slice(&std::fs::read(path).expect("OpenAPI file")).expect("JSON"))
    }
    pub fn resolve<'a>(&'a self, mut node: &'a Value) -> &'a Value {
        while let Some(reference) = node["$ref"].as_str() {
            node = self
                .0
                .pointer(reference.trim_start_matches('#'))
                .expect("resolvable reference");
        }
        node
    }
    /// Finds an operation by method and path; parameter names do not matter.
    pub fn operation(&self, method: &str, path: &str) -> Option<&Value> {
        let shape = |path: &str| {
            path.split('/')
                .map(|part| if part.starts_with('{') { "{}" } else { part })
                .collect::<Vec<_>>()
                .join("/")
        };
        let wanted = shape(path);
        self.0["paths"]
            .as_object()?
            .iter()
            .find(|(candidate, _)| shape(candidate) == wanted)
            .and_then(|(_, item)| item.get(method.to_ascii_lowercase()))
    }
    pub fn body<'a>(&'a self, operation: &'a Value) -> &'a Value {
        self.resolve(&operation["requestBody"]["content"]["application/json"]["schema"])
    }
    /// Enum of a string schema or of the items of an array schema.
    pub fn values(&self, schema: &Value) -> Vec<String> {
        let schema = self.resolve(schema);
        let schema = if schema["items"].is_object() {
            self.resolve(&schema["items"])
        } else {
            schema
        };
        schema["enum"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect()
    }
    /// Query parameters as `(name, required, enum)`.
    pub fn query(&self, operation: &Value) -> Vec<(String, bool, Vec<String>)> {
        operation["parameters"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|parameter| self.resolve(parameter))
            .filter(|parameter| parameter["in"] == "query")
            .map(|parameter| {
                (
                    parameter["name"].as_str().expect("name").to_owned(),
                    parameter["required"] == true,
                    self.values(&parameter["schema"]),
                )
            })
            .collect()
    }
    /// `Schema/attribute` or `/path?parameter`, as written in the overrides.
    fn pointer(&self, source: &str) -> Vec<String> {
        if let Some((path, parameter)) = source.split_once('?') {
            let operation = self.operation("GET", path).expect("operation");
            return self
                .query(operation)
                .into_iter()
                .find(|(name, ..)| name == parameter)
                .expect("query parameter")
                .2;
        }
        let (schema, attribute) = source.split_once('/').expect("Schema/attribute");
        self.values(
            &self.0["components"]["schemas"][schema]["properties"]["data"]["properties"]["attributes"]
                ["properties"][attribute],
        )
    }
}

/// `(method, path, request node)` for each branch of a recipe.
pub(super) fn requests(recipe: &Value) -> Vec<(String, String, &Value)> {
    std::iter::once(recipe)
        .chain(recipe["branches"].as_array().into_iter().flatten())
        .filter(|branch| branch["request"].is_object())
        .map(|branch| {
            let fields = &branch["request"]["fields"];
            let path = &fields["path"];
            let path = match path["value"].as_str() {
                Some(path) => path.to_owned(),
                None => format!(
                    "{}{{id}}{}",
                    path["prefix"].as_str().unwrap_or(""),
                    path["suffix"].as_str().unwrap_or("")
                ),
            };
            let method = fields["method"]["value"].as_str().expect("method");
            (method.to_owned(), path, fields)
        })
        .collect()
}

fn merge(into: &mut Vec<String>, values: Vec<String>) {
    for value in values {
        if !into.contains(&value) {
            into.push(value);
        }
    }
}

/// Collects enums of the body attributes that take an argument unchanged.
fn body_enums(spec: &Spec, node: &Value, schema: &Value, out: &mut BTreeMap<String, Vec<String>>) {
    let schema = spec.resolve(schema);
    match node["op"].as_str() {
        Some("object") => {
            for (key, child) in node["fields"].as_object().expect("fields") {
                body_enums(spec, child, &schema["properties"][key], out);
            }
        }
        Some("when" | "when_positive") => body_enums(spec, &node["value"], schema, out),
        Some("arg") if node.get("sub").is_none_or(Value::is_null) => {
            let values = spec.values(schema);
            if !values.is_empty() {
                let name = node["name"].as_str().expect("argument name");
                merge(out.entry(name.to_owned()).or_default(), values);
            }
        }
        _ => {}
    }
}

/// The argument that supplies a query parameter, if there is exactly one.
fn query_argument(node: &Value) -> Option<&str> {
    match node["op"].as_str()? {
        "arg" | "join" => node["name"].as_str(),
        "when" | "when_positive" => query_argument(&node["value"]),
        "array" => query_argument(node["items"].get(0)?),
        _ => None,
    }
}

fn inner<'a>(name: &'a str, map: &str) -> Option<&'a str> {
    name.strip_prefix(map)?.strip_prefix('[')?.strip_suffix(']')
}

fn derive_query(
    spec: &Spec,
    recipe: &Value,
    request: &Value,
    operation: &Value,
    facts: &mut Facts,
    all_fields: &mut BTreeMap<String, Vec<String>>,
) {
    let maps = recipe["query_maps"].as_array();
    let has_map = |map: &str| maps.is_some_and(|maps| maps.iter().any(|name| name == map));
    let sent = request["query"]["fields"].as_object().expect("query");
    for (name, required, values) in spec.query(operation) {
        if let Some(key) = inner(&name, "filter")
            && has_map("filter")
        {
            let filter = facts.filter.get_or_insert_default();
            merge(filter.entry(key.to_owned()).or_default(), values.clone());
            if required && !sent.contains_key(&name) {
                merge(&mut facts.filter_required, vec![key.to_owned()]);
            }
        }
        if let Some(key) = inner(&name, "fields")
            && has_map("fields")
        {
            merge(facts.fields.get_or_insert_default(), vec![key.to_owned()]);
            if !values.is_empty() {
                merge(all_fields.entry(key.to_owned()).or_default(), values);
            }
            continue;
        }
        match name.as_str() {
            "include" if sent.contains_key("include") => merge(&mut facts.include, values),
            "sort" if sent.contains_key("sort") => merge(&mut facts.sort, values),
            _ => {
                if !values.is_empty()
                    && let Some(argument) = sent.get(&name).and_then(query_argument)
                {
                    merge(facts.enums.entry(argument.to_owned()).or_default(), values);
                }
            }
        }
    }
}

pub(super) fn derive(spec: &Spec, recipes: &Value) -> Generated {
    let mut out = Generated {
        openapi_version: spec.0["info"]["version"].as_str().expect("version").into(),
        ..Generated::default()
    };
    for (tool, recipe) in recipes.as_object().expect("recipes") {
        let mut facts = Facts::default();
        if recipe["kind"] != "compound" {
            for (method, path, request) in requests(recipe) {
                let operation = spec
                    .operation(&method, &path)
                    .unwrap_or_else(|| panic!("{tool}: {method} {path} is not in the spec"));
                body_enums(
                    spec,
                    &request["body"],
                    spec.body(operation),
                    &mut facts.enums,
                );
                derive_query(
                    spec,
                    recipe,
                    request,
                    operation,
                    &mut facts,
                    &mut out.fields,
                );
            }
            // Only after every branch: one branch may accept what another lacks.
            for (name, known) in [
                ("filter", facts.filter.is_some()),
                ("fields", facts.fields.is_some()),
                ("include", !facts.include.is_empty()),
                ("sort", !facts.sort.is_empty()),
            ] {
                if !known && offers(recipe, name) {
                    facts.drop.push(name.to_owned());
                }
            }
        }
        for (argument, source) in overrides().get(tool).into_iter().flat_map(|o| &o.enum_from) {
            facts.enums.insert(argument.clone(), spec.pointer(source));
        }
        for (argument, values) in std::mem::take(&mut facts.enums) {
            if values.len() > MAX_PUBLISHED {
                out.unpublished
                    .insert(format!("{tool}.{argument}"), values.len());
            } else {
                facts.enums.insert(argument, values);
            }
        }
        for (key, values) in facts.filter.iter_mut().flatten() {
            if values.len() > MAX_PUBLISHED {
                out.unpublished
                    .insert(format!("{tool}.filter.{key}"), values.len());
                values.clear();
            }
        }
        if facts != Facts::default() {
            out.tools.insert(tool.clone(), facts);
        }
    }
    out
}

/// Whether a recipe forwards the generic list argument `name`.
fn offers(recipe: &Value, name: &str) -> bool {
    let mapped = recipe["query_maps"]
        .as_array()
        .is_some_and(|maps| maps.iter().any(|map| map == name));
    mapped
        || requests(recipe)
            .iter()
            .any(|(_, _, request)| request["query"]["fields"].get(name).is_some())
}
