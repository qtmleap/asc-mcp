//! Table-driven JSON:API operations. Each `Spec` is one fixed Apple endpoint;
//! callers choose argument values, never a method, path or resource type.
use super::{app_clip_advanced, app_clips, events, nominations, pages, schema};
use crate::{api_error::ApiError, api_tools::resource_segment, client::ApiClient};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};
use std::sync::OnceLock;

const UNCERTAIN: &str = "outcome uncertain: the write may have taken effect; read the resource back before trying again";

#[derive(Clone, Copy, PartialEq)]
pub enum Op {
    List,
    Get,
    Create,
    Update,
    Delete,
}
pub enum Place {
    /// Replaces `{}` in the path.
    Path,
    Query(&'static str),
    Attr(&'static str),
    One(&'static str, &'static str),
    Many(&'static str, &'static str),
    /// New related resources sent in `included` under local IDs.
    Inline(&'static str, &'static str),
}
pub struct Field {
    pub arg: &'static str,
    pub place: Place,
    pub schema: Value,
    pub required: bool,
}
pub fn need(arg: &'static str, place: Place, schema: Value) -> Field {
    Field {
        arg,
        place,
        schema,
        required: true,
    }
}
pub fn may(arg: &'static str, place: Place, schema: Value) -> Field {
    Field {
        required: false,
        ..need(arg, place, schema)
    }
}
pub struct Spec {
    pub name: &'static str,
    pub description: &'static str,
    pub op: Op,
    pub path: &'static str,
    /// JSON:API type of the resource that is written.
    pub kind: &'static str,
    pub query: &'static [(&'static str, &'static str)],
    pub fields: Vec<Field>,
    /// Attributes always sent, e.g. a draft marker.
    pub fixed: &'static [(&'static str, bool)],
    pub check: Option<fn(&Value) -> Result<()>>,
}
impl Spec {
    pub fn new(
        name: &'static str,
        op: Op,
        path: &'static str,
        kind: &'static str,
        description: &'static str,
        fields: Vec<Field>,
    ) -> Self {
        Self {
            name,
            description,
            op,
            path,
            kind,
            query: &[],
            fields,
            fixed: &[],
            check: None,
        }
    }
    pub fn query(mut self, query: &'static [(&'static str, &'static str)]) -> Self {
        self.query = query;
        self
    }
    pub fn tool(&self) -> Value {
        let mut properties = Map::new();
        for field in &self.fields {
            properties.insert(field.arg.into(), field.schema.clone());
        }
        if self.op == Op::List {
            properties.extend(paging());
        }
        let required: Vec<_> = self
            .fields
            .iter()
            .filter(|field| field.required)
            .map(|field| field.arg)
            .collect();
        descriptor(
            self.name,
            self.description,
            schema::object(Value::Object(properties), &required),
            self.op,
        )
    }
}

pub fn paging() -> Map<String, Value> {
    let Value::Object(map) = json!({
        "limit":{"type":"integer","minimum":1,"maximum":200,"description":"Page size (Apple maximum 200)"},
        "cursor":{"type":"string","minLength":1,"description":"links.next from the previous page of this same list"}
    }) else {
        unreachable!()
    };
    map
}
pub fn descriptor(name: &str, description: &str, input: Value, op: Op) -> Value {
    let title = name
        .split('_')
        .map(|word| word[..1].to_uppercase() + &word[1..])
        .collect::<Vec<_>>()
        .join(" ");
    let annotations = match op {
        Op::List | Op::Get => json!({"title":title,"readOnlyHint":true,"openWorldHint":true}),
        _ => json!({
            "title":title,
            "readOnlyHint":false,
            "destructiveHint":op != Op::Create,
            "idempotentHint":op != Op::Create,
            "openWorldHint":true
        }),
    };
    json!({"name":name,"title":title,"description":description,"inputSchema":input,"annotations":annotations})
}

pub fn specs() -> &'static Vec<Spec> {
    static SPECS: OnceLock<Vec<Spec>> = OnceLock::new();
    SPECS.get_or_init(|| {
        let mut specs = pages::specs();
        specs.extend(events::specs());
        specs.extend(app_clips::specs());
        specs.extend(app_clip_advanced::specs());
        specs.extend(nominations::specs());
        specs
    })
}

/// Nested argument keys are snake_case; Apple's are camelCase.
pub fn camel(value: &Value) -> Value {
    match value {
        Value::Array(items) => items.iter().map(camel).collect(),
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| {
                let mut name = String::new();
                for (index, word) in key.split('_').enumerate() {
                    if index == 0 || word.is_empty() {
                        name.push_str(word);
                    } else {
                        name.push_str(&word[..1].to_uppercase());
                        name.push_str(&word[1..]);
                    }
                }
                (name, camel(value))
            })
            .collect::<Map<_, _>>()
            .into(),
        other => other.clone(),
    }
}
pub fn reference(kind: &str, id: &Value) -> Value {
    json!({"type":kind,"id":id})
}

