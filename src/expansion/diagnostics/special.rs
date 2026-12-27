//! Group contents, matchmaking metrics and the repaired key creation.
use super::common;
use crate::{api_tools::resource_segment, client::ApiClient};
use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value, json};

pub const KEY_NAME: &str = "create_alternative_distribution_key";
const GROUP: &str = "list_game_center_group_resources";
const METRICS: &str = "get_game_center_matchmaking_metrics";

const RESOURCES: &[(&str, &str)] = &[
    ("leaderboards", "gameCenterLeaderboardsV2"),
    ("leaderboard_sets", "gameCenterLeaderboardSetsV2"),
    ("achievements", "gameCenterAchievementsV2"),
    ("activities", "gameCenterActivities"),
    ("challenges", "gameCenterChallenges"),
    ("details", "gameCenterDetails"),
];

/// (argument value, collection, Apple metric, allowed group_by, has result filter)
type Metric = (
    &'static str,
    &'static str,
    &'static str,
    &'static [&'static str],
    bool,
);
const QUEUES: &str = "gameCenterMatchmakingQueues";
const RULES: &str = "gameCenterMatchmakingRules";
const BY_QUEUE: &[&str] = &["gameCenterMatchmakingQueue"];
const BY_RESULT: &[&str] = &["result", "gameCenterDetail"];
/// Apple's `filter[result]` values for queue request metrics.
const QUEUE_RESULTS: [&str; 3] = ["MATCHED", "CANCELED", "EXPIRED"];
const METRIC_TABLE: &[Metric] = &[
    (
        "queue_requests",
        QUEUES,
        "matchmakingRequests",
        BY_RESULT,
        true,
    ),
    ("queue_sizes", QUEUES, "matchmakingQueueSizes", &[], false),
    ("queue_sessions", QUEUES, "matchmakingSessions", &[], false),
    (
        "experiment_queue_requests",
        QUEUES,
        "experimentMatchmakingRequests",
        BY_RESULT,
        true,
    ),
    (
        "experiment_queue_sizes",
        QUEUES,
        "experimentMatchmakingQueueSizes",
        &[],
        false,
    ),
    (
        "rule_boolean_results",
        RULES,
        "matchmakingBooleanRuleResults",
        &["result", "gameCenterMatchmakingQueue"],
        true,
    ),
    (
        "rule_number_results",
        RULES,
        "matchmakingNumberRuleResults",
        BY_QUEUE,
        false,
    ),
    (
        "rule_errors",
        RULES,
        "matchmakingRuleErrors",
        BY_QUEUE,
        false,
    ),
];

