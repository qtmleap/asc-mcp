//! Apply a stored plan. All planned locales are compared with the store first
//! and any difference stops the whole plan. Each update is compared once more
//! right before its single write. Apple offers no conditional write, so a
//! change made between that read and the write cannot be detected.
use super::engine::{Op, descriptor, refused};
use super::fields::Group;
use super::remote::{self, Localization, Localizations};
use super::schema::object;
use super::store::{self, Step};
use crate::{api_error::ApiError, api_tools::resource_segment, client::ApiClient};
use anyhow::{Context, Result, anyhow};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    future::Future,
    time::Duration,
};
use tokio::time::{Instant, timeout};

pub const NAME: &str = "apply_metadata_plan";
/// The server ends a tool call after 180 seconds and would lose the per-locale
/// report, so no write starts late enough to pass that.
const START_LIMIT: Duration = Duration::from_secs(95);
const READ_LIMIT: Duration = Duration::from_secs(15);
const WRITE_LIMIT: Duration = Duration::from_secs(45);

pub fn tool() -> Value {
    let input = object(
        json!({"plan_id":{"type":"string","minLength":64,"maxLength":64,"description":"plan_id from plan_metadata_update. Single use, valid for 15 minutes"}}),
        &["plan_id"],
    );
    let mut tool = descriptor(
        NAME,
        "Write a plan from plan_metadata_update. Nothing is written if any planned text changed in App Store Connect since the plan. Writes are sent once and never retried; the result has one entry per locale, so read status even when the call succeeds. Plan again to continue after a partial result.",
        input,
        Op::Update,
    );
    tool["annotations"]["idempotentHint"] = json!(false);
    tool
}

async fn limited<T>(limit: Duration, work: impl Future<Output = Result<T>>) -> Result<T> {
    timeout(limit, work)
        .await
        .unwrap_or_else(|_| Err(anyhow!("App Store Connect did not answer in time")))
}
fn error_json(error: &anyhow::Error) -> Value {
    error
        .downcast_ref::<ApiError>()
        .map_or_else(|| json!({"message":error.to_string()}), ApiError::to_json)
}
/// Planned fields whose current text is no longer the planned old text.
fn conflicts(step: &Step, current: Option<&Localization>) -> Vec<Value> {
    if step.localization_id.as_deref() != current.map(|item| item.id.as_str()) {
        let reason = match (&step.localization_id, current) {
            (None, _) => "locale was created since the plan",
            (_, None) => "locale was deleted since the plan",
            _ => "locale was recreated since the plan",
        };
        return vec![json!({"reason":reason})];
    }
    step.changes
        .iter()
        .filter_map(|change| {
            let now = current.and_then(|item| item.text(change.field.arg));
            (now != change.old.as_deref())
                .then(|| json!({"field":change.field.arg,"planned_old":change.old,"current":now}))
        })
        .collect()
}
fn body(step: &Step) -> Value {
    let mut attributes = Map::new();
    for change in &step.changes {
        attributes.insert(change.field.apple.into(), json!(change.new));
    }
    let mut data = json!({"type":step.group.kind()});
    if let Some(id) = &step.localization_id {
        data["id"] = json!(id);
    } else {
        attributes.insert("locale".into(), json!(step.locale));
        let parent = json!({"type":step.group.parent(),"id":step.parent_id});
        data["relationships"] = json!({step.group.parent_relation():{"data":parent}});
    }
    data["attributes"] = attributes.into();
    json!({"data":data})
}
/// Planned fields that do not hold the new text.
fn differing(step: &Step, texts: &remote::Texts) -> Vec<&'static str> {
    step.changes
        .iter()
        .filter(|change| texts.get(change.field.arg).cloned().flatten() != change.new)
        .map(|change| change.field.arg)
        .collect()
}
/// Reads one locale after a write, by ID when it is known.
async fn reread(client: &ApiClient, step: &Step, id: Option<&str>) -> Result<Option<Localization>> {
    limited(READ_LIMIT, async {
        match id {
            Some(id) => remote::localization(client, step.group, id).await,
            None => remote::localizations(client, step.group, &step.parent_id)
                .await
                .map(|mut all| all.remove(&step.locale)),
        }
    })
    .await
}
/// What the store shows after a write whose outcome is unknown.
async fn observe(client: &ApiClient, step: &Step) -> &'static str {
    match reread(client, step, step.localization_id.as_deref()).await {
        Err(_) => "unreadable",
        Ok(Some(item)) if differing(step, &item.texts).is_empty() => "new_text_present",
        Ok(None) if step.localization_id.is_none() => "not_created",
        Ok(current) if conflicts(step, current.as_ref()).is_empty() => "old_text_present",
        Ok(_) => "other_text_present",
    }
}

