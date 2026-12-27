//! Every tool that declares the document-read schema is called once. The mock
//! answers each path with the shape in Apple's bundled OpenAPI document, so a
//! wrong object/list choice or a handler that reshapes the answer fails here.
mod output_schema_common;

use httpmock::{HttpMockResponse, Method::GET, MockServer};
use output_schema_common::*;
use serde_json::{Map, Value, json};

/// Arguments the input schema does not require but the handler needs.
fn extra(name: &str) -> Value {
    match name {
        "get_beta_tester_usage_metrics" => json!({"app_id":"1"}),
        "list_beta_app_review_submissions" => json!({"filter":{"build":["1"]}}),
        "list_customer_review_summarizations" => json!({"filter":{"platform":["IOS"]}}),
        "list_app_store_review_attachments" => json!({"review_detail_id":"1"}),
        "list_app_store_version_experiments" => json!({"app_id":"1"}),
        _ => json!({}),
    }
}

fn sample(schema: &Value) -> Value {
    if let Some(first) = schema["enum"].as_array().and_then(|values| values.first()) {
        return first.clone();
    }
    match schema["type"].as_str() {
        Some("integer" | "number") => json!(1),
        Some("boolean") => json!(true),
        Some("array") => json!([sample(&schema["items"])]),
        Some("object") => arguments(schema).into(),
        _ => json!("1"),
    }
}

fn arguments(schema: &Value) -> Map<String, Value> {
    let required = schema["required"].as_array().into_iter().flatten();
    required
        .filter_map(Value::as_str)
        .map(|key| (key.to_owned(), sample(&schema["properties"][key])))
        .collect()
}

fn is_document_read(tool: &Value) -> bool {
    let branches = tool["outputSchema"]["anyOf"].as_array();
    let required: Vec<_> = branches
        .into_iter()
        .flatten()
        .map(|branch| branch["required"].clone())
        .collect();
    required == [json!(["data"]), json!(["status"]), json!(["preview"])]
}

fn resolve<'a>(spec: &'a Value, mut schema: &'a Value) -> &'a Value {
    while let Some(reference) = schema["$ref"].as_str() {
        schema = &spec["components"]["schemas"][reference.rsplit('/').next().unwrap()];
    }
    schema
}

/// Whether Apple answers `path` with a list; `None` for an unknown path.
fn returns_list(spec: &Value, path: &str) -> Option<bool> {
    let wanted: Vec<&str> = path.split('/').collect();
    let matches = |template: &str| {
        let parts: Vec<&str> = template.split('/').collect();
        parts.len() == wanted.len()
            && parts
                .iter()
                .zip(&wanted)
                .all(|(part, value)| part.starts_with('{') || part == value)
    };
    let (_, item) = spec["paths"]
        .as_object()?
        .iter()
        .find(|(t, _)| matches(t))?;
    let body = &item["get"]["responses"]["200"]["content"]["application/json"]["schema"];
    let data = resolve(spec, &resolve(spec, body)["properties"]["data"]);
    Some(data["type"] == "array")
}

fn document(list: bool) -> Value {
    let resource = json!({"type":"things","id":"1","attributes":{"name":"n"}});
    if list {
        json!({"data":[resource],"links":{}})
    } else {
        json!({"data":resource,"links":{}})
    }
}

#[tokio::test]
async fn each_document_read_passes_apples_document_through() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/doc/references/apple-asc/openapi.oas.json"
    );
    let spec: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let mock = MockServer::start();
    mock.mock(|when, then| {
        when.method(GET);
        then.respond_with(move |request| {
            let path = request.uri().path().to_owned();
            let (status, body) = match returns_list(&spec, &path) {
                Some(list) => (200, document(list)),
                None => (404, apple_error(404)),
            };
            HttpMockResponse::builder()
                .status(status)
                .header("content-type", "application/json")
                .body(body.to_string())
                .build()
        });
    });
    let server = server(&mock);
    let mut failures = Vec::new();
    let mut checked = 0;
    for tool in server.tools_all().iter().filter(|t| is_document_read(t)) {
        let name = tool["name"].as_str().unwrap();
        let mut args = arguments(&tool["inputSchema"]);
        args.extend(extra(name).as_object().unwrap().clone());
        let result = call(&server, name, args.into()).await;
        let structured = &result["structuredContent"];
        checked += 1;
        if result["isError"] != false || structured["data"].is_null() {
            failures.push(format!("{name}: {}", result["content"][0]["text"]));
        } else if let Err(failure) = check(&tool["outputSchema"], structured, name) {
            failures.push(failure);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(checked > 250, "{checked}");
}
