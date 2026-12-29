#![allow(dead_code)]
//! A validator for exactly the JSON Schema keywords the server publishes, and
//! a way to check a real `tools/call` result against the listed schema. There
//! is no JSON Schema dependency, so an unknown keyword fails the test rather
//! than being skipped.
use asc_mcp::{
    client::ApiClient,
    protocol::{Server, Session},
};
use httpmock::{Method::GET, MockServer};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

const KEYWORDS: [&str; 7] = [
    "additionalProperties",
    "anyOf",
    "enum",
    "items",
    "properties",
    "required",
    "type",
];

fn is_type(value: &Value, kind: &str) -> bool {
    match kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        other => panic!("unsupported type {other}"),
    }
}

/// Rejects keywords [`check`] would ignore, anywhere in `schema`.
pub fn well_formed(schema: &Value, at: &str) {
    let map = schema
        .as_object()
        .unwrap_or_else(|| panic!("{at}: not a schema"));
    for (key, value) in map {
        assert!(KEYWORDS.contains(&key.as_str()), "{at}: keyword {key}");
        match key.as_str() {
            "properties" => {
                for (name, child) in value.as_object().unwrap() {
                    well_formed(child, &format!("{at}.{name}"));
                }
            }
            "items" | "additionalProperties" => well_formed(value, &format!("{at}.{key}")),
            "anyOf" => {
                for child in value.as_array().unwrap() {
                    well_formed(child, &format!("{at}.anyOf"));
                }
            }
            _ => {}
        }
    }
}

pub fn check(schema: &Value, value: &Value, at: &str) -> Result<(), String> {
    let kinds = match &schema["type"] {
        Value::String(kind) => vec![kind.as_str()],
        Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if !kinds.is_empty() && !kinds.iter().any(|kind| is_type(value, kind)) {
        return Err(format!("{at}: {value} is not {kinds:?}"));
    }
    if let Some(allowed) = schema["enum"].as_array()
        && !allowed.contains(value)
    {
        return Err(format!("{at}: {value} is not in {allowed:?}"));
    }
    if let Some(map) = value.as_object() {
        for key in schema["required"].as_array().into_iter().flatten() {
            let key = key.as_str().unwrap();
            if !map.contains_key(key) {
                return Err(format!("{at}: missing {key}"));
            }
        }
        for (key, child) in map {
            let declared = schema["properties"].get(key);
            if let Some(child_schema) = declared.or_else(|| schema.get("additionalProperties")) {
                check(child_schema, child, &format!("{at}.{key}"))?;
            }
        }
    }
    if let (Some(items), Some(values)) = (schema.get("items"), value.as_array()) {
        for (index, child) in values.iter().enumerate() {
            check(items, child, &format!("{at}[{index}]"))?;
        }
    }
    if let Some(branches) = schema["anyOf"].as_array() {
        let failures: Vec<_> = branches
            .iter()
            .filter_map(|branch| check(branch, value, at).err())
            .collect();
        if failures.len() == branches.len() {
            return Err(format!("{at}: no anyOf branch matches: {failures:?}"));
        }
    }
    Ok(())
}

pub fn server(mock: &MockServer) -> Server {
    Server {
        api: Some(ApiClient::with_endpoint(&mock.base_url()).unwrap()),
        reviewer: None,
        developer: None,
    }
}

pub fn schema_of(server: &Server, name: &str) -> Value {
    let tools = server.tools_all();
    let tool = tools.iter().find(|tool| tool["name"] == name);
    let schema = tool.unwrap_or_else(|| panic!("{name} is not listed"))["outputSchema"].clone();
    assert!(schema.is_object(), "{name} has no outputSchema");
    schema
}

pub fn assert_matches(server: &Server, name: &str, structured: &Value) {
    if let Err(failure) = check(&schema_of(server, name), structured, name) {
        panic!("{failure}\n{structured}");
    }
}

/// Calls through the MCP dispatch, so the value checked is the rendered one,
/// and returns the whole tool result.
pub async fn call(server: &Server, name: &str, arguments: Value) -> Value {
    let session = Session::default();
    session.initialized.store(true, Ordering::Release);
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":name,"arguments":arguments}});
    server.dispatch(&request, &session).await.unwrap()["result"].clone()
}

/// [`call`], requiring structured content that matches the schema.
pub async fn conforming(server: &Server, name: &str, arguments: Value) -> Value {
    let result = call(server, name, arguments).await;
    let structured = &result["structuredContent"];
    assert!(structured.is_object(), "{name}: {result}");
    assert_matches(server, name, structured);
    structured.clone()
}

pub async fn get(mock: &MockServer, path: &str, status: u16, body: Value) {
    let path = path.to_owned();
    mock.mock_async(move |when, then| {
        when.method(GET).path(path);
        then.status(status).json_body(body);
    })
    .await;
}

pub fn apple_error(status: u16) -> Value {
    json!({"errors":[{"status":status.to_string(),"code":"STATE_ERROR","title":"Refused",
        "detail":"synthetic","source":{"pointer":"/data"}}]})
}
