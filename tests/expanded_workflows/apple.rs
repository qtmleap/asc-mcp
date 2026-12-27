//! HTTP side of the fake: contract check, request log, generic JSON:API routes.
use crate::{
    rules, schema,
    state::{Key, State, key},
};
use axum::{
    Router,
    body::Bytes,
    http::{Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Clone, Debug)]
pub struct Entry {
    pub method: String,
    pub path: String,
    pub body: Value,
    pub status: u16,
}

pub struct Reply(pub u16, pub Value);

pub fn conflict(code: &str, detail: &str) -> Reply {
    Reply(
        409,
        json!({"errors":[{"status":"409","code":code,"title":"The request cannot be fulfilled.","detail":detail}]}),
    )
}

#[derive(Default)]
pub struct Shared {
    pub state: State,
    pub log: Vec<Entry>,
    /// Requests that Apple's published contract does not allow.
    pub violations: Vec<String>,
    pub uploads: rules::Uploads,
}

#[derive(Clone)]
pub struct Apple {
    shared: Arc<Mutex<Shared>>,
    pub origin: String,
}

impl Apple {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let apple = Self {
            shared: Arc::default(),
            origin: format!("http://{}", listener.local_addr().unwrap()),
        };
        let handler = apple.clone();
        let app = Router::new().fallback(move |method: Method, uri: Uri, body: Bytes| {
            let reply = handler.answer(&method, &uri, &body);
            async move { reply }
        });
        tokio::spawn(async move { axum::serve(listener, app).await });
        apple
    }
    pub fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn mark(&self) -> usize {
        self.lock().log.len()
    }
    pub fn since(&self, mark: usize) -> Vec<Entry> {
        self.lock().log[mark..].to_vec()
    }
    /// Accepted writes to the API itself, as `METHOD /path`; asset chunks excluded.
    pub fn writes(&self, mark: usize) -> Vec<String> {
        self.since(mark)
            .iter()
            .filter(|e| e.method != "GET" && e.path.starts_with("/v"))
            .map(|e| format!("{} {} {}", e.method, e.path, e.status))
            .collect()
    }
    pub fn assert_contract(&self) {
        let shared = self.lock();
        assert!(shared.violations.is_empty(), "{:#?}", shared.violations);
    }

    fn answer(&self, method: &Method, uri: &Uri, raw: &[u8]) -> Response {
        let query: Vec<(String, String)> =
            url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
                .into_owned()
                .collect();
        let path = uri.path().to_owned();
        let mut shared = self.lock();
        if method == Method::PUT && path.starts_with("/chunk/") {
            let status = shared.uploads.receive(&path, raw);
            shared.log.push(Entry {
                method: "PUT".into(),
                path,
                body: Value::Null,
                status,
            });
            return StatusCode::from_u16(status).unwrap().into_response();
        }
        let body = (!raw.is_empty()).then(|| serde_json::from_slice(raw).unwrap_or(Value::Null));
        let reply = match schema::check_request(method.as_str(), &path, &query, body.as_ref()) {
            Ok(()) => route(
                &mut shared,
                &self.origin,
                method.as_str(),
                &path,
                &query,
                body.as_ref().unwrap_or(&Value::Null),
            ),
            Err(reason) => {
                shared.violations.push(reason.clone());
                Reply(
                    400,
                    json!({"errors":[{"status":"400","code":"PARAMETER_ERROR.INVALID","title":"Contract violation","detail":reason}]}),
                )
            }
        };
        shared.log.push(Entry {
            method: method.to_string(),
            path,
            body: body.unwrap_or(Value::Null),
            status: reply.0,
        });
        let status = StatusCode::from_u16(reply.0).unwrap();
        if reply.0 == 204 {
            return status.into_response();
        }
        (status, axum::Json(reply.1)).into_response()
    }
}

fn not_found(path: &str) -> Reply {
    Reply(
        404,
        json!({"errors":[{"status":"404","code":"NOT_FOUND","title":"Not found","detail":path}]}),
    )
}

fn linkages(data: &Value) -> Vec<Key> {
    let one = |v: &Value| Some(key(v["type"].as_str()?, v["id"].as_str()?));
    match data {
        Value::Array(items) => items.iter().filter_map(one).collect(),
        other => one(other).into_iter().collect(),
    }
}