fn properties(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

pub fn tools() -> Vec<Value> {
    let resources: Vec<_> = RESOURCES.iter().map(|r| r.0).collect();
    let metrics: Vec<_> = METRIC_TABLE.iter().map(|m| m.0).collect();
    vec![
        common::descriptor(
            GROUP,
            "List the resources shared by a Game Center group",
            properties(json!({
                "group_id":{"type":"string"},
                "resource":{"type":"string","enum":resources},
                "limit":{"type":"integer","minimum":1,"maximum":200},
                "cursor":{"type":"string","description":"links.next URL from the previous page. Omit limit with it."}
            })),
            &["group_id", "resource"],
            true,
            false,
        ),
        common::descriptor(
            METRICS,
            "Get matchmaking queue metrics (queue_id) or rule metrics (rule_id)",
            properties(json!({
                "metric":{"type":"string","enum":metrics},
                "queue_id":{"type":"string"},
                "rule_id":{"type":"string"},
                "granularity":{"type":"string","enum":["P1D","PT1H","PT15M"]},
                "group_by":{"type":"string","enum":["result","gameCenterDetail","gameCenterMatchmakingQueue"]},
                "filter_result":{"type":"string","description":"Request metrics: MATCHED, CANCELED or EXPIRED. Boolean rule results: the rule result value. Unsupported elsewhere."},
                "limit":{"type":"integer","minimum":1,"maximum":200}
            })),
            &["metric", "granularity"],
            true,
            false,
        ),
    ]
}

/// The legacy schema had no way to send the required public key.
pub fn enhance_key(tool: &mut Value) {
    tool["inputSchema"]["properties"]["public_key"] = json!({
        "type":"string",
        "description":"PEM public key. The call fails without it; never supply a private key."
    });
}

async fn group(client: &ApiClient, args: &Value) -> Result<Value> {
    common::object(args, &["group_id", "resource", "limit", "cursor"])?;
    let id = resource_segment(common::id(args, "group_id")?)?;
    let resource = common::optional_str(args, "resource")?.context("resource is required")?;
    let relation = RESOURCES
        .iter()
        .find(|r| r.0 == resource)
        .context("unknown resource")?
        .1;
    let path = format!("/v1/gameCenterGroups/{id}/{relation}");
    if let Some(cursor) = common::optional_str(args, "cursor")? {
        common::no_limit_with_cursor(args)?;
        let cursor = common::cursor_for(cursor, &path)?;
        return client.request("GET", cursor, Vec::new(), None).await;
    }
    let limit = common::integer(args, "limit", 50, 200)?.to_string();
    common::get(client, &path, &[("limit", &limit)]).await
}

async fn metrics(client: &ApiClient, args: &Value) -> Result<Value> {
    common::object(
        args,
        &[
            "metric",
            "queue_id",
            "rule_id",
            "granularity",
            "group_by",
            "filter_result",
            "limit",
        ],
    )?;
    let metric = common::optional_str(args, "metric")?.context("metric is required")?;
    let &(_, collection, apple, groups, filter) = METRIC_TABLE
        .iter()
        .find(|m| m.0 == metric)
        .context("unknown metric")?;
    let (key, other) = if collection == QUEUES {
        ("queue_id", "rule_id")
    } else {
        ("rule_id", "queue_id")
    };
    ensure!(
        args.get(other).is_none_or(Value::is_null),
        "{other} does not apply to {metric}"
    );
    let id = resource_segment(common::id(args, key)?)?;
    let granularity =
        common::optional_str(args, "granularity")?.context("granularity is required")?;
    ensure!(
        ["P1D", "PT1H", "PT15M"].contains(&granularity),
        "invalid granularity"
    );
    let limit = common::integer(args, "limit", 50, 200)?.to_string();
    let mut query = vec![("granularity", granularity), ("limit", limit.as_str())];
    if let Some(group_by) = common::optional_str(args, "group_by")? {
        ensure!(
            groups.contains(&group_by),
            "group_by is not supported for {metric}"
        );
        query.push(("groupBy", group_by));
    }
    if let Some(result) = common::optional_str(args, "filter_result")? {
        ensure!(filter, "filter_result is not supported for {metric}");
        // Boolean rule results have their own, unconstrained filter values.
        ensure!(
            collection != QUEUES || QUEUE_RESULTS.contains(&result),
            "filter_result for {metric} must be MATCHED, CANCELED or EXPIRED"
        );
        query.push(("filter[result]", result));
    }
    common::get(
        client,
        &format!("/v1/{collection}/{id}/metrics/{apple}"),
        &query,
    )
    .await
}

/// Always handled here: the legacy code would send an empty public key.
async fn key(client: &ApiClient, args: &Value) -> Result<Value> {
    let public_key = common::optional_str(args, "public_key")?.context("public_key is required")?;
    common::object(args, &["app_id", "public_key"])?;
    let app = common::id(args, "app_id")?;
    ensure!(
        !public_key.contains("PRIVATE KEY") && public_key.len() <= 8192,
        "public_key must be a public key only"
    );
    let body = json!({"data":{
        "type":"alternativeDistributionKeys",
        "attributes":{"publicKey":public_key},
        "relationships":{"app":{"data":{"type":"apps","id":app}}}
    }});
    common::write(
        client,
        "POST",
        "/v1/alternativeDistributionKeys",
        Some(body),
    )
    .await
}

pub async fn handle(client: &ApiClient, name: &str, args: &Value) -> Result<Option<Value>> {
    match name {
        GROUP => group(client, args).await.map(Some),
        METRICS => metrics(client, args).await.map(Some),
        KEY_NAME => key(client, args).await.map(Some),
        _ => Ok(None),
    }
}
