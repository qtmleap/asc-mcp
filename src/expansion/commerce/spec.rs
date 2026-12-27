//! Declarative commerce requests. One table entry yields both the MCP schema
//! and the validated Apple request, so the two cannot drift apart.
use crate::{api_error::ApiError, api_tools::resource_segment, client::ApiClient};
use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::NaiveDate;
use serde_json::{Map, Value, json};

pub const DURATIONS: &[&str] = &[
    "THREE_DAYS",
    "ONE_WEEK",
    "TWO_WEEKS",
    "ONE_MONTH",
    "TWO_MONTHS",
    "THREE_MONTHS",
    "SIX_MONTHS",
    "ONE_YEAR",
];
pub const OFFER_MODES: &[&str] = &["PAY_AS_YOU_GO", "PAY_UP_FRONT", "FREE_TRIAL"];
pub const PLAN_TYPES: &[&str] = &["MONTHLY", "UPFRONT"];
const MAX_TEXT: usize = 4000;

#[derive(Clone, Copy)]
pub enum Kind {
    Id,
    Text,
    Bool,
    /// Integer with this minimum.
    Int(i64),
    Date,
    Enum(&'static [&'static str]),
}
/// Where a field goes in the request.
#[derive(Clone, Copy)]
pub enum Place {
    Attribute(&'static str),
    /// (relationship name, resource type)
    Relation(&'static str, &'static str),
    Query(&'static str),
}
#[derive(Clone, Copy)]
pub struct Field {
    pub arg: &'static str,
    pub kind: Kind,
    pub required: bool,
    pub place: Place,
    pub doc: &'static str,
}
/// Path as (prefix, ID argument, ID description, suffix).
pub type IdPath = (&'static str, &'static str, &'static str, &'static str);
#[derive(Clone, Copy)]
pub enum Op {
    Get(IdPath, &'static [(&'static str, &'static str)]),
    /// Like `Get`, plus `territory_ids` (when true), `limit` and `cursor`.
    List(IdPath, &'static [(&'static str, &'static str)], bool),
    Create(&'static str),
    Update(&'static str, &'static str),
    Delete(&'static str, &'static str),
}
pub struct Tool {
    pub name: &'static str,
    pub title: &'static str,
    pub doc: &'static str,
    pub op: Op,
    pub fields: &'static [Field],
}
#[derive(Debug, PartialEq)]
pub struct Request {
    pub method: &'static str,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub body: Option<Value>,
}

pub fn id_schema(doc: &str) -> Value {
    json!({"type":"string","minLength":1,"maxLength":512,"description":doc})
}
pub fn territory_schema() -> Value {
    json!({"type":"string","pattern":"^[A-Z]{3}$","description":"Three-letter territory ID, e.g. USA (from list_territories)."})
}
fn field_schema(field: &Field) -> Value {
    match field.kind {
        Kind::Id => id_schema(field.doc),
        Kind::Text => {
            json!({"type":"string","minLength":1,"maxLength":MAX_TEXT,"description":field.doc})
        }
        Kind::Bool => json!({"type":"boolean","description":field.doc}),
        Kind::Int(min) => json!({"type":"integer","minimum":min,"description":field.doc}),
        Kind::Date => {
            json!({"type":"string","format":"date","description":format!("{} (YYYY-MM-DD)", field.doc)})
        }
        Kind::Enum(values) => json!({"type":"string","enum":values,"description":field.doc}),
    }
}
pub fn annotations(title: &str, read: bool, destructive: bool, idempotent: bool) -> Value {
    if read {
        json!({"title":title,"readOnlyHint":true,"openWorldHint":true})
    } else {
        json!({"title":title,"readOnlyHint":false,"destructiveHint":destructive,"idempotentHint":idempotent,"openWorldHint":true})
    }
}
pub fn object_schema(properties: Map<String, Value>, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}
pub fn descriptor(tool: &Tool) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::new();
    let hints = match tool.op {
        Op::Get(path, _) | Op::List(path, _, _) => {
            properties.insert(path.1.into(), id_schema(path.2));
            required.push(path.1);
            annotations(tool.title, true, false, true)
        }
        Op::Create(_) => annotations(tool.title, false, false, false),
        Op::Update(_, id) | Op::Delete(_, id) => {
            properties.insert(id.into(), id_schema("ID of the resource to change."));
            required.push(id);
            annotations(tool.title, false, true, true)
        }
    };
    if let Op::List(_, _, territories) = tool.op {
        if territories {
            properties.insert("territory_ids".into(), json!({"type":"array","minItems":1,"items":territory_schema(),"description":"Return only these territories."}));
        }
        properties.insert("limit".into(), json!({"type":"integer","minimum":1,"maximum":200,"default":50,"description":"Page size."}));
        properties.insert("cursor".into(), json!({"type":"string","minLength":1,"description":"links.next URL from the previous response of this tool. It carries the original filters and limit, so pass only the parent ID with it."}));
    }
    for field in tool.fields {
        properties.insert(field.arg.into(), field_schema(field));
        if field.required {
            required.push(field.arg);
        }
    }
    json!({"name":tool.name,"title":tool.title,"description":tool.doc,
        "inputSchema":object_schema(properties, &required),"annotations":hints})
}

/// Rejects non-objects, unknown keys and nulls before anything else runs.
pub fn known_keys(args: &Value, allowed: &[&str]) -> Result<()> {
    let object = args.as_object().context("arguments must be an object")?;
    for (key, value) in object {
        ensure!(
            allowed.contains(&key.as_str()),
            "unknown argument {key}; valid arguments: {}",
            allowed.join(", ")
        );
        ensure!(!value.is_null(), "{key} must not be null; omit it instead");
    }
    Ok(())
}
pub fn id<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    let value = args[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .with_context(|| format!("{key} is required and must be a nonblank string"))?;
    ensure!(
        value.len() <= 512 && value.bytes().all(|b| b.is_ascii_graphic()),
        "{key} is not a valid resource ID"
    );
    resource_segment(value).with_context(|| format!("{key} is not a valid resource ID"))?;
    Ok(value)
}
pub fn territory<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key]
        .as_str()
        .filter(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_uppercase()))
        .with_context(|| format!("{key} must be a three-letter territory ID such as USA"))
}
pub fn date(args: &Value, key: &str) -> Result<Option<NaiveDate>> {
    let Some(value) = args.get(key) else {
        return Ok(None);
    };
    value
        .as_str()
        .filter(|s| s.len() == 10)
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .map(Some)
        .with_context(|| format!("{key} must be a valid YYYY-MM-DD date"))
}
fn checked(field: &Field, args: &Value) -> Result<Option<Value>> {
    let key = field.arg;
    let Some(value) = args.get(key) else {
        ensure!(!field.required, "{key} is required");
        return Ok(None);
    };
    match field.kind {
        Kind::Id => {
            id(args, key)?;
        }
        Kind::Text => ensure!(
            value
                .as_str()
                .is_some_and(|s| !s.trim().is_empty() && s.chars().count() <= MAX_TEXT),
            "{key} must be a nonblank string of at most {MAX_TEXT} characters"
        ),
        Kind::Bool => ensure!(value.is_boolean(), "{key} must be a boolean"),
        Kind::Int(min) => ensure!(
            value.as_i64().is_some_and(|n| n >= min),
            "{key} must be an integer of at least {min}"
        ),
        Kind::Date => {
            date(args, key)?;
        }
        Kind::Enum(allowed) => ensure!(
            value.as_str().is_some_and(|s| allowed.contains(&s)),
            "invalid {key}; expected {}",
            allowed.join(", ")
        ),
    }
    Ok(Some(value.clone()))
}
fn versioned(resource: &str) -> String {
    format!("/v1/{resource}")
}
pub fn relation(kind: &str, id: &str) -> Value {
    json!({"data":{"type":kind,"id":id}})
}

/// Validates every argument and compiles the request without network access.
pub fn build(tool: &Tool, args: &Value) -> Result<Request> {
    let mut allowed: Vec<&str> = tool.fields.iter().map(|f| f.arg).collect();
    match tool.op {
        Op::Get(path, _) => allowed.push(path.1),
        Op::List(path, _, territories) => {
            allowed.extend([path.1, "limit", "cursor"]);
            if territories {
                allowed.push("territory_ids");
            }
        }
        Op::Update(_, id) | Op::Delete(_, id) => allowed.push(id),
        Op::Create(_) => {}
    }
    known_keys(args, &allowed)?;
    let (mut attributes, mut relationships) = (Map::new(), Map::new());
    let mut query = Vec::new();
    for field in tool.fields {
        let Some(value) = checked(field, args)? else {
            continue;
        };
        match field.place {
            Place::Attribute(name) => {
                attributes.insert(name.into(), value);
            }
            Place::Relation(name, kind) => {
                relationships.insert(
                    name.into(),
                    relation(kind, value.as_str().unwrap_or_default()),
                );
            }
            Place::Query(name) => query.push((
                name.to_owned(),
                value.as_str().unwrap_or_default().to_owned(),
            )),
        }
    }
    let segment = |key: &str| -> Result<String> { resource_segment(id(args, key)?) };
    Ok(match tool.op {
        Op::Get(path, fixed) | Op::List(path, fixed, _) => {
            query.extend(fixed.iter().map(|(k, v)| (k.to_string(), v.to_string())));
            let target = format!("{}{}{}", path.0, segment(path.1)?, path.3);
            if let Op::List(..) = tool.op {
                return list(args, target, query);
            }
            Request {
                method: "GET",
                path: target,
                query,
                body: None,
            }
        }
        Op::Create(resource) => {
            let mut data = json!({"type":resource,"attributes":attributes});
            data["relationships"] = Value::Object(relationships);
            Request {
                method: "POST",
                path: versioned(resource),
                query,
                body: Some(json!({"data":data})),
            }
        }
        Op::Update(resource, key) => {
            ensure!(
                !attributes.is_empty(),
                "provide at least one field to change"
            );
            Request {
                method: "PATCH",
                path: format!("{}/{}", versioned(resource), segment(key)?),
                query,
                body: Some(
                    json!({"data":{"type":resource,"id":id(args,key)?,"attributes":attributes}}),
                ),
            }
        }
        Op::Delete(resource, key) => Request {
            method: "DELETE",
            path: format!("{}/{}", versioned(resource), segment(key)?),
            query,
            body: None,
        },
    })
}
fn list(args: &Value, path: String, mut query: Vec<(String, String)>) -> Result<Request> {
    if let Some(cursor) = args.get("cursor") {
        ensure!(
            args.as_object().is_some_and(|o| o.len() == 2),
            "cursor already carries the filters and limit; pass only the parent ID with it"
        );
        let cursor = cursor.as_str().context("cursor must be a string")?;
        same_endpoint(cursor, &path)?;
        return Ok(Request {
            method: "GET",
            path: cursor.into(),
            query: Vec::new(),
            body: None,
        });
    }
    if let Some(ids) = args.get("territory_ids") {
        let ids = ids
            .as_array()
            .filter(|a| !a.is_empty())
            .context("territory_ids must be a nonempty array")?;
        let ids = ids
            .iter()
            .map(|v| territory(&json!({ "territory_ids": v }), "territory_ids").map(str::to_owned))
            .collect::<Result<Vec<_>>>()?;
        query.push(("filter[territory]".into(), ids.join(",")));
    }
    let limit = match args.get("limit") {
        None => 50,
        Some(v) => v
            .as_u64()
            .filter(|n| (1..=200).contains(n))
            .context("limit must be an integer from 1 to 200")?,
    };
    query.push(("limit".into(), limit.to_string()));
    Ok(Request {
        method: "GET",
        path,
        query,
        body: None,
    })
}
/// A pagination URL may only continue the endpoint it came from. The client
/// separately checks that its origin is Apple's API.
pub fn same_endpoint(cursor: &str, path: &str) -> Result<()> {
    let url = url::Url::parse(cursor).map_err(|_| anyhow!("invalid pagination cursor"))?;
    ensure!(
        url.path() == path,
        "pagination cursor belongs to a different endpoint"
    );
    Ok(())
}
/// True when Apple definitely refused the request, so nothing changed.
pub fn rejected(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<ApiError>()
        .is_some_and(|e| e.status < 500)
}
/// Sends one request. Writes are never retried; an ambiguous failure says so.
pub async fn execute(client: &ApiClient, request: Request) -> Result<Value> {
    let write = request.method != "GET";
    let result = client
        .request(request.method, &request.path, request.query, request.body)
        .await;
    match result {
        Err(e) if write && !rejected(&e) => {
            Err(e.context("outcome uncertain: the change may have been applied; read the current state before retrying"))
        }
        other => other,
    }
}
/// Follows `links.next` for `path`, returning (data, included) of every page.
pub async fn read_all(
    client: &ApiClient,
    path: &str,
    query: Vec<(String, String)>,
) -> Result<(Vec<Value>, Vec<Value>)> {
    let (mut data, mut included) = (Vec::new(), Vec::new());
    let mut page = client.request("GET", path, query, None).await?;
    for _ in 0..20 {
        for (key, out) in [("data", &mut data), ("included", &mut included)] {
            if let Some(items) = page[key].as_array_mut() {
                out.append(items);
            }
        }
        let Some(next) = page["links"]["next"].as_str().map(str::to_owned) else {
            return Ok((data, included));
        };
        same_endpoint(&next, path)?;
        page = client.request("GET", &next, Vec::new(), None).await?;
    }
    bail!("App Store Connect returned too many pages; request fewer territories")
}
