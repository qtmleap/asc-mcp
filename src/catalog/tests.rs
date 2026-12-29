use super::*;

#[test]
fn exact_exported_catalogue() {
    assert_eq!(tools().len(), 367);
    let names: std::collections::HashSet<_> = catalogue()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 367);
    let list = find("list_apps").unwrap();
    assert_eq!(list["annotations"]["readOnlyHint"], true);
}

#[test]
fn argument_contracts() {
    assert!(validate("get_app", &json!({"app_id":"1"})).is_ok());
    assert!(validate("get_app", &json!({"app_id":1})).is_err());
    assert!(validate("get_app", &json!({})).is_err());
    assert!(validate("get_app", &json!([])).is_err());
    assert!(validate("list_apps", &json!({"limit":1.5})).is_err());
}

fn message(name: &str, args: Value) -> String {
    validate(name, &args).unwrap_err().to_string()
}

#[test]
fn unknown_keys_are_named_with_the_nearest_valid_one() {
    for (tool, args, wanted) in [
        ("get_app", json!({"appId":"1"}), "app_id"),
        ("get_app", json!({"id":"1"}), "app_id"),
        ("list_apps", json!({"limt":5}), "limit"),
        (
            "list_apps",
            json!({"filter":{"bundle_id":["a"]}}),
            "bundleId",
        ),
        (
            "set_app_price_schedule",
            json!({"app_id":"1","base_territory_id":"USA","prices":[{"price_point":"p"}]}),
            "price_point_id",
        ),
    ] {
        let text = message(tool, args);
        assert!(text.contains("unknown"), "{text}");
        assert!(
            text.contains(&format!("did you mean {wanted:?}?")),
            "{text}"
        );
    }
    let text = message(
        "update_app_store_version",
        json!({"version_id":"1","build_id":"b"}),
    );
    assert!(text.contains("set_app_store_version_build"), "{text}");
    assert!(find("set_app_store_version_build").is_some());
    // A dropped argument explains itself; an unrelated key lists the choices.
    let text = message(
        "list_screenshots",
        json!({"screenshot_set_id":"1","sort":["x"]}),
    );
    assert!(text.contains("Apple's operation has no sort"), "{text}");
    let text = message("get_app", json!({"app_id":"1","zzzzzzzz":1}));
    assert!(text.contains("allowed: app_id"), "{text}");
}

#[test]
fn unknown_key_errors_are_bounded_and_never_echo_values() {
    let key = "k\n".repeat(5000);
    let text = message("get_app", json!({"app_id":"1", key: "secret-value"}));
    assert!(text.len() < 400, "{}", text.len());
    assert!(!text.contains('\n') && !text.contains("secret-value"));
    let text = message(
        "update_app_store_version",
        json!({"version_id":"1","release_type":"secret-value"}),
    );
    assert!(text.contains("MANUAL") && !text.contains("secret-value"));
}

#[test]
fn null_and_empty_strings_keep_their_go_meaning() {
    assert!(validate("list_apps", &json!({"limit":null,"filter":null})).is_ok());
    let args = json!({"version_id":"1","release_type":"","copyright":null});
    assert!(validate("update_app_store_version", &args).is_ok());
    for empty in [json!(null), json!("")] {
        let text = message("get_app", json!({"app_id":empty}));
        assert_eq!(text, "app_id is required");
    }
    // Null for an argument that only a feature module knows means "omitted".
    let args = validate_request("get_app", &json!({"app_id":"1","module_arg":null})).unwrap();
    assert_eq!(args, json!({"app_id":"1"}));
    assert!(validate_request("get_app", &json!({"app_id":"1","module_arg":1})).is_err());
}

