//! What a call would touch: the endpoint a cursor may continue and the
//! resources named by a request. Everything here works offline.
use crate::{api_tools, catalog, expansion};
use anyhow::{Context, Result, bail};
use percent_encoding::percent_decode_str;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

/// A JSON:API resource named by a request.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Resource {
    pub kind: String,
    pub id: String,
}

pub struct Target {
    pub resources: BTreeSet<Resource>,
    /// The request itself names an app or a resource of one. Arguments that do
    /// not reach the request, such as `app_id` next to a cursor, prove nothing.
    pub scoped: bool,
    /// The endpoint serves Apple's public reference data, not account data.
    pub reference_data: bool,
}

/// Reference data shared by all accounts.
const REFERENCE: &[&str] = &["territories", "appCategories"];
/// Values a write may mention next to its app without being owned by it.
const VALUES: &[&str] = &[
    "territories",
    "appCategories",
    "appPricePoints",
    "betaTesters",
];

fn cursor(args: &Value) -> Option<&str> {
    args["cursor"].as_str().filter(|value| !value.is_empty())
}

fn segments(path: &str) -> Vec<Vec<u8>> {
    path.split('/')
        .map(|part| percent_decode_str(part).collect())
        .collect()
}

/// The request a catalogue tool would send without its cursor. Arguments that
/// a feature module added are left out; [`id_arguments`] covers their IDs.
fn first_request(name: &str, args: &Value) -> Result<api_tools::ApiRequest> {
    let known = &catalog::find(name).context("unknown tool")?["inputSchema"]["properties"];
    let object = args.as_object().context("arguments must be an object")?;
    let base: Map<String, Value> = object
        .iter()
        .filter(|(key, value)| {
            *key != "cursor" && !value.is_null() && known.get(key.as_str()).is_some()
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    api_tools::prepare_request(name, &Value::Object(base))
}

/// Rejects a cursor for any path but the tool's own endpoint. Feature modules
/// know their endpoints and check their own cursors before sending.
pub fn check_cursor(name: &str, args: &Value) -> Result<()> {
    let Some(cursor) = cursor(args) else {
        return Ok(());
    };
    if catalog::find(name).is_none() {
        if expansion::domain_of(name).is_some()
            || expansion::reviews::session_tools()
                .iter()
                .any(|tool| tool["name"] == name)
        {
            return Ok(());
        }
        bail!("{name} does not accept a cursor")
    }
    let expected = first_request(name, args)
        .with_context(|| format!("{name}: pass the original IDs together with the cursor"))?;
    let url = url::Url::parse(cursor)
        .ok()
        .filter(|url| matches!(url.scheme(), "https" | "http"))
        .context("invalid pagination cursor: pass next_cursor or links.next of the previous response unchanged")?;
    if expected.method != "GET" || segments(url.path()) != segments(&expected.path) {
        bail!(
            "pagination cursor belongs to a different endpoint; pass next_cursor or links.next of {name}'s own previous response"
        )
    }
    Ok(())
}

/// Resources named by a catalogue tool's request, after its cursor was checked.
pub fn of_catalogue_tool(name: &str, args: &Value) -> Result<Target> {
    let mut request = first_request(name, args)?;
    if let Some(cursor) = cursor(args) {
        // The cursor replaces the query, including its app filter.
        request.query = url::Url::parse(cursor)
            .context("invalid pagination cursor")?
            .query_pairs()
            .into_owned()
            .collect();
    }
    let mut resources = BTreeSet::new();
    let path = segments(&request.path);
    let text = |index: usize| {
        path.get(index)
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .filter(|part| !part.is_empty())
    };
    let kind = text(2).context("request path")?;
    let reference_data = request.method == "GET" && REFERENCE.contains(&kind.as_str());
    if let Some(id) = text(3) {
        resources.insert(Resource {
            kind: kind.clone(),
            id,
        });
    }
    for (key, value) in &request.query {
        let kind = match key.as_str() {
            "filter[app]" => "apps",
            "filter[id]" if kind == "apps" => "apps",
            "filter[build]" => "builds",
            "filter[betaGroups]" => "betaGroups",
            _ => continue,
        };
        for id in value.split(',') {
            resources.insert(Resource {
                kind: kind.into(),
                id: id.trim().into(),
            });
        }
    }
    if let Some(body) = &request.body {
        let mut inline = BTreeSet::new();
        for item in body["included"].as_array().into_iter().flatten() {
            inline.extend(linkage(item));
        }
        collect(body, &inline, &mut resources);
    }
    let path_resource = (text(2), text(3));
    let scoped = |resource: &Resource| {
        !VALUES.contains(&resource.kind.as_str())
            || path_resource == (Some(resource.kind.clone()), Some(resource.id.clone()))
    };
    // IDs that the request does not show, such as those a later step uses.
    let shown: BTreeSet<String> = resources
        .iter()
        .map(|resource| resource.id.clone())
        .collect();
    resources.retain(scoped);
    let names_resource = !resources.is_empty();
    for (key, id) in id_arguments(args) {
        if !shown.contains(&id) && !ATTRIBUTES.contains(&key.as_str()) {
            resources.insert(argument(&key, id)?);
        }
    }
    Ok(Target {
        resources,
        scoped: names_resource,
        reference_data,
    })
}

fn linkage(value: &Value) -> Option<Resource> {
    Some(Resource {
        kind: value["type"].as_str()?.into(),
        id: value["id"].as_str()?.into(),
    })
}

fn collect(value: &Value, inline: &BTreeSet<Resource>, out: &mut BTreeSet<Resource>) {
    match value {
        Value::Object(fields) => {
            out.extend(linkage(value).filter(|found| !inline.contains(found)));
            fields.values().for_each(|item| collect(item, inline, out));
        }
        Value::Array(items) => items.iter().for_each(|item| collect(item, inline, out)),
        _ => {}
    }
}

/// Arguments that end in `_id` but are attribute values chosen by the caller.
const ATTRIBUTES: &[&str] = &["product_id", "offer_id"];

/// Resource type of an ID argument that the request itself does not show. A
/// wrong guess is safe: the lookup of its owner then fails and refuses the call.
const ARGUMENTS: &[(&str, &str)] = &[
    ("app_id", "apps"),
    ("app_ids", "apps"),
    ("version_id", "appStoreVersions"),
    ("app_store_version_id", "appStoreVersions"),
    ("build_id", "builds"),
    ("build_ids", "builds"),
    ("beta_group_id", "betaGroups"),
    ("beta_group_ids", "betaGroups"),
    ("app_info_id", "appInfos"),
    ("review_submission_id", "reviewSubmissions"),
    ("review_detail_id", "appStoreReviewDetails"),
    ("screenshot_set_id", "appScreenshotSets"),
    ("preview_set_id", "appPreviewSets"),
    ("localization_id", "appStoreVersionLocalizations"),
    ("copy_from_version_id", "appStoreVersions"),
    ("screenshot_ids", "appScreenshots"),
    ("primary_category_id", "appCategories"),
    ("primary_subcategory_one_id", "appCategories"),
    ("primary_subcategory_two_id", "appCategories"),
    ("secondary_category_id", "appCategories"),
    ("secondary_subcategory_one_id", "appCategories"),
    ("secondary_subcategory_two_id", "appCategories"),
];

/// Resources of a tool whose ID arguments name everything it touches.
pub fn of_arguments(args: &Value) -> Result<BTreeSet<Resource>> {
    let mut resources: BTreeSet<Resource> = id_arguments(args)
        .into_iter()
        .map(|(key, id)| argument(&key, id))
        .collect::<Result<_>>()?;
    resources.retain(|resource| !VALUES.contains(&resource.kind.as_str()));
    Ok(resources)
}

fn argument(key: &str, id: String) -> Result<Resource> {
    let (_, kind) = ARGUMENTS
        .iter()
        .find(|(name, _)| *name == key)
        .with_context(|| format!("the app that owns {key} cannot be determined"))?;
    Ok(Resource {
        kind: (*kind).into(),
        id,
    })
}

/// Every supplied value whose key names an ID, at any depth.
fn id_arguments(args: &Value) -> Vec<(String, String)> {
    fn walk(key: &str, value: &Value, out: &mut Vec<(String, String)>) {
        match value {
            Value::Object(fields) => fields.iter().for_each(|(k, v)| walk(k, v, out)),
            Value::Array(items) => items.iter().for_each(|item| walk(key, item, out)),
            Value::Null | Value::Bool(_) => {}
            _ if matches!(key, "id" | "ids") || key.ends_with("_id") || key.ends_with("_ids") => {
                let id = value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned);
                if !id.is_empty() {
                    out.push((key.into(), id));
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk("", args, &mut out);
    out
}
