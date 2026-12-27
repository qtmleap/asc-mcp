//! What a guarded write would do, resolved with GET requests only.
use super::{beta, people, pricing, review, vault};
use crate::{
    api_error::ApiError,
    api_tools::{self, ApiRequest, resource_segment},
    client::ApiClient,
};
use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value, json};

const MAX_PAGES: usize = 10;
/// ID-only pages: 10,000 testers, Apple's limit for external testing.
const MAX_ID_PAGES: usize = 50;
const MAX_RESOURCES: usize = 500;
const PARALLEL: usize = 6;

pub struct Plan {
    /// Resolved resources the write acts on.
    pub target: Value,
    /// Remote state now. A change invalidates the token.
    pub current: Value,
    pub change: Value,
    /// Requests in sending order.
    pub requests: Vec<Value>,
    pub warnings: Vec<String>,
    /// State that invalidates the token but is never returned, such as tester
    /// IDs. `Null` when `current` already covers everything.
    pub bound: Value,
}

impl Plan {
    pub fn fingerprint(&self) -> String {
        vault::fingerprint(&json!([
            self.target,
            self.current,
            self.requests,
            self.bound
        ]))
    }

    pub fn preview(self, tool: &str, token: &str, expires_at: u64) -> Value {
        json!({
            "status": "preview",
            "write_performed": false,
            "tool": tool,
            "target": self.target,
            "current_state": self.current,
            "proposed_change": self.change,
            "requests": self.requests,
            "warnings": self.warnings,
            "confirmation_token": token,
            "expires_at": expires_at,
            "human_approval_attested": false,
            "next_step": "Nothing was sent. To write, repeat the same arguments with dry_run=false and this confirmation_token.",
        })
    }
}

pub async fn build(client: &ApiClient, name: &str, args: &Value) -> Result<Plan> {
    match name {
        "submit_app_for_review" => review::submit_app(client, args).await,
        "submit_review_submission" => review::submit_submission(client, args).await,
        "create_customer_review_response" => review::respond(client, args).await,
        "create_beta_build_notification" => beta::notify(client, args).await,
        "invite_beta_tester" => beta::invite(client, args).await,
        "create_user_invitation" => people::invite(client, args).await,
        "create_app_availability" => pricing::availability(client, args).await,
        "set_app_price_schedule" => pricing::schedule(client, args).await,
        _ => bail!("no preview exists for {name}"),
    }
}

/// The request the dispatcher will send for these arguments.
pub fn request(name: &str, args: &Value) -> Result<ApiRequest> {
    // An argument the request builder does not know would be missing from the
    // preview, so refuse it instead of showing an incomplete request.
    let tool = crate::catalog::find(name).ok_or_else(|| anyhow!("unknown tool: {name}"))?;
    let known = &tool["inputSchema"]["properties"];
    if let Some(key) = args
        .as_object()
        .into_iter()
        .flat_map(Map::keys)
        .find(|key| known.get(key.as_str()).is_none())
    {
        bail!("{name} cannot preview argument {key}; nothing was sent");
    }
    api_tools::prepare_request(name, args)
}

pub fn shown(request: &ApiRequest) -> Value {
    let mut out = json!({"method": request.method, "path": request.path});
    if !request.query.is_empty() {
        out["query"] = json!(request.query);
    }
    if let Some(body) = &request.body {
        out["body"] = body.clone();
    }
    out
}

/// A required, nonblank string argument.
pub fn text<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| anyhow!("{key} must be a nonblank string"))
}

pub async fn get(client: &ApiClient, path: &str, query: &[(&str, &str)]) -> Result<Value> {
    let query = query
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    client.request("GET", path, query, None).await
}

/// `/v1/<collection>/<id><suffix>` with the ID as one escaped segment.
pub fn path(collection: &str, id: &str, suffix: &str) -> Result<String> {
    if id.trim().is_empty() || id.chars().any(char::is_control) {
        bail!("invalid {collection} ID");
    }
    Ok(format!("/{collection}/{}{suffix}", resource_segment(id)?))
}

/// One resource, checked to be the one that was asked for.
pub async fn resource(
    client: &ApiClient,
    version: &str,
    kind: &str,
    id: &str,
    query: &[(&str, &str)],
) -> Result<Value> {
    let body = get(client, &path(&format!("{version}/{kind}"), id, "")?, query).await?;
    if body["data"]["type"] != kind || body["data"]["id"] != id {
        bail!("App Store Connect returned a different resource than {kind} {id}");
    }
    Ok(body)
}