pub struct Request {
    pub path: String,
    pub query: Vec<(String, String)>,
    pub body: Option<Value>,
}
pub fn build(spec: &Spec, args: &Value) -> Result<Request> {
    let mut path = spec.path.to_owned();
    let mut query: Vec<(String, String)> = spec
        .query
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect();
    let (mut attributes, mut relationships, mut included) = (Map::new(), Map::new(), Vec::new());
    let mut target = None;
    for field in &spec.fields {
        let Some(value) = args.get(field.arg) else {
            continue;
        };
        match field.place {
            Place::Path => {
                let id = value.as_str().context("resource ID must be a string")?;
                path = path.replace("{}", &resource_segment(id)?);
                target = Some(value);
            }
            Place::Query(key) => {
                let text = match value {
                    Value::Array(items) => items
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(","),
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                query.push((key.into(), text));
            }
            Place::Attr(key) => {
                attributes.insert(key.into(), camel(value));
            }
            Place::One(rel, kind) => {
                relationships.insert(rel.into(), json!({"data":reference(kind, value)}));
            }
            Place::Many(rel, kind) => {
                let ids = value.as_array().context("expected an array of IDs")?;
                let data: Vec<_> = ids.iter().map(|id| reference(kind, id)).collect();
                relationships.insert(rel.into(), json!({"data":data}));
            }
            Place::Inline(rel, kind) => {
                let mut data = Vec::new();
                for (index, item) in value.as_array().into_iter().flatten().enumerate() {
                    let local = json!(format!("${{new-{rel}-{index}}}"));
                    data.push(reference(kind, &local));
                    included.push(json!({"type":kind,"id":local,"attributes":camel(item)}));
                }
                relationships.insert(rel.into(), json!({"data":data}));
            }
        }
    }
    if !matches!(spec.op, Op::Create | Op::Update) {
        return Ok(Request {
            path,
            query,
            body: None,
        });
    }
    let mut data = json!({"type":spec.kind});
    if spec.op == Op::Update {
        ensure!(
            !attributes.is_empty() || !relationships.is_empty(),
            "nothing to update; pass at least one field to change"
        );
        data["id"] = target.context("update needs a resource ID")?.clone();
    }
    for (key, value) in spec.fixed {
        attributes.insert((*key).into(), json!(value));
    }
    if !attributes.is_empty() {
        data["attributes"] = attributes.into();
    }
    if !relationships.is_empty() {
        data["relationships"] = relationships.into();
    }
    let mut body = json!({"data":data});
    if !included.is_empty() {
        body["included"] = included.into();
    }
    Ok(Request {
        path,
        query,
        body: Some(body),
    })
}

/// One page of a list. A cursor must stay on the list it came from.
pub async fn page(
    client: &ApiClient,
    path: &str,
    mut query: Vec<(String, String)>,
    args: &Value,
) -> Result<Value> {
    if let Some(cursor) = args["cursor"].as_str() {
        let parsed = url::Url::parse(cursor).context("invalid pagination cursor")?;
        ensure!(
            parsed.path() == path,
            "pagination cursor belongs to a different list"
        );
        return client
            .request("GET", cursor, Vec::new(), None)
            .await
            .map(clean);
    }
    query.push((
        "limit".into(),
        args["limit"].as_u64().unwrap_or(50).to_string(),
    ));
    client.request("GET", path, query, None).await.map(clean)
}

pub async fn run(client: &ApiClient, spec: &Spec, args: &Value) -> Result<Value> {
    if let Some(check) = spec.check {
        check(args)?;
    }
    let request = build(spec, args)?;
    match spec.op {
        Op::List => page(client, &request.path, request.query, args).await,
        Op::Get => client
            .request("GET", &request.path, request.query, None)
            .await
            .map(clean),
        Op::Create => write(client, "POST", &request.path, request.body).await,
        Op::Update => write(client, "PATCH", &request.path, request.body).await,
        Op::Delete => write(client, "DELETE", &request.path, None).await,
    }
}

/// True when Apple definitely refused the request, so nothing changed.
pub fn refused(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<ApiError>()
        .is_some_and(|api| api.status < 500)
}
/// One write, never repeated.
pub async fn write(
    client: &ApiClient,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Result<Value> {
    if method == "GET" {
        bail!("not a write");
    }
    match client.request(method, path, Vec::new(), body).await {
        Ok(value) => Ok(clean(value)),
        Err(error) if refused(&error) => Err(error),
        Err(error) => Err(error.context(UNCERTAIN)),
    }
}

/// Drops presigned upload instructions, which carry temporary credentials.
pub fn clean(mut value: Value) -> Value {
    match &mut value {
        Value::Object(map) => {
            map.remove("uploadOperations");
            for item in map.values_mut() {
                *item = clean(item.take());
            }
        }
        Value::Array(items) => {
            for item in items {
                *item = clean(item.take());
            }
        }
        _ => {}
    }
    value
}