#[test]
fn module_arguments_pass_the_public_check_but_not_the_request_compiler() {
    let args = json!({"app_id":"1","name":"Team","is_internal_group":true});
    validate("create_beta_group", &args).unwrap();
    let text = validate_request("create_beta_group", &args)
        .unwrap_err()
        .to_string();
    assert!(text.contains("is_internal_group"), "{text}");
    let mut tool = find("get_app").unwrap().clone();
    tool["inputSchema"]["properties"]["added"] = json!({"type":"boolean"});
    assert!(validate_schema(&tool, &json!({"app_id":"1","added":true})).is_ok());
    assert!(validate_schema(&tool, &json!({"app_id":"1","added":"yes"})).is_err());
}

#[test]
fn queries_check_field_names_and_required_filters() {
    let ok = json!({"fields":{"apps":["name"]}});
    assert!(validate_request("list_apps", &ok).is_ok());
    let text = validate_request("list_apps", &json!({"fields":{"apps":["bundle_id"]}}))
        .unwrap_err()
        .to_string();
    assert!(text.contains("\"bundleId\""), "{text}");
    let name = "list_beta_app_review_submissions";
    assert!(validate_request(name, &json!({})).is_err());
    assert!(validate_request(name, &json!({"filter":{"build":[]}})).is_err());
    assert!(validate_request(name, &json!({"filter":{"build":["b"]}})).is_ok());
    let next = json!({"cursor":"https://api.appstoreconnect.apple.com/v1/x"});
    assert!(validate_request(name, &next).is_ok());
}

#[test]
fn screenshot_sets_accept_iphone_duo() {
    let create = |kind: &str| json!({"localization_id":"l1","screenshot_display_type":kind});
    let list =
        |kind: &str| json!({"localization_id":"l1","filter":{"screenshotDisplayType":[kind]}});
    let shown = |tool: &str, path: &str| {
        find(tool).unwrap()["inputSchema"]["properties"]
            .pointer(path)
            .and_then(Value::as_array)
            .unwrap()
            .contains(&json!("APP_IPHONE_DUO"))
    };
    assert!(shown(
        "create_screenshot_set",
        "/screenshot_display_type/enum"
    ));
    assert!(shown(
        "list_screenshot_sets",
        "/filter/properties/screenshotDisplayType/items/enum"
    ));
    for kind in ["APP_IPHONE_DUO", "APP_IPHONE_67"] {
        validate("create_screenshot_set", &create(kind)).unwrap();
        validate_request("create_screenshot_set", &create(kind)).unwrap();
        validate("list_screenshot_sets", &list(kind)).unwrap();
        validate_request("list_screenshot_sets", &list(kind)).unwrap();
    }
    assert!(validate("create_screenshot_set", &create("APP_IPHONE_TRIO")).is_err());
    assert!(validate("list_screenshot_sets", &list("APP_IPHONE_TRIO")).is_err());
}

#[test]
fn every_override_has_a_reason_and_a_tool() {
    for (name, entry) in schema::overrides() {
        let tool = find(name).unwrap_or_else(|| panic!("{name}: unknown tool"));
        assert!(!entry.reason.is_empty(), "{name}");
        let properties = tool["inputSchema"]["properties"].as_object().unwrap();
        for key in entry.drop.keys().chain(entry.hints.keys()) {
            assert!(!properties.contains_key(key), "{name}.{key}");
        }
        for key in entry.require.iter().chain(entry.enum_from.keys()) {
            assert!(properties.contains_key(key), "{name}.{key}");
        }
    }
}

#[test]
fn descriptors_contain_no_nulls_and_require_only_known_arguments() {
    fn nulls(path: &str, value: &Value, found: &mut Vec<String>) {
        match value {
            Value::Null => found.push(path.to_owned()),
            Value::Object(map) => map
                .iter()
                .for_each(|(key, child)| nulls(&format!("{path}.{key}"), child, found)),
            Value::Array(items) => items.iter().for_each(|child| nulls(path, child, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for tool in catalogue() {
        let name = tool["name"].as_str().unwrap();
        nulls(name, tool, &mut found);
        let schema = &tool["inputSchema"];
        for key in schema["required"].as_array().into_iter().flatten() {
            let property = &schema["properties"][key.as_str().unwrap()];
            assert!(property["type"].is_string(), "{name}.{key}");
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}
