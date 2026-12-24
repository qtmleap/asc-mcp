//! Xcode Cloud diagnostics (X1) and remaining Game Center, alternative
//! distribution and routing areas (G1). Every route is a fixed, typed entry
//! checked against the bundled Apple OpenAPI document; there is no raw route.
#[path = "diagnostics/assets.rs"]
mod assets;
#[path = "diagnostics/ci_diagnose.rs"]
mod ci_diagnose;
#[path = "diagnostics/ci_start.rs"]
mod ci_start;
#[path = "diagnostics/common.rs"]
mod common;
#[path = "diagnostics/routes.rs"]
mod routes;
#[path = "diagnostics/routes_ci.rs"]
mod routes_ci;
#[path = "diagnostics/routes_distribution.rs"]
mod routes_distribution;
#[path = "diagnostics/routes_game_center.rs"]
mod routes_game_center;
#[path = "diagnostics/routes_matchmaking.rs"]
mod routes_matchmaking;
#[path = "diagnostics/special.rs"]
mod special;
#[path = "diagnostics/workflow_schema.rs"]
mod workflow_schema;

use crate::client::ApiClient;
use anyhow::Result;
use serde_json::Value;

fn route_tables() -> [&'static [routes::Route]; 4] {
    [
        routes_ci::ROUTES,
        routes_game_center::ROUTES,
        routes_matchmaking::ROUTES,
        routes_distribution::ROUTES,
    ]
}

/// Descriptors for the tools added by this domain.
pub fn tools() -> Vec<Value> {
    let mut tools = vec![ci_diagnose::tool()];
    tools.extend(route_tables().into_iter().flatten().map(routes::tool));
    tools.extend(special::tools());
    tools.extend(assets::tools());
    tools
}

/// Extend the legacy `start_ci_build_run` and `create_alternative_distribution_key`
/// descriptors. Existing required arguments are unchanged; key creation also
/// refuses a call without `public_key` at run time.
pub fn enhance(tools: &mut [Value]) {
    for tool in tools {
        match tool["name"].as_str() {
            Some(ci_start::NAME) => ci_start::enhance(tool),
            Some(special::KEY_NAME) => special::enhance_key(tool),
            _ => {}
        }
    }
}

/// `Ok(None)` means the call is not handled here and legacy dispatch applies.
pub async fn handle(client: &ApiClient, name: &str, args: &Value) -> Result<Option<Value>> {
    if let Some(route) = route_tables()
        .into_iter()
        .flatten()
        .find(|route| route.name == name)
    {
        return routes::run(client, route, args).await.map(Some);
    }
    match name {
        ci_diagnose::NAME => ci_diagnose::run(client, args).await.map(Some),
        ci_start::NAME => ci_start::run(client, args).await.map(Some),
        _ => match special::handle(client, name, args).await? {
            Some(value) => Ok(Some(value)),
            None => assets::handle(client, name, args).await,
        },
    }
}

#[cfg(test)]
#[path = "diagnostics/deadline_tests.rs"]
mod deadline_tests;
#[cfg(test)]
#[path = "diagnostics/spec_tests.rs"]
mod spec_tests;
