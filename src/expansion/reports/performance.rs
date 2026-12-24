//! Performance metrics and diagnostic logs with the media types Apple's
//! schema lists, plus the regression summary.
use super::schema::{METRIC_TYPES, PLATFORMS};
use crate::{analytics::performance, api_tools::resource_segment, client::ApiClient};
use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value};

const XCODE_METRICS: &str = "application/vnd.apple.xcode-metrics+json";
const DIAGNOSTIC_LOGS: &str = "application/vnd.apple.diagnostic-logs+json";
const MAX_BODY: usize = 8 * 1024 * 1024;

fn object<'a>(args: &'a Value, known: &[&str]) -> Result<&'a Map<String, Value>> {
    let Some(object) = args.as_object() else {
        bail!("arguments must be an object")
    };
    if let Some(key) = object.keys().find(|k| !known.contains(&k.as_str())) {
        bail!(
            "unsupported argument for this Apple endpoint: {}",
            key.chars().take(40).collect::<String>()
        )
    }
    Ok(object)
}
fn resource_id(value: &Value, key: &str) -> Result<String> {
    match value.as_str() {
        Some(s)
            if !s.is_empty()
                && s.len() <= 512
                && s.bytes()
                    .all(|c| c.is_ascii_graphic() && !matches!(c, b'/' | b'\\' | b'?' | b'#')) =>
        {
            resource_segment(s)
        }
        _ => bail!("{key} must be a resource ID"),
    }
}
fn filter_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b',' | b'_' | b'-'))
}
/// Validate one filter and append it as `filter[apple]=a,b`.
fn push(query: &mut Vec<(String, String)>, apple: &str, value: &Value) -> Result<()> {
    let items: Vec<&str> = match value {
        Value::String(s) => vec![s],
        Value::Array(a) if a.len() <= 16 => a.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let count = value.as_array().map_or(1, Vec::len);
    let allowed = |s: &&str| match apple {
        "platform" => PLATFORMS.contains(s),
        "metricType" => METRIC_TYPES.contains(s),
        _ => filter_value(s),
    };
    if items.is_empty() || items.len() != count || !items.iter().all(allowed) {
        bail!("invalid {apple} filter")
    }
    query.push((format!("filter[{apple}]"), items.join(",")));
    Ok(())
}
async fn get_json(
    client: &ApiClient,
    path: &str,
    query: &[(String, String)],
    accept: &str,
) -> Result<Value> {
    let body = client
        .get_report_body(path, query, accept, MAX_BODY)
        .await?;
    serde_json::from_slice(&body).map_err(|_| anyhow!("Apple's response is not JSON"))
}

pub(super) async fn summary(client: &ApiClient, args: &Value) -> Result<Value> {
    let object = object(
        args,
        &[
            "app_id",
            "build_id",
            "platform",
            "metric_type",
            "device_type",
        ],
    )?;
    let (scope, key) = match (object.get("app_id"), object.get("build_id")) {
        (Some(_), None) => ("apps", "app_id"),
        (None, Some(_)) => ("builds", "build_id"),
        _ => bail!("provide exactly one of app_id or build_id"),
    };
    let id = resource_id(&object[key], key)?;
    let mut query = Vec::new();
    for (argument, apple) in [
        ("platform", "platform"),
        ("metric_type", "metricType"),
        ("device_type", "deviceType"),
    ] {
        if let Some(value) = object.get(argument) {
            push(&mut query, apple, value)?;
        }
    }
    let path = format!("/v1/{scope}/{id}/perfPowerMetrics");
    let metrics = get_json(client, &path, &query, XCODE_METRICS).await?;
    let mut out = performance::summarize(&metrics)?;
    out[key] = object[key].clone();
    Ok(out)
}

/// The legacy raw tool. Apple defines no paging here.
pub(super) async fn metrics(client: &ApiClient, args: &Value) -> Result<Value> {
    let object = object(args, &["app_id", "filter"])?;
    let id = resource_id(object.get("app_id").unwrap_or(&Value::Null), "app_id")?;
    let mut query = Vec::new();
    match object.get("filter") {
        None | Some(Value::Null) => {}
        Some(Value::Object(filter)) => {
            for (key, value) in filter {
                if !matches!(key.as_str(), "platform" | "metricType" | "deviceType") {
                    bail!("filter supports platform, metricType and deviceType")
                }
                push(&mut query, key, value)?;
            }
        }
        Some(_) => bail!("filter must be an object"),
    }
    let path = format!("/v1/apps/{id}/perfPowerMetrics");
    get_json(client, &path, &query, XCODE_METRICS).await
}

pub(super) async fn diagnostic_logs(client: &ApiClient, args: &Value) -> Result<Value> {
    let object = object(args, &["signature_id", "limit"])?;
    let id = resource_id(
        object.get("signature_id").unwrap_or(&Value::Null),
        "signature_id",
    )?;
    let limit = match object.get("limit") {
        None | Some(Value::Null) => 50,
        Some(v) => match v.as_i64() {
            Some(n) if n <= 0 => 50,
            Some(n) => n.min(200),
            None => bail!("limit must be an integer"),
        },
    };
    let path = format!("/v1/diagnosticSignatures/{id}/logs");
    let query = [("limit".to_owned(), limit.to_string())];
    get_json(client, &path, &query, DIAGNOSTIC_LOGS).await
}
