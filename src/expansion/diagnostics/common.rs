//! Argument validation, descriptors, bounded pagination and output redaction.
use crate::{api_error::ApiError, api_tools::resource_segment, client::ApiClient};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};
use tokio::time::{Instant, timeout_at};

const UNCERTAIN: &str =
    "write outcome is uncertain; read the resource state before retrying (not retried)";

pub fn descriptor(
    name: &str,
    description: &str,
    properties: Map<String, Value>,
    required: &[&str],
    read_only: bool,
    destructive: bool,
) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        },
        "annotations": {
            "readOnlyHint": read_only,
            "destructiveHint": destructive,
            "idempotentHint": read_only,
            "openWorldHint": true
        }
    })
}

/// The argument object with unknown names rejected before any request is made.
pub fn object<'a>(args: &'a Value, allowed: &[&str]) -> Result<&'a Map<String, Value>> {
    let object = args.as_object().context("arguments must be an object")?;
    for key in object.keys() {
        ensure!(allowed.contains(&key.as_str()), "unknown argument {key}");
    }
    Ok(object)
}

pub fn optional_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s)),
        _ => bail!("{key} must be a nonblank string"),
    }
}

/// An identifier that is safe both as a path segment and in a relationship.
pub fn id<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    let value = optional_str(args, key)?.with_context(|| format!("{key} is required"))?;
    ensure!(
        value.len() <= 512 && !value.chars().any(|c| c.is_whitespace() || c.is_control()),
        "{key} is not a valid resource ID"
    );
    resource_segment(value)?;
    Ok(value)
}

pub fn integer(args: &Value, key: &str, default: u64, max: u64) -> Result<u64> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_u64()
            .filter(|n| (1..=max).contains(n))
            .with_context(|| format!("{key} must be an integer from 1 to {max}")),
    }
}

/// Validate the subset of JSON Schema that these descriptors use.
pub fn check(schema: &Value, value: &Value, at: &str) -> Result<()> {
    let types: Vec<&str> = match &schema["type"] {
        Value::String(s) => vec![s.as_str()],
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let matches = |kind: &str| match kind {
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "null" => value.is_null(),
        _ => false,
    };
    ensure!(
        types.is_empty() || types.iter().any(|kind| matches(kind)),
        "{at} has the wrong type"
    );
    if let Some(allowed) = schema["enum"].as_array() {
        ensure!(allowed.contains(value), "{at} is not an allowed value");
    }
    if let Some(items) = value.as_array() {
        for (i, item) in items.iter().enumerate() {
            check(&schema["items"], item, &format!("{at}[{i}]"))?;
        }
    }
    if let (Some(fields), Some(properties)) = (value.as_object(), schema["properties"].as_object())
    {
        for (key, field) in fields {
            let property = properties
                .get(key)
                .with_context(|| format!("unknown field {at}.{key}"))?;
            check(property, field, &format!("{at}.{key}"))?;
        }
        for key in schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            ensure!(fields.contains_key(key), "{at}.{key} is required");
        }
    }
    Ok(())
}

/// Send one write. Anything other than a definitive 4xx leaves the outcome open.
pub async fn write(
    client: &ApiClient,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Result<Value> {
    client
        .request(method, path, Vec::new(), body)
        .await
        .map_err(|e| {
            if e.downcast_ref::<ApiError>().is_some_and(|a| a.status < 500) {
                e
            } else {
                e.context(UNCERTAIN)
            }
        })
}

pub async fn get(client: &ApiClient, path: &str, query: &[(&str, &str)]) -> Result<Value> {
    let query = query
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    client.request("GET", path, query, None).await
}

/// A cursor already fixes the page size, so a second one is refused, not dropped.
pub fn no_limit_with_cursor(args: &Value) -> Result<()> {
    ensure!(
        args.get("limit").is_none_or(Value::is_null),
        "limit cannot be combined with cursor"
    );
    Ok(())
}

/// Accept a pagination cursor only when it addresses the same collection.
pub fn cursor_for<'a>(cursor: &'a str, path: &str) -> Result<&'a str> {
    let url = url::Url::parse(cursor).map_err(|_| anyhow::anyhow!("invalid pagination cursor"))?;
    ensure!(
        url.path() == path,
        "pagination cursor belongs to a different collection"
    );
    Ok(cursor)
}

pub struct Pages {
    pub data: Vec<Value>,
    /// True when Apple had further pages that were not read.
    pub more: bool,
    /// True when the deadline stopped the read after at least one page.
    pub timed_out: bool,
}

/// Follow at most `max_pages` pages of 200 resources.
pub async fn pages(client: &ApiClient, path: &str, max_pages: usize) -> Result<Pages> {
    pages_until(client, path, max_pages, None).await
}

const DEADLINE: &str = "not read before the time budget ran out";

async fn bounded<T>(deadline: Option<Instant>, read: impl Future<Output = Result<T>>) -> Result<T> {
    match deadline {
        Some(at) => timeout_at(at, read).await.context(DEADLINE)?,
        None => read.await,
    }
}

/// `pages` that stops at `deadline`, keeping the pages already read.
pub async fn pages_until(
    client: &ApiClient,
    path: &str,
    max_pages: usize,
    deadline: Option<Instant>,
) -> Result<Pages> {
    let mut data = Vec::new();
    let mut response = bounded(deadline, get(client, path, &[("limit", "200")])).await?;
    for page in 1.. {
        data.extend(
            response["data"]
                .as_array()
                .context("API list response has no data array")?
                .iter()
                .cloned(),
        );
        let Some(next) = response["links"]["next"].as_str() else {
            break;
        };
        if page >= max_pages {
            return Ok(Pages {
                data,
                more: true,
                timed_out: false,
            });
        }
        let next = cursor_for(next, path)?.to_owned();
        let read = client.request("GET", &next, Vec::new(), None);
        response = match bounded(deadline, read).await {
            Ok(response) => response,
            Err(e) if e.is::<tokio::time::error::Elapsed>() => {
                return Ok(Pages {
                    data,
                    more: true,
                    timed_out: true,
                });
            }
            Err(e) => return Err(e),
        };
    }
    Ok(Pages {
        data,
        more: false,
        timed_out: false,
    })
}

/// Remove bearer-style download and upload material before output.
pub fn redact(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(redact),
        Value::Object(map) => {
            for (key, field) in map.iter_mut() {
                if matches!(
                    key.as_str(),
                    "downloadUrl" | "uploadOperations" | "alternativeDistributionKeyBlob"
                ) && !field.is_null()
                {
                    *field = json!("[REDACTED]");
                } else if key == "attributes" && field.get("url").is_some_and(|u| !u.is_null()) {
                    field["url"] = json!("[REDACTED]");
                    redact(field);
                } else {
                    redact(field);
                }
            }
        }
        _ => {}
    }
}
