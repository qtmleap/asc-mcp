//! Every static route and body field must exist in the bundled Apple spec.
use super::{route_tables, routes::*, workflow_schema};
use serde_json::Value;

fn spec() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/doc/references/apple-asc/openapi.oas.json"
    );
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn resolve<'a>(spec: &'a Value, mut node: &'a Value) -> &'a Value {
    while let Some(reference) = node["$ref"].as_str() {
        node = spec.pointer(reference.trim_start_matches('#')).unwrap();
    }
    node
}

/// The spec operation whose path matches `path`, where `{}` is any parameter.
fn operation<'a>(spec: &'a Value, method: &str, path: &str) -> &'a Value {
    let path = path.replace("{}", "{id}");
    let operation = &spec["paths"][&path][method];
    assert!(operation.is_object(), "{method} {path} is not in the spec");
    operation
}

fn check_body(spec: &Value, operation: &Value, resource: &str, fields: &[Field], update: bool) {
    let request = resolve(
        spec,
        &operation["requestBody"]["content"]["application/json"]["schema"],
    );
    let data = resolve(spec, &request["properties"]["data"]);
    assert_eq!(data["properties"]["type"]["enum"][0], resource);
    let attributes = resolve(spec, &data["properties"]["attributes"]);
    let relationships = resolve(spec, &data["properties"]["relationships"]);
    for field in fields {
        match field.place {
            Place::Attr => {
                let found = resolve(spec, &attributes["properties"][field.api]);
                assert!(!found.is_null(), "{resource}.{}", field.api);
                if let Kind::Enum(values) = field.kind {
                    assert_eq!(found["enum"], serde_json::json!(values), "{}", field.api);
                }
            }
            Place::Rel(target) => {
                let link = resolve(spec, &relationships["properties"][field.api]);
                let linkage = resolve(spec, &link["properties"]["data"]);
                assert_eq!(
                    linkage["properties"]["type"]["enum"][0], target,
                    "{resource}.{}",
                    field.api
                );
            }
        }
    }
    if update {
        return;
    }
    for (section, node) in [("attributes", attributes), ("relationships", relationships)] {
        for name in node["required"].as_array().into_iter().flatten() {
            assert!(
                fields.iter().any(|f| name == f.api && f.required),
                "{resource} {section} {name} must be required"
            );
        }
    }
}

#[test]
fn routes_match_bundled_openapi() {
    let spec = spec();
    for route in route_tables().into_iter().flatten() {
        match route.op {
            Op::Get | Op::List => {
                let found = operation(&spec, "get", route.path);
                let limit = found["parameters"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|p| p["name"] == "limit");
                assert_eq!(limit, matches!(route.op, Op::List), "{}", route.name);
            }
            Op::Create(resource, fields) => {
                let found = operation(&spec, "post", route.path);
                check_body(&spec, found, resource, fields, false);
            }
            Op::Update(resource, fields) => {
                let found = operation(&spec, "patch", route.path);
                check_body(&spec, found, resource, fields, true);
            }
            Op::Delete => {
                operation(&spec, "delete", route.path);
            }
        }
    }
}

fn check_schema(spec: &Value, ours: &Value, theirs: &Value, at: &str) {
    let theirs = resolve(spec, theirs);
    assert!(!theirs.is_null(), "{at} is not in the spec");
    if let Some(values) = ours["enum"].as_array() {
        assert_eq!(Some(values), theirs["enum"].as_array(), "{at}");
    }
    for (key, value) in ours["properties"].as_object().into_iter().flatten() {
        check_schema(
            spec,
            value,
            &theirs["properties"][key],
            &format!("{at}.{key}"),
        );
    }
    if ours["items"].is_object() {
        check_schema(spec, &ours["items"], &theirs["items"], &format!("{at}[]"));
    }
}

#[test]
fn workflow_schemas_match_bundled_openapi() {
    let spec = spec();
    let attributes = &spec["components"]["schemas"]["CiWorkflowUpdateRequest"]["properties"]["data"]
        ["properties"]["attributes"]["properties"];
    for name in [
        "actions",
        "branchStartCondition",
        "tagStartCondition",
        "pullRequestStartCondition",
        "scheduledStartCondition",
        "manualBranchStartCondition",
        "manualTagStartCondition",
        "manualPullRequestStartCondition",
    ] {
        check_schema(
            &spec,
            &workflow_schema::schema(name, false),
            &attributes[name],
            name,
        );
    }
}

#[test]
fn special_and_asset_routes_exist() {
    let spec = spec();
    for relation in [
        "gameCenterLeaderboardsV2",
        "gameCenterLeaderboardSetsV2",
        "gameCenterAchievementsV2",
        "gameCenterActivities",
        "gameCenterChallenges",
        "gameCenterDetails",
    ] {
        operation(
            &spec,
            "get",
            &format!("/v1/gameCenterGroups/{{}}/{relation}"),
        );
    }
    for (collection, metric) in [
        ("gameCenterMatchmakingQueues", "matchmakingRequests"),
        ("gameCenterMatchmakingQueues", "matchmakingQueueSizes"),
        ("gameCenterMatchmakingQueues", "matchmakingSessions"),
        (
            "gameCenterMatchmakingQueues",
            "experimentMatchmakingRequests",
        ),
        (
            "gameCenterMatchmakingQueues",
            "experimentMatchmakingQueueSizes",
        ),
        (
            "gameCenterMatchmakingRules",
            "matchmakingBooleanRuleResults",
        ),
        ("gameCenterMatchmakingRules", "matchmakingNumberRuleResults"),
        ("gameCenterMatchmakingRules", "matchmakingRuleErrors"),
    ] {
        operation(
            &spec,
            "get",
            &format!("/v1/{collection}/{{}}/metrics/{metric}"),
        );
    }
    for path in [
        "/v2/gameCenterAchievementImages",
        "/v2/gameCenterLeaderboardImages",
        "/v1/routingAppCoverages",
    ] {
        operation(&spec, "post", path);
        operation(&spec, "patch", &format!("{path}/{{}}"));
    }
    operation(&spec, "post", "/v1/ciBuildRuns");
    operation(&spec, "post", "/v1/alternativeDistributionKeys");
}
