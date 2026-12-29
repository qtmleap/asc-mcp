//! Requests built from the advertised schemas, checked against the bundled
//! Apple OpenAPI document. Nothing here uses the schema generator.
mod schema_common;

use asc_mcp::{
    api_tools::{ApiRequest, is_compound, prepare_request},
    catalog,
    client::ApiClient,
    protocol::Server,
};
use schema_common::{Spec, minimal, samples};
use serde_json::{Map, Value, json};

/// Tools with an "exactly one of" rule that JSON Schema clients cannot rely
/// on. The rule is enforced before any request; one choice completes the call.
const ONE_OF: &[(&str, &[&str])] = &[
    ("create_game_center_activity", &["game_center_detail_id"]),
    ("create_game_center_challenge", &["game_center_detail_id"]),
    (
        "create_game_center_leaderboard_set",
        &["game_center_detail_id"],
    ),
    ("add_review_submission_item", &["app_store_version_id"]),
    ("create_promoted_purchase", &["in_app_purchase_id"]),
    (
        "create_subscription_offer_code",
        &["customer_eligibility", "offer_eligibility_type", "prices"],
    ),
    ("list_app_store_version_experiments", &["app_id"]),
    ("list_app_store_review_attachments", &["review_detail_id"]),
    ("update_age_rating_declaration", &["contests"]),
    ("list_beta_app_review_submissions", &["filter"]),
    ("list_customer_review_summarizations", &["filter"]),
];
/// Attributes that Apple published after the bundled document (4.6.1).
const NEWER: &[&str] = &["datingAndRelationships", "sharedLocation"];
/// Exact problems for values in `enum_extra` of `src/catalog/overrides.json`:
/// Apple accepts them but does not list them.
const UNLISTED: &[&str] =
    &[r#"$.data.attributes.screenshotDisplayType="APP_IPHONE_DUO" is not in the enum"#];

fn choice(name: &str) -> &'static [&'static str] {
    ONE_OF
        .iter()
        .find(|(tool, _)| *tool == name)
        .map_or(&[], |(_, keys)| keys)
}

fn request_tools() -> impl Iterator<Item = (&'static str, &'static Value)> {
    catalog::catalogue()
        .iter()
        .map(|tool| (tool["name"].as_str().unwrap(), tool))
        // These read analytics reports through several requests of their own.
        .filter(|(name, _)| {
            !name.starts_with("get_app_usage") && !name.starts_with("get_app_crash")
        })
        .filter(|(name, _)| !is_compound(name))
}

fn problems(spec: &Spec, request: &ApiRequest) -> Vec<String> {
    let Some(operation) = spec.operation(&request.method, &request.path) else {
        return vec![format!("no operation {} {}", request.method, request.path)];
    };
    let known = spec.query(operation);
    let mut errors: Vec<String> = request
        .query
        .iter()
        .filter(|(key, _)| !known.iter().any(|(name, _)| name == key))
        .map(|(key, _)| format!("query {key} is unknown"))
        .collect();
    for (name, _) in known.iter().filter(|(_, required)| *required) {
        if !request.query.iter().any(|(key, _)| key == name) {
            errors.push(format!("query {name} is missing"));
        }
    }
    if let Some(body) = &request.body {
        errors.extend(spec.check_body(operation, body));
    }
    errors.retain(|error| !NEWER.iter().any(|name| error.contains(name)));
    errors.retain(|error| !UNLISTED.contains(&error.as_str()));
    errors
}

