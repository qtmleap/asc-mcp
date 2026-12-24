//! `check_reviewer_api_drift`: GET-only shape check of the undocumented routes this server
//! already uses. Results name routes, field paths and fixed codes; they never contain
//! response text, identifiers, file names or signed URLs.
use super::{Reviewer, status};
use anyhow::Result;
use chrono::DateTime;
use reqwest::Method;
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};

const MAX_ISSUES: usize = 20;
const MAX_SUBMISSIONS: usize = 5;
const INCLUDE: &str = "fromActor,rejections,resolutionCenterMessageAttachments";
const DRAFT: &str = "GET /iris/v1/resolutionCenterThreads/{id}/resolutionCenterDraftMessage";
const MESSAGES: &str = "GET /iris/v1/resolutionCenterThreads/{id}/resolutionCenterMessages";
const THREADS: &str = "GET /iris/v1/resolutionCenterThreads";
const SUBMISSIONS: &str = "GET /iris/v1/apps/{id}/reviewSubmissions";
const VERSIONS: &str = "GET /iris/v1/apps/{id}/appStoreVersions";
const WRITES: [&str; 3] = [
    "POST /iris/v1/resolutionCenterDraftMessages",
    "POST /iris/v1/resolutionCenterMessages",
    "App Privacy write routes",
];

type Issues = BTreeSet<String>;
type Check = fn(&Value, &mut Issues);

/// An unknown enum value is useful and safe to show only when it looks like one.
fn constant(value: &str) -> &str {
    let plain = !value.is_empty()
        && value.len() <= 48
        && value.bytes().all(|b| b.is_ascii_uppercase() || b == b'_');
    if plain { value } else { "unprintable" }
}
fn need(ok: bool, path: &str, issues: &mut Issues) {
    if !ok {
        issues.insert(format!("missing_or_invalid: {path}"));
    }
}
fn date(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|d| DateTime::parse_from_rfc3339(d).is_ok())
}
fn strings(resource: &Value, paths: &[&str], issues: &mut Issues) {
    for path in paths {
        need(status::text(resource, path).is_string(), path, issues);
    }
}
fn each(body: &Value, issues: &mut Issues, check: impl Fn(&Value, &mut Issues)) {
    for resource in body["data"].as_array().into_iter().flatten() {
        strings(resource, &["/id"], issues);
        check(resource, issues);
    }
}

