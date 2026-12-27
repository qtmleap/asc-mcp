use super::*;
use std::collections::BTreeSet;

/// A value accepted by `schema`, with every optional field present.
pub fn sample(schema: &Value) -> Value {
    if let Some(values) = schema["enum"].as_array() {
        return values[0].clone();
    }
    let kind = schema["type"]
        .as_str()
        .or_else(|| schema["type"][0].as_str())
        .unwrap();
    match kind {
        "string" => match (schema["format"].as_str(), schema["pattern"].as_str()) {
            (Some("date-time"), _) => json!("2027-01-01T00:00:00Z"),
            (Some("uri"), _) => json!("https://example.com/x"),
            (_, Some(pattern)) if pattern.contains("2,3") => json!("en-US"),
            _ => json!("x1"),
        },
        "boolean" => json!(true),
        "integer" | "number" => json!(1),
        "array" => json!([sample(&schema["items"])]),
        "object" => schema["properties"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| (key.clone(), sample(value)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        other => panic!("unexpected type {other}"),
    }
}

/// JSON Schema keywords must be absent rather than null.
fn no_null_keywords(schema: &Value, path: &str) {
    for (key, value) in schema.as_object().expect(path) {
        assert!(!value.is_null(), "{path} has a null {key}");
    }
    for (key, property) in schema["properties"].as_object().into_iter().flatten() {
        no_null_keywords(property, &format!("{path}.{key}"));
    }
    if let Some(items) = schema.get("items") {
        no_null_keywords(items, &format!("{path}[]"));
    }
}

#[test]
fn descriptors_are_complete_unique_and_new() {
    let tools = tools();
    let mut names = BTreeSet::new();
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        assert!(names.insert(name), "{name} is listed twice");
        assert!(
            crate::catalog::find(name).is_none(),
            "{name} exists already"
        );
        assert!(name.len() <= 64, "{name} is too long");
        assert!(tool["description"].as_str().unwrap().len() > 15);
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        no_null_keywords(&tool["inputSchema"], name);
        let reads = ["list_", "get_", "plan_"]
            .iter()
            .any(|prefix| name.starts_with(prefix));
        assert_eq!(tool["annotations"]["readOnlyHint"], reads, "{name}");
        if !reads {
            let adds = ["create_", "upload_", "add_"]
                .iter()
                .any(|prefix| name.starts_with(prefix));
            assert_eq!(tool["annotations"]["destructiveHint"], !adds, "{name}");
        }
        for (key, property) in tool["inputSchema"]["properties"].as_object().unwrap() {
            assert!(!property["type"].is_null(), "{name}.{key} has no type");
        }
    }
}

/// Every table entry builds with full arguments. With `M1_DUMP` set, the
/// requests are also written out for a comparison with Apple's OpenAPI.
#[test]
fn every_operation_builds_a_request() {
    let mut dump = Vec::new();
    for spec in engine::specs() {
        let mut args = sample(&spec.tool()["inputSchema"]);
        args.as_object_mut().unwrap().remove("cursor");
        schema::check(&spec.tool()["inputSchema"], &args, "").unwrap();
        let request = engine::build(spec, &args).unwrap();
        assert!(!request.path.contains('{'), "{}", spec.name);
        let method = match spec.op {
            engine::Op::List | engine::Op::Get => "GET",
            engine::Op::Create => "POST",
            engine::Op::Update => "PATCH",
            engine::Op::Delete => "DELETE",
        };
        assert_eq!(request.body.is_some(), matches!(method, "POST" | "PATCH"));
        dump.push(json!({"name":spec.name,"method":method,"template":spec.path,"query":request.query,"body":request.body}));
        // The same request with every clearable field cleared.
        for field in &spec.fields {
            if field.schema["type"][1] == "null" {
                args[field.arg] = Value::Null;
            }
        }
        schema::check(&spec.tool()["inputSchema"], &args, "").unwrap();
        let body = engine::build(spec, &args).unwrap().body;
        dump.push(json!({"name":spec.name,"method":method,"template":spec.path,"query":request.query,"body":body}));
    }
    if let Ok(path) = std::env::var("M1_DUMP") {
        std::fs::write(path, serde_json::to_string(&dump).unwrap()).unwrap();
    }
}

#[tokio::test]
async fn bad_arguments_never_reach_the_network() {
    let server = MockServer::start_async().await;
    let any = server
        .mock_async(|when, then| {
            when.any_request();
            then.status(200).json_body(json!({"data":[]}));
        })
        .await;
    let schedule = |start: &str, end: &str| json!({"event_id":"e","territory_schedules":[{"territories":["USA"],"publish_start":start,"event_start":start,"event_end":end}]});
    for (name, args) in [
        (
            "list_app_event_localizations",
            json!({"event_id":"../apps"}),
        ),
        ("list_app_event_localizations", json!({"event_id":".."})),
        (
            "list_app_event_localizations",
            json!({"event_id":"e","typo":1}),
        ),
        ("list_app_event_localizations", json!({})),
        (
            "create_app_event_localization",
            json!({"event_id":"e","locale":"en_US"}),
        ),
        (
            "create_app_event_localization",
            json!({"event_id":"e","locale":"ja","name":"x".repeat(31)}),
        ),
        (
            "update_app_event_localization",
            json!({"localization_id":"l"}),
        ),
        (
            "set_app_event_schedule",
            schedule("2027-01-02T00:00:00Z", "2027-01-01T00:00:00Z"),
        ),
        (
            "set_app_event_schedule",
            schedule("tomorrow", "2027-01-01T00:00:00Z"),
        ),
        ("list_nominations", json!({"states":["SENT"]})),
        (
            "create_merchandising_asset_set",
            json!({"asset_kind":"preview","owner_type":"custom_product_page","localization_id":"l","display_type":"APP_IPHONE_67"}),
        ),
        (
            "add_search_keywords",
            json!({"owner_type":"app","owner_id":"1","keyword_ids":["k"]}),
        ),
        (
            "upload_app_clip_header_image",
            json!({"localization_id":"l","file_name":"a.png","file_path":"relative.png"}),
        ),
        (
            "upload_app_clip_header_image",
            json!({"localization_id":"l","file_name":"a.png","file_data_base64":"%%"}),
        ),
        (
            "upload_app_clip_header_image",
            json!({"localization_id":"l","file_name":"a.png"}),
        ),
        ("apply_metadata_plan", json!({"plan_id":"0".repeat(64)})),
        ("get_metadata_snapshot", json!({})),
        (
            "list_app_event_localizations",
            json!({"event_id":"e","cursor":server.url("/v1/apps?cursor=x")}),
        ),
    ] {
        assert!(
            run(&server, name, args.clone()).await.is_err(),
            "{name} {args}"
        );
    }
    any.assert_calls_async(0).await;
    let other = handle(&client(&server), "get_app", &json!({})).await;
    assert!(other.unwrap().is_none());
}
