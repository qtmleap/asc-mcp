//! Table-driven executor for single-request typed routes.
use super::{common, workflow_schema};
use crate::{api_tools::resource_segment, client::ApiClient};
use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value, json};

#[derive(Clone, Copy)]
pub enum Kind {
    Str,
    Int,
    Num,
    Bool,
    Strings,
    Enum(&'static [&'static str]),
    /// Nested workflow attribute, see `workflow_schema`.
    Workflow,
}

#[derive(Clone, Copy)]
pub enum Place {
    Attr,
    /// To-one relationship with the given resource type.
    Rel(&'static str),
}

#[derive(Clone, Copy)]
pub struct Field {
    pub arg: &'static str,
    pub api: &'static str,
    pub place: Place,
    pub kind: Kind,
    pub required: bool,
}

pub const fn attr(arg: &'static str, api: &'static str, kind: Kind, required: bool) -> Field {
    Field {
        arg,
        api,
        place: Place::Attr,
        kind,
        required,
    }
}
pub const fn rel(
    arg: &'static str,
    api: &'static str,
    resource: &'static str,
    required: bool,
) -> Field {
    Field {
        arg,
        api,
        place: Place::Rel(resource),
        kind: Kind::Str,
        required,
    }
}

#[derive(Clone, Copy)]
pub enum Op {
    /// Single resource.
    Get,
    /// Paginated collection with `limit` and `cursor`.
    List,
    Create(&'static str, &'static [Field]),
    Update(&'static str, &'static [Field]),
    Delete,
}

pub struct Route {
    pub name: &'static str,
    pub description: &'static str,
    /// Path with at most one `{}` for the ID argument.
    pub path: &'static str,
    pub id: Option<&'static str>,
    pub op: Op,
}

pub const fn route(
    name: &'static str,
    description: &'static str,
    path: &'static str,
    id: Option<&'static str>,
    op: Op,
) -> Route {
    Route {
        name,
        description,
        path,
        id,
        op,
    }
}

fn fields(op: Op) -> &'static [Field] {
    match op {
        Op::Create(_, f) | Op::Update(_, f) => f,
        _ => &[],
    }
}

fn schema(field: &Field, update: bool) -> Value {
    match field.kind {
        Kind::Str => json!({"type":"string"}),
        Kind::Int => json!({"type":"integer"}),
        Kind::Num => json!({"type":"number"}),
        Kind::Bool => json!({"type":"boolean"}),
        Kind::Strings => json!({"type":"array","items":{"type":"string"}}),
        Kind::Enum(values) => json!({"type":"string","enum":values}),
        Kind::Workflow => workflow_schema::schema(field.api, update),
    }
}

pub fn tool(route: &Route) -> Value {
    let update = matches!(route.op, Op::Update(..));
    let mut properties = Map::new();
    let mut required = Vec::new();
    if let Some(id) = route.id {
        properties.insert(id.into(), json!({"type":"string"}));
        required.push(id);
    }
    for field in fields(route.op) {
        properties.insert(field.arg.into(), schema(field, update));
        if field.required && !update {
            required.push(field.arg);
        }
    }
    if matches!(route.op, Op::List) {
        properties.insert(
            "limit".into(),
            json!({"type":"integer","minimum":1,"maximum":200,"description":"Page size (default 50)."}),
        );
        properties.insert(
            "cursor".into(),
            json!({"type":"string","description":"links.next URL from the previous page. It carries the page size, so omit limit."}),
        );
    }
    let read_only = matches!(route.op, Op::Get | Op::List);
    common::descriptor(
        route.name,
        route.description,
        properties,
        &required,
        read_only,
        matches!(route.op, Op::Delete),
    )
}

fn path(route: &Route, args: &Value) -> Result<(String, Option<String>)> {
    Ok(match route.id {
        Some(key) => {
            let id = common::id(args, key)?;
            (
                route.path.replace("{}", &resource_segment(id)?),
                Some(id.to_owned()),
            )
        }
        None => (route.path.to_owned(), None),
    })
}

/// Build the JSON:API body after validating every supplied field.
fn body(route: &Route, args: &Value, id: Option<&str>) -> Result<Value> {
    let (resource, fields, update) = match route.op {
        Op::Create(resource, fields) => (resource, fields, false),
        Op::Update(resource, fields) => (resource, fields, true),
        _ => unreachable!("only writes have bodies"),
    };
    let mut attributes = Map::new();
    let mut relationships = Map::new();
    for field in fields {
        let Some(value) = args.get(field.arg) else {
            ensure!(update || !field.required, "{} is required", field.arg);
            continue;
        };
        let schema = schema(field, update);
        // A null clears a nullable workflow attribute; elsewhere it means absent.
        if value.is_null() && !(update && matches!(field.kind, Kind::Workflow)) {
            ensure!(update || !field.required, "{} is required", field.arg);
            continue;
        }
        common::check(&schema, value, field.arg)?;
        match field.place {
            Place::Attr => {
                attributes.insert(field.api.into(), value.clone());
            }
            Place::Rel(target) => {
                let target_id = common::id(args, field.arg)?;
                relationships.insert(
                    field.api.into(),
                    json!({"data":{"type":target,"id":target_id}}),
                );
            }
        }
    }
    let mut data = json!({"type":resource});
    if update {
        data["id"] = json!(id.context("update requires an ID")?);
        ensure!(
            !attributes.is_empty() || !relationships.is_empty(),
            "provide at least one field to update"
        );
    }
    if !attributes.is_empty() {
        data["attributes"] = Value::Object(attributes);
    }
    if !relationships.is_empty() {
        data["relationships"] = Value::Object(relationships);
    }
    Ok(json!({"data":data}))
}

pub async fn run(client: &ApiClient, route: &Route, args: &Value) -> Result<Value> {
    let mut allowed: Vec<&str> = fields(route.op).iter().map(|f| f.arg).collect();
    allowed.extend(route.id);
    if matches!(route.op, Op::List) {
        allowed.extend(["limit", "cursor"]);
    }
    common::object(args, &allowed)?;
    let (path, id) = path(route, args)?;
    let mut response = match route.op {
        Op::Get => common::get(client, &path, &[]).await?,
        Op::List => match common::optional_str(args, "cursor")? {
            Some(cursor) => {
                common::no_limit_with_cursor(args)?;
                let cursor = common::cursor_for(cursor, &path)?;
                client.request("GET", cursor, Vec::new(), None).await?
            }
            None => {
                let limit = common::integer(args, "limit", 50, 200)?.to_string();
                common::get(client, &path, &[("limit", &limit)]).await?
            }
        },
        Op::Create(..) => {
            let body = body(route, args, None)?;
            common::write(client, "POST", &path, Some(body)).await?
        }
        Op::Update(..) => {
            let body = body(route, args, id.as_deref())?;
            common::write(client, "PATCH", &path, Some(body)).await?
        }
        Op::Delete => {
            common::write(client, "DELETE", &path, None).await?;
            json!({"status":"success","deleted_id":id})
        }
    };
    common::redact(&mut response);
    Ok(response)
}
