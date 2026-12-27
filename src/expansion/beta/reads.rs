//! Read-only usage metrics and recruitment criteria.
use super::args;
use crate::client::ApiClient;
use anyhow::{Result, anyhow, ensure};
use serde_json::Value;

async fn get(client: &ApiClient, path: &str) -> Result<Value> {
    client.request("GET", path, Vec::new(), None).await
}

fn period(arguments: &Value) -> Vec<(String, String)> {
    arguments["period"]
        .as_str()
        .map(|value| vec![("period".into(), value.into())])
        .unwrap_or_default()
}

async fn group_or_app_usage(client: &ApiClient, arguments: &Value) -> Result<Value> {
    let app = arguments.get("app_id").is_some();
    ensure!(
        app != arguments.get("beta_group_id").is_some(),
        "pass exactly one of app_id or beta_group_id"
    );
    let path = if app {
        let id = args::segment(arguments, "app_id")?;
        format!("/v1/apps/{id}/metrics/betaTesterUsages")
    } else {
        let id = args::segment(arguments, "beta_group_id")?;
        format!("/v1/betaGroups/{id}/metrics/betaTesterUsages")
    };
    let mut query = period(arguments);
    if arguments["group_by_tester"] == true {
        query.push(("groupBy".into(), "betaTesters".into()));
    }
    if arguments.get("tester_id").is_some() {
        let tester = args::id(arguments, "tester_id")?;
        query.push(("filter[betaTesters]".into(), tester.into()));
    }
    args::page(client, &path, arguments, query).await
}

/// `filter[apps]` is always sent, which the shared pager would treat as a filter
/// combined with a cursor, so the cursor case is handled here.
async fn tester_usage(client: &ApiClient, arguments: &Value) -> Result<Value> {
    let tester = args::segment(arguments, "tester_id")?;
    let app = args::id(arguments, "app_id")?;
    let path = format!("/v1/betaTesters/{tester}/metrics/betaTesterUsages");
    if let Some(cursor) = arguments["cursor"].as_str() {
        ensure!(
            arguments.get("limit").is_none() && arguments.get("period").is_none(),
            "cursor cannot be combined with limit or filters"
        );
        let url = url::Url::parse(cursor).map_err(|_| anyhow!("invalid pagination cursor"))?;
        ensure!(
            url.path() == path,
            "pagination cursor does not belong to this collection"
        );
        return get(client, url.as_str()).await;
    }
    let mut query = period(arguments);
    query.push(("filter[apps]".into(), app.into()));
    args::page(client, &path, arguments, query).await
}

pub async fn call(client: &ApiClient, name: &str, arguments: &Value) -> Result<Value> {
    match name {
        "get_beta_tester_usage_metrics" => group_or_app_usage(client, arguments).await,
        "get_individual_beta_tester_usage" => tester_usage(client, arguments).await,
        "list_beta_recruitment_criterion_options" => {
            args::page(
                client,
                "/v1/betaRecruitmentCriterionOptions",
                arguments,
                Vec::new(),
            )
            .await
        }
        _ => {
            let group = args::segment(arguments, "beta_group_id")?;
            let base = format!("/v1/betaGroups/{group}");
            match name {
                "get_beta_public_link_metrics" => {
                    let path = format!("{base}/metrics/publicLinkUsages");
                    args::page(client, &path, arguments, Vec::new()).await
                }
                "get_beta_recruitment_criteria" => {
                    get(client, &format!("{base}/betaRecruitmentCriteria")).await
                }
                "check_beta_recruitment_compatible_build" => {
                    let path = format!("{base}/betaRecruitmentCriterionCompatibleBuildCheck");
                    get(client, &path).await
                }
                _ => Err(anyhow!("unknown beta tool")),
            }
        }
    }
}