/// Every page of a list. Fails when it is unreasonably long or shorter than the
/// total Apple reports: a partial snapshot would make a preview misleading.
async fn pages(
    client: &ApiClient,
    path: &str,
    query: &[(&str, &str)],
    max: usize,
) -> Result<Value> {
    let mut query = query.to_vec();
    query.push(("limit", "200"));
    let (mut data, mut included) = (Vec::new(), Vec::new());
    let mut body = get(client, path, &query).await?;
    for _ in 0..max {
        let Some(Value::Array(rows)) = body.get_mut("data").map(Value::take) else {
            bail!("App Store Connect returned an unexpected list");
        };
        data.extend(rows);
        if let Some(Value::Array(rows)) = body.get_mut("included").map(Value::take) {
            included.extend(rows);
        }
        // The client only follows URLs on its own API origin.
        let Some(next) = body["links"]["next"].as_str().map(str::to_owned) else {
            let total = body["meta"]["paging"]["total"].as_u64().unwrap_or(0);
            if (data.len() as u64) < total {
                bail!(
                    "App Store Connect returned an incomplete list; nothing was sent. Preview again"
                );
            }
            return Ok(json!({"data": data, "included": included}));
        };
        body = get(client, &next, &[]).await?;
    }
    bail!("the current state has more than {max} pages and cannot be previewed completely")
}

pub async fn list(client: &ApiClient, path: &str, query: &[(&str, &str)]) -> Result<Value> {
    pages(client, path, query, MAX_PAGES).await
}

/// All IDs of a to-many relationship, sorted. Reads linkages only, so no names
/// or emails are fetched.
async fn linkages(client: &ApiClient, path: &str) -> Result<Vec<String>> {
    let body = pages(client, path, &[], MAX_ID_PAGES).await?;
    let mut ids = rows(&body)
        .map(|item| item["id"].as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| anyhow!("App Store Connect returned an entry without an ID"))?;
    let read = ids.len();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() != read {
        // A repeated entry means the list moved while it was being paged.
        bail!("the list changed while it was read; nothing was sent. Preview again");
    }
    Ok(ids)
}

/// [`linkages`] of several paths, a few at a time, in the order given.
pub async fn all_linkages(client: &ApiClient, paths: &[String]) -> Result<Vec<Vec<String>>> {
    if paths.len() > MAX_RESOURCES {
        bail!("a preview can read at most {MAX_RESOURCES} lists; nothing was sent");
    }
    let mut found = Vec::with_capacity(paths.len());
    for chunk in paths.chunks(PARALLEL) {
        let tasks: Vec<_> = chunk
            .iter()
            .map(|path| {
                let (client, path) = (client.clone(), path.clone());
                tokio::spawn(async move { linkages(&client, &path).await })
            })
            .collect();
        for task in tasks {
            found.push(task.await??);
        }
    }
    Ok(found)
}

/// Several resources of one kind, a few at a time, in the order given.
pub async fn resources(
    client: &ApiClient,
    version: &'static str,
    kind: &'static str,
    ids: &[&str],
    query: &'static [(&'static str, &'static str)],
) -> Result<Vec<Value>> {
    if ids.len() > MAX_RESOURCES {
        bail!("a preview can resolve at most {MAX_RESOURCES} {kind}; nothing was sent");
    }
    let mut found = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(PARALLEL) {
        let tasks: Vec<_> = chunk
            .iter()
            .map(|id| {
                let (client, id) = (client.clone(), (*id).to_owned());
                tokio::spawn(async move { resource(&client, version, kind, &id, query).await })
            })
            .collect();
        for task in tasks {
            found.push(task.await??);
        }
    }
    Ok(found)
}

/// `None` for HTTP 404, for resources that may not exist yet.
pub fn optional(result: Result<Value>) -> Result<Option<Value>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error)
            if error
                .downcast_ref::<ApiError>()
                .is_some_and(|e| e.status == 404) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

pub fn rows(body: &Value) -> impl Iterator<Item = &Value> {
    body["data"].as_array().into_iter().flatten()
}

/// ID in a to-one relationship.
pub fn linked<'a>(data: &'a Value, relationship: &str) -> Option<&'a str> {
    data["relationships"][relationship]["data"]["id"].as_str()
}

/// The included resource a to-one relationship points at.
pub fn included<'a>(body: &'a Value, data: &Value, relationship: &str) -> &'a Value {
    let link = &data["relationships"][relationship]["data"];
    body["included"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| {
            link["id"].is_string() && item["id"] == link["id"] && item["type"] == link["type"]
        })
        .unwrap_or(&Value::Null)
}

/// Named attributes only, so unrelated or personal fields are not echoed.
pub fn pick(resource: &Value, attributes: &[&str]) -> Value {
    let mut out = Map::new();
    if let Some(id) = resource["id"].as_str() {
        out.insert("id".into(), json!(id));
    }
    for key in attributes {
        if let Some(value) = resource["attributes"].get(*key).filter(|v| !v.is_null()) {
            out.insert((*key).into(), value.clone());
        }
    }
    Value::Object(out)
}

pub async fn app(client: &ApiClient, id: &str) -> Result<Value> {
    let body = resource(client, "v1", "apps", id, &[]).await?;
    Ok(pick(&body["data"], &["name", "bundleId"]))
}