struct Outcome {
    status: &'static str,
    detail: Value,
    /// Every further write would fail the same way.
    stop: bool,
}
impl Outcome {
    fn new(status: &'static str, detail: Value) -> Self {
        Self {
            status,
            detail,
            stop: false,
        }
    }
}
/// Only text that Apple returns unchanged, in its answer or in one re-read,
/// counts as applied.
async fn verify(client: &ApiClient, step: &Step, data: &Value) -> Outcome {
    let id = data["id"].as_str().or(step.localization_id.as_deref());
    let mut detail = json!({"localization_id":id});
    let answered = differing(step, &remote::texts(step.group, &data["attributes"]));
    if answered.is_empty() {
        return Outcome::new("applied", detail);
    }
    let stored = match reread(client, step, id).await {
        Ok(stored) => stored,
        Err(error) => {
            detail["unverified_fields"] = json!(answered);
            detail["error"] = error_json(&error);
            return Outcome::new("unverified", detail);
        }
    };
    let Some(stored) = stored else {
        detail["unverified_fields"] = json!(answered);
        detail["reason"] =
            json!("Apple accepted the write, but the locale was not found afterwards");
        return Outcome::new("unverified", detail);
    };
    let remaining = differing(step, &stored.texts);
    if remaining.is_empty() {
        return Outcome::new("applied", detail);
    }
    let mismatches: Vec<_> = step
        .changes
        .iter()
        .filter(|change| remaining.contains(&change.field.arg))
        .map(|change| {
            json!({
                "field":change.field.arg,
                "requested":change.new,
                "stored":stored.text(change.field.arg)
            })
        })
        .collect();
    detail["mismatches"] = json!(mismatches);
    Outcome::new("mismatch", detail)
}
async fn write(client: &ApiClient, step: &Step) -> Outcome {
    let kind = step.group.kind();
    let (method, path) = match &step.localization_id {
        None => ("POST", format!("/v1/{kind}")),
        Some(id) => {
            let read = limited(READ_LIMIT, remote::localization(client, step.group, id)).await;
            match read {
                Err(error) => {
                    let detail = json!({"reason":"could not re-read the text, so nothing was sent","error":error_json(&error)});
                    return Outcome::new("not_attempted", detail);
                }
                Ok(current) => {
                    let found = conflicts(step, current.as_ref());
                    if !found.is_empty() {
                        return Outcome::new("stale", json!({"conflicts":found}));
                    }
                }
            }
            match resource_segment(id) {
                Ok(id) => ("PATCH", format!("/v1/{kind}/{id}")),
                Err(_) => {
                    return Outcome::new(
                        "not_attempted",
                        json!({"reason":"invalid localization ID"}),
                    );
                }
            }
        }
    };
    let sent = client.request(method, &path, Vec::new(), Some(body(step)));
    match limited(WRITE_LIMIT, sent).await {
        Ok(value) => verify(client, step, &value["data"]).await,
        Err(error) if refused(&error) => Outcome {
            stop: error
                .downcast_ref::<ApiError>()
                .is_some_and(|api| matches!(api.status, 401 | 403 | 429)),
            ..Outcome::new("failed", json!({"error":error_json(&error)}))
        },
        Err(error) => {
            let seen = observe(client, step).await;
            let detail = json!({"error":error_json(&error),"observed":seen});
            Outcome::new("outcome_unknown", detail)
        }
    }
}
fn entry(step: &Step, status: &str, detail: Value) -> Value {
    let names: Vec<_> = step.changes.iter().map(|change| change.field.arg).collect();
    let mut value = json!({
        "target":step.group.name(),
        "locale":step.locale,
        "action":if step.localization_id.is_some() {"update"} else {"create"},
        "status":status,
        "fields":names
    });
    if let (Some(value), Value::Object(detail)) = (value.as_object_mut(), detail) {
        value.extend(detail);
    }
    value
}

pub async fn call(client: &ApiClient, args: &Value) -> Result<Value> {
    let started = Instant::now();
    let steps = store::take(args["plan_id"].as_str().unwrap_or_default())
        .context("unknown, used or expired plan_id; call plan_metadata_update again")?;
    let mut current: BTreeMap<Group, Localizations> = BTreeMap::new();
    for step in &steps {
        if let Entry::Vacant(slot) = current.entry(step.group) {
            let read = remote::localizations(client, step.group, &step.parent_id);
            let all = limited(READ_LIMIT * 2, read)
                .await
                .context("could not re-read the current text; nothing was written")?;
            slot.insert(all);
        }
    }
    let stale: Vec<_> = steps
        .iter()
        .filter_map(|step| {
            let now = current
                .get(&step.group)
                .and_then(|all| all.get(&step.locale));
            let found = conflicts(step, now);
            (!found.is_empty()).then(|| entry(step, "stale", json!({"conflicts":found})))
        })
        .collect();
    if !stale.is_empty() {
        return Ok(json!({
            "status":"stale",
            "written":0,
            "results":stale,
            "note":"The text in App Store Connect changed after the plan. Nothing was written; plan again."
        }));
    }

    let mut results = Vec::new();
    let mut counts = BTreeMap::new();
    let mut stopped = None;
    for step in &steps {
        if stopped.is_none() && started.elapsed() > START_LIMIT {
            stopped = Some("time limit for one call reached");
        }
        let outcome = match stopped {
            Some(reason) => Outcome::new("not_attempted", json!({"reason":reason})),
            None => write(client, step).await,
        };
        if outcome.stop {
            stopped = Some("stopped after Apple refused access or rate-limited the request");
        }
        *counts.entry(outcome.status).or_insert(0usize) += 1;
        results.push(entry(step, outcome.status, outcome.detail));
    }
    let count = |status| counts.get(status).copied().unwrap_or(0);
    let applied = count("applied");
    let (mismatched, unverified) = (count("mismatch"), count("unverified"));
    // Apple accepted, or may have accepted, something besides `applied`.
    let changed = mismatched + unverified + count("outcome_unknown") > 0;
    let status = if applied == steps.len() {
        "applied"
    } else if applied > 0 || changed {
        "partial"
    } else {
        "failed"
    };
    let mut value = json!({
        "status":status,
        "written":applied,
        "mismatched":mismatched,
        "unverified":unverified,
        "counts":counts,
        "results":results
    });
    if status != "applied" {
        value["note"] = json!(
            "No write was retried. Call plan_metadata_update again; it lists only what still differs. For mismatch, Apple accepted the write but stores other text, so compare requested and stored before sending the same text again."
        );
    }
    Ok(value)
}