fn route(
    shared: &mut Shared,
    origin: &str,
    method: &str,
    path: &str,
    query: &[(String, String)],
    body: &Value,
) -> Reply {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').skip(1).collect();
    if parts.len() > 1 && !shared.state.exists(&key(parts[0], parts[1])) {
        return not_found(path);
    }
    match (method, parts.as_slice()) {
        ("GET", [kind]) => {
            let found = shared.state.all(kind);
            document(&shared.state, found, true, query)
        }
        ("GET", [kind, id]) => document(&shared.state, vec![key(kind, id)], false, query),
        ("GET", [kind, id, rel]) | ("GET", [kind, id, "relationships", rel]) => {
            let Some(many) = schema::to_many(kind, rel) else {
                return Reply(501, json!({}));
            };
            document(
                &shared.state,
                shared.state.linked(&key(kind, id), rel),
                many,
                query,
            )
        }
        ("POST", [kind]) => {
            let at = key(kind, &shared.state.next_id());
            let data = &body["data"];
            let links: Vec<(String, Key)> = data["relationships"]
                .as_object()
                .into_iter()
                .flatten()
                .flat_map(|(rel, v)| linkages(&v["data"]).into_iter().map(|k| (rel.clone(), k)))
                .collect();
            if let Some((_, missing)) = links.iter().find(|(_, k)| !shared.state.exists(k)) {
                return conflict("ENTITY_ERROR.RELATIONSHIP.INVALID", &missing.1);
            }
            let attributes = match rules::before_create(shared, origin, &at, data, &links) {
                Ok(attributes) => attributes,
                Err(reply) => return reply,
            };
            shared.state.put(&at, attributes);
            for (rel, to) in &links {
                shared.state.link(&at, rel, to);
            }
            rules::after_create(&mut shared.state, &at);
            rules::adopt_testers(&mut shared.state);
            Reply(201, json!({"data":shared.state.render(&at, &[], &[])}))
        }
        ("PATCH", [kind, id]) => {
            let at = key(kind, id);
            if body["data"]["id"] != *id {
                return conflict("ENTITY_ERROR.ID.MISMATCH", "body and path IDs differ");
            }
            if let Err(reply) = rules::update(shared, &at, &body["data"]["attributes"]) {
                return reply;
            }
            for (rel, v) in body["data"]["relationships"]
                .as_object()
                .into_iter()
                .flatten()
            {
                for to in linkages(&v["data"]) {
                    shared.state.link(&at, rel, &to);
                }
            }
            Reply(200, json!({"data":shared.state.render(&at, &[], &[])}))
        }
        ("DELETE", [kind, id]) => {
            shared.state.delete(&key(kind, id));
            Reply(204, Value::Null)
        }
        (_, [kind, id, "relationships", rel]) => {
            let at = key(kind, id);
            let targets = linkages(&body["data"]);
            if let Some(missing) = targets.iter().find(|k| !shared.state.exists(k)) {
                return not_found(&missing.1);
            }
            if let Err(reply) = rules::relate(&shared.state, method, &at, rel, &targets) {
                return reply;
            }
            if method == "PATCH" {
                for old in shared.state.linked(&at, rel) {
                    shared.state.unlink(&at, rel, &old);
                }
            }
            for to in &targets {
                match method {
                    "DELETE" => shared.state.unlink(&at, rel, to),
                    _ => shared.state.link(&at, rel, to),
                }
            }
            rules::adopt_testers(&mut shared.state);
            Reply(204, Value::Null)
        }
        _ => Reply(501, json!({})),
    }
}

fn document(state: &State, mut found: Vec<Key>, many: bool, query: &[(String, String)]) -> Reply {
    for (name, value) in query {
        if let Some(filter) = name
            .strip_prefix("filter[")
            .and_then(|n| n.strip_suffix(']'))
        {
            let allowed: Vec<&str> = value.split(',').collect();
            found.retain(|at| state.matches(at, filter, &allowed));
        }
    }
    let include: Vec<String> = query
        .iter()
        .filter(|(k, _)| k == "include")
        .flat_map(|(_, v)| v.split(',').map(str::to_owned))
        .collect();
    let mut included: Vec<Key> = Vec::new();
    for at in &found {
        for rel in &include {
            for to in state.linked(at, rel) {
                if !included.contains(&to) {
                    included.push(to);
                }
            }
        }
    }
    let data: Vec<Value> = found
        .iter()
        .map(|at| state.render(at, &include, query))
        .collect();
    let mut value = json!({"data":data,"links":{"self":"https://api.appstoreconnect.apple.com/"}});
    if many {
        value["meta"] = json!({"paging":{"total":found.len(),"limit":200}});
    } else {
        value["data"] = value["data"][0].take();
    }
    if !included.is_empty() {
        value["included"] = included
            .iter()
            .map(|at| state.render(at, &[], query))
            .collect();
    }
    Reply(200, value)
}