fn session(body: &Value, issues: &mut Issues) {
    need(
        body.pointer("/provider/providerId")
            .is_some_and(Value::is_i64),
        "/provider/providerId",
        issues,
    );
    strings(body, &["/user/emailAddress"], issues);
}
fn apps(body: &Value, issues: &mut Issues) {
    each(body, issues, |r, i| {
        strings(r, &["/attributes/name", "/attributes/bundleId"], i)
    });
}
fn versions(body: &Value, issues: &mut Issues) {
    each(body, issues, |r, i| {
        strings(r, &["/attributes/platform", "/attributes/versionString"], i);
        need(
            date(status::text(r, "/attributes/createdDate")),
            "/attributes/createdDate",
            i,
        );
        let state = r
            .pointer("/attributes/appVersionState")
            .filter(|s| !s.is_null())
            .unwrap_or_else(|| status::text(r, "/attributes/appStoreState"));
        match state.as_str() {
            Some("REJECTED" | "METADATA_REJECTED") => {}
            Some(s) if status::known_non_rejected_state(s) => {}
            Some(s) => {
                i.insert(format!("unrecognized_version_state: {}", constant(s)));
            }
            None => need(false, "/attributes/appVersionState", i),
        }
    });
}
fn submissions(body: &Value, issues: &mut Issues) {
    each(body, issues, |r, i| {
        strings(r, &["/attributes/platform", "/attributes/state"], i);
        let submitted = status::text(r, "/attributes/submittedDate");
        need(
            submitted.is_null() || date(submitted),
            "/attributes/submittedDate",
            i,
        );
        // Null is legitimate: not every submission contains an app version.
        need(
            r.pointer("/relationships/appStoreVersionForReview")
                .is_some(),
            "/relationships/appStoreVersionForReview",
            i,
        );
    });
}
fn threads(body: &Value, issues: &mut Issues) {
    each(body, issues, |r, i| {
        strings(r, &["/attributes/state"], i);
        need(
            status::text(r, "/attributes/canDeveloperAddNote").is_boolean(),
            "/attributes/canDeveloperAddNote",
            i,
        );
    });
}
fn messages(body: &Value, issues: &mut Issues) {
    each(body, issues, |r, i| {
        need(
            date(status::text(r, "/attributes/createdDate")),
            "/attributes/createdDate",
            i,
        );
        strings(r, &["/attributes/messageBody"], i);
        let actor = r
            .pointer("/relationships/fromActor/data")
            .and_then(|a| status::find_included(body, a));
        match actor.and_then(|a| a["attributes"]["actorType"].as_str()) {
            Some("APPLE" | "DEVELOPER" | "USER" | "API_KEY" | "XCODE_CLOUD") => {}
            Some(kind) => {
                i.insert(format!("unrecognized_actor_type: {}", constant(kind)));
            }
            None => need(false, "included actors /attributes/actorType", i),
        }
        let linked = |name: &str| {
            r.pointer(&format!("/relationships/{name}/data"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|x| status::find_included(body, x).map_or(&Value::Null, |x| &x["attributes"]))
                .collect::<Vec<_>>()
        };
        for rejection in linked("rejections") {
            let valid = rejection["reasons"].as_array().is_some_and(|reasons| {
                reasons.iter().all(|reason| {
                    ["reasonCode", "reasonDescription", "reasonSection"]
                        .iter()
                        .all(|key| reason[*key].is_string())
                })
            });
            need(valid, "included rejections /attributes/reasons", i);
        }
        for file in linked("resolutionCenterMessageAttachments") {
            need(
                file["fileName"].is_string(),
                "included attachments /attributes/fileName",
                i,
            );
            need(
                file["fileSize"].is_u64(),
                "included attachments /attributes/fileSize",
                i,
            );
            need(
                file["downloadUrl"].is_string(),
                "included attachments /attributes/downloadUrl",
                i,
            );
        }
    });
}

struct Probe {
    routes: Vec<Value>,
    auth_failed: bool,
}
impl Probe {
    fn push(&mut self, route: &str, status: &str, issues: Issues) {
        let total = issues.len();
        let issues: Vec<_> = issues.into_iter().take(MAX_ISSUES).collect();
        self.routes
            .push(json!({"route":route,"status":status,"issues":issues,"issue_count":total}));
    }
    fn skip(&mut self, routes: &[&str], why: &str) {
        for route in routes {
            self.push(route, "not_exercised", Issues::from([why.to_owned()]));
        }
    }
}

/// A failed read is drift only when the route itself changed, not when access failed.
fn failure(error: &str, route: &str) -> (&'static str, String) {
    let code = error.split(':').next().unwrap_or_default();
    if let Some(http) = error.strip_prefix("reviewer_api_unavailable: HTTP ") {
        // Apple may also answer 404 when a thread simply has no draft.
        let changed = matches!(http, "400" | "405" | "410") || (http == "404" && route != DRAFT);
        let status = if changed {
            "drift"
        } else if http == "404" {
            "inconclusive"
        } else {
            "unavailable"
        };
        return (status, format!("http_{http}"));
    }
    let changed = matches!(
        code,
        "reviewer_response_invalid" | "reviewer_unexpected_redirect"
    );
    (
        if changed { "drift" } else { "unavailable" },
        code.to_owned(),
    )
}

impl Reviewer {
    /// One GET, no pagination. Returns the body only when it can drive the next probe.
    async fn probe(
        &self,
        out: &mut Probe,
        route: &str,
        path: &str,
        query: &[(&str, &str)],
        check: Check,
    ) -> Result<Option<Value>> {
        let request = self.request(Method::GET, self.url(path, query)?, None, None);
        let body = match self.within(Duration::from_secs(20), request).await {
            Ok((body, _)) => body,
            Err(e) => {
                out.auth_failed |= status::authentication_error(&e);
                let (status, issue) = failure(&e.to_string(), route);
                out.push(route, status, Issues::from([issue]));
                return Ok(None);
            }
        };
        let mut issues = Issues::new();
        let list = !matches!(route, DRAFT) && !path.starts_with("/olympus/");
        if list && !body["data"].is_array() {
            need(false, "/data", &mut issues);
        }
        check(&body, &mut issues);
        let status = if !issues.is_empty() {
            "drift"
        } else if list && body["data"].as_array().is_some_and(Vec::is_empty) {
            "empty"
        } else {
            "ok"
        };
        out.push(route, status, issues);
        Ok(Some(body))
    }

    pub(super) async fn api_drift(&self, app: &str) -> Result<Value> {
        let mut out = Probe {
            routes: Vec::new(),
            auth_failed: false,
        };
        self.within(self.limits.batch, self.run_probes(app, &mut out))
            .await?;
        let has = |names: &[&str]| {
            out.routes
                .iter()
                .any(|r| names.iter().any(|n| r["status"] == *n))
        };
        let status = if out.auth_failed {
            "authentication_required"
        } else if has(&["drift"]) {
            "drift_detected"
        } else if has(&["unavailable", "inconclusive", "not_exercised", "empty"]) {
            "incomplete"
        } else {
            "no_drift_detected"
        };
        Ok(
            json!({"status":status,"app_id":if app.is_empty() {Value::Null} else {json!(app)},"routes":out.routes,
            "not_checked_write_routes":WRITES,
            "notes":["Only the first page of one app and one thread is sampled; no_drift_detected is not a guarantee.",
                "Write routes are never exercised. A definite check would change data."]}),
        )
    }

    async fn run_probes(&self, app: &str, out: &mut Probe) -> Result<()> {
        let limit = [("limit", "200")];
        self.probe(
            out,
            "GET /olympus/v1/session",
            "/olympus/v1/session",
            &[],
            session,
        )
        .await?;
        let thread_routes = [THREADS, MESSAGES, DRAFT];
        if out.auth_failed {
            out.skip(
                &["GET /iris/v1/apps", VERSIONS, SUBMISSIONS],
                "authentication_required",
            );
            out.skip(&thread_routes, "authentication_required");
            return Ok(());
        }
        self.probe(out, "GET /iris/v1/apps", "/iris/v1/apps", &limit, apps)
            .await?;
        if app.is_empty() {
            out.skip(&[VERSIONS, SUBMISSIONS], "app_id_required");
            out.skip(&thread_routes, "app_id_required");
            return Ok(());
        }
        let path = format!("/iris/v1/apps/{app}/appStoreVersions");
        self.probe(out, VERSIONS, &path, &limit, versions).await?;
        let path = format!("/iris/v1/apps/{app}/reviewSubmissions");
        let query = [limit[0], ("include", "appStoreVersionForReview")];
        let found = self
            .probe(out, SUBMISSIONS, &path, &query, submissions)
            .await?;
        // Unresolved submissions are the most likely to have a conversation.
        let mut candidates: Vec<(bool, String)> = found
            .iter()
            .flat_map(|b| b["data"].as_array().into_iter().flatten())
            .filter_map(|s| {
                let id = s["id"].as_str().filter(|id| super::identifier(id))?;
                let settled = status::text(s, "/attributes/state") != "UNRESOLVED_ISSUES";
                Some((settled, id.to_owned()))
            })
            .collect();
        candidates.sort_by_key(|(settled, _)| *settled);
        let mut thread = None;
        for (_, sid) in candidates.iter().take(MAX_SUBMISSIONS) {
            let query = [("filter[reviewSubmission]", sid.as_str()), limit[0]];
            let body = self
                .probe(
                    out,
                    THREADS,
                    "/iris/v1/resolutionCenterThreads",
                    &query,
                    threads,
                )
                .await?;
            thread = body.as_ref().and_then(|b| {
                b["data"][0]["id"]
                    .as_str()
                    .filter(|id| super::identifier(id))
                    .map(str::to_owned)
            });
            // Keep one row for this route: the last, unless an earlier one is needed.
            if body.is_none() || thread.is_some() || out.routes.last().unwrap()["status"] == "drift"
            {
                break;
            }
            out.routes.pop();
        }
        let Some(tid) = thread else {
            if out.routes.last().is_some_and(|r| r["route"] != THREADS) {
                out.skip(&[THREADS], "no_conversation_found");
            }
            out.skip(&[MESSAGES, DRAFT], "no_conversation_found");
            return Ok(());
        };
        let base = format!("/iris/v1/resolutionCenterThreads/{tid}");
        let query = [("include", INCLUDE), limit[0]];
        let path = format!("{base}/resolutionCenterMessages");
        self.probe(out, MESSAGES, &path, &query, messages).await?;
        let query = [
            ("include", "resolutionCenterMessageAttachments,fromActor"),
            ("limit[resolutionCenterMessageAttachments]", "1000"),
        ];
        let path = format!("{base}/resolutionCenterDraftMessage");
        self.probe(out, DRAFT, &path, &query, |body, issues| {
            let data = body.get("data");
            need(
                data.is_some_and(|d| d.is_null() || d.is_object()),
                "/data",
                issues,
            );
        })
        .await?;
        Ok(())
    }
}
