//! GET-only reads that keep "absent" and "unreadable" apart.
use crate::{api_error::ApiError, api_tools::resource_segment, client::ApiClient};
use serde_json::Value;

const MAX_PAGES: usize = 20;

pub enum Fetch {
    Found(Value),
    /// HTTP 404 or `data: null`: the resource is not configured.
    Missing,
    Unreadable(String),
}
impl Fetch {
    pub fn data(&self) -> Option<&Value> {
        match self {
            Self::Found(value) => Some(&value["data"]),
            _ => None,
        }
    }
}

fn owned(query: &[(&str, &str)]) -> Vec<(String, String)> {
    query
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

pub async fn get(client: &ApiClient, path: &str, query: &[(&str, &str)]) -> Fetch {
    match client.request("GET", path, owned(query), None).await {
        Ok(value) => match value.get("data") {
            Some(Value::Null) => Fetch::Missing,
            Some(data) if data["id"].is_string() => Fetch::Found(value),
            _ => Fetch::Unreadable(format!("unexpected response from {path}")),
        },
        Err(error) => match error.downcast_ref::<ApiError>() {
            Some(api) if api.status == 404 => Fetch::Missing,
            _ => Fetch::Unreadable(error.to_string()),
        },
    }
}

/// The next page, if Apple names one. Anything but an absent or null link must
/// be followed, so a malformed one is an error rather than the end.
fn next_page(page: &Value) -> Result<Option<String>, ()> {
    let next = match page.get("links") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Object(links)) => links.get("next"),
        Some(_) => return Err(()),
    };
    match next {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(next)) if !next.trim().is_empty() => Ok(Some(next.clone())),
        Some(_) => Err(()),
    }
}

/// Every item of a collection. A partial result is an error, so a truncated
/// listing can never turn into a pass.
pub async fn list(
    client: &ApiClient,
    path: &str,
    query: &[(&str, &str)],
) -> Result<Vec<Value>, String> {
    let mut path = path.to_owned();
    let mut query = owned(query);
    query.push(("limit".into(), "200".into()));
    let mut items = Vec::new();
    for _ in 0..MAX_PAGES {
        let mut page = client
            .request("GET", &path, std::mem::take(&mut query), None)
            .await
            .map_err(|e| e.to_string())?;
        match page.get_mut("data").map(Value::take) {
            Some(Value::Array(data)) => items.extend(data),
            _ => return Err(format!("unexpected response from {path}")),
        }
        match next_page(&page) {
            Ok(Some(next)) => path = next,
            Ok(None) => return Ok(items),
            Err(()) => return Err(format!("unreadable next page link from {path}")),
        }
    }
    Err(format!("{path} has more pages than the check reads"))
}

/// A path around an ID taken from a response.
pub fn child(prefix: &str, id: &Value, suffix: &str) -> Result<String, String> {
    let id = id
        .as_str()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("response lacks an ID for {prefix}"))?;
    let segment = resource_segment(id).map_err(|e| e.to_string())?;
    Ok(format!("{prefix}/{segment}{suffix}"))
}

/// The `included` resource a to-one relationship points to.
/// `Ok(None)` means Apple said there is none; `Err` means it did not say.
pub fn included<'a>(document: &'a Value, relationship: &str) -> Result<Option<&'a Value>, String> {
    let link = document["data"]["relationships"][relationship]
        .get("data")
        .ok_or_else(|| format!("response lacks the {relationship} relationship"))?;
    if link.is_null() {
        return Ok(None);
    }
    document["included"]
        .as_array()
        .and_then(|all| {
            all.iter()
                .find(|r| r["type"] == link["type"] && r["id"] == link["id"])
        })
        .map(Some)
        .ok_or_else(|| format!("response does not include the {relationship} resource"))
}

/// The ID of a resource or resource link of the expected type.
pub fn id_of<'a>(resource: &'a Value, kind: &str) -> Option<&'a str> {
    resource["id"]
        .as_str()
        .filter(|id| !id.is_empty() && resource["type"] == kind)
}

/// Trimmed text of an attribute, empty when unset. `Err` means the value is
/// not text, so nothing can be said about it.
pub fn text<'a>(resource: &'a Value, key: &str) -> Result<&'a str, String> {
    match &resource["attributes"][key] {
        Value::Null => Ok(""),
        Value::String(value) => Ok(value.trim()),
        _ => Err(format!("{key} is not readable")),
    }
}

pub fn filled(resource: &Value, key: &str) -> bool {
    resource["attributes"][key]
        .as_str()
        .is_some_and(|v| !v.trim().is_empty())
}