/// Acceptance: no POST or PATCH tool can omit a field that Apple requires, and
/// no list tool sends a parameter that Apple does not define.
#[test]
fn accepted_calls_conform_to_apples_document() {
    let spec = Spec::load();
    let mut failures = Vec::new();
    let mut check =
        |name: &str, label: String, args: Map<String, Value>, must: bool| match prepare_request(
            name,
            &Value::Object(args),
        ) {
            Ok(request) => {
                for problem in problems(&spec, &request) {
                    failures.push(format!("{name} [{label}]: {problem}"));
                }
            }
            Err(error) if must => failures.push(format!("{name} [{label}]: rejected: {error}")),
            Err(_) => {}
        };
    let mut count = 0;
    for (name, tool) in request_tools() {
        let base = minimal(tool, choice(name));
        check(name, "minimal".into(), base.clone(), true);
        check(name, "required only".into(), minimal(tool, &[]), false);
        for (key, property) in tool["inputSchema"]["properties"].as_object().unwrap() {
            if key == "cursor" {
                continue;
            }
            for value in samples(key, property) {
                let mut args = base.clone();
                args.insert(key.clone(), value);
                check(name, format!("with {key}"), args, false);
            }
            let empty = match property["type"].as_str() {
                Some("string") => json!(""),
                Some("array") => json!([]),
                Some("object") => json!({}),
                Some("integer") => json!(0),
                _ => json!(null),
            };
            for (label, value) in [("empty", empty), ("null", json!(null))] {
                let mut args = base.clone();
                args.insert(key.clone(), value);
                check(name, format!("{label} {key}"), args, false);
            }
        }
        count += 1;
    }
    assert!(count > 350, "{count} tools");
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Acceptance: every advertised argument is accepted in some call and changes
/// the request, so none is always rejected and none is silently ignored.
#[test]
fn every_advertised_argument_changes_the_request() {
    let mut useless = Vec::new();
    for (name, tool) in request_tools() {
        let schema = &tool["inputSchema"];
        let bases = [
            minimal(tool, choice(name)),
            minimal(tool, &[]),
            // Drop the first choice only, for tools with several rules.
            minimal(tool, choice(name).get(1..).unwrap_or(&[])),
        ];
        for (key, property) in schema["properties"].as_object().unwrap() {
            let effective = samples(key, property).into_iter().any(|value| {
                bases.iter().any(|base| {
                    let mut with = base.clone();
                    with.insert(key.clone(), value.clone());
                    // Aliases replace the argument they stand for.
                    let variants = [with.clone(), without_alias(name, key, with)];
                    variants.into_iter().any(|with| {
                        let mut without = with.clone();
                        without.remove(key);
                        let Ok(changed) = prepare_request(name, &Value::Object(with)) else {
                            return false;
                        };
                        prepare_request(name, &Value::Object(without))
                            .map_or(true, |plain| plain != changed)
                    })
                })
            });
            // `fields` samples are empty lists; attribute names have own tests.
            // A single legal value is also the default, so it changes nothing.
            let fixed = property["enum"].as_array().is_some_and(|v| v.len() == 1);
            if !effective && !fixed && key != "fields" {
                useless.push(format!("{name}.{key}"));
            }
        }
    }
    assert!(useless.is_empty(), "{useless:#?}");
}

fn without_alias(name: &str, key: &str, mut args: Map<String, Value>) -> Map<String, Value> {
    let replaced: &[&str] = match (name, key) {
        ("create_subscription_offer_code", "customer_eligibilities") => &["customer_eligibility"],
        ("create_subscription_offer_code", "offer_eligibility") => &["offer_eligibility_type"],
        ("create_subscription_offer_code", "price_ids") => &["prices"],
        ("list_app_store_review_attachments", "version_id") => &["review_detail_id"],
        ("add_review_submission_item", _) => &["app_store_version_id"],
        ("create_promoted_purchase", "subscription_id") => &["in_app_purchase_id"],
        _ => &[],
    };
    args.retain(|k, _| k == key || !replaced.contains(&k.as_str()));
    args
}

/// Acceptance: an extra key fails for all 367 tools without any HTTP request,
/// on the same path that a client uses.
#[tokio::test]
async fn an_extra_key_fails_for_every_tool_without_http() {
    let mock = httpmock::MockServer::start_async().await;
    let any = mock
        .mock_async(|when, then| {
            when.any_request();
            then.status(200).json_body(json!({"data":[]}));
        })
        .await;
    let server = Server {
        api: Some(ApiClient::with_endpoint(&mock.base_url()).unwrap()),
        reviewer: None,
        developer: None,
    };
    let tools = catalog::catalogue();
    assert_eq!(tools.len(), 367);
    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        assert_eq!(tool["inputSchema"]["additionalProperties"], false, "{name}");
        let mut args = minimal(tool, choice(name));
        args.insert("unexpected_zz".into(), json!(true));
        let args = Value::Object(args);
        for error in [
            catalog::validate(name, &args).unwrap_err(),
            server.call(name, &args).await.unwrap_err(),
        ] {
            assert!(
                error.to_string().contains("unexpected_zz"),
                "{name}: {error}"
            );
        }
    }
    any.assert_calls_async(0).await;
}

/// Every object in a schema says which keys it takes.
#[test]
fn nested_objects_are_closed_or_typed() {
    fn walk(path: &str, spec: &Value, open: &mut Vec<String>) {
        if spec["type"] == "object" && spec.get("additionalProperties").is_none() {
            open.push(path.to_owned());
        }
        for (key, child) in spec["properties"].as_object().into_iter().flatten() {
            walk(&format!("{path}.{key}"), child, open);
        }
        if spec["items"].is_object() {
            walk(&format!("{path}[]"), &spec["items"], open);
        }
    }
    let mut open = Vec::new();
    for tool in catalog::catalogue() {
        walk(
            tool["name"].as_str().unwrap(),
            &tool["inputSchema"],
            &mut open,
        );
    }
    assert!(open.is_empty(), "{open:#?}");
}
