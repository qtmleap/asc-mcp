//! Writes with a preview step or a per-item report. Each schema covers every
//! outcome of the tool: preview, result and Apple error. A result that carries
//! a token or plan ID is never trimmed by the output layer.
use super::shapes::*;
use crate::{expansion, release, safety};
use serde_json::{Value, json};

pub fn schema(name: &str, tool: &Value) -> Option<Value> {
    if safety::GUARDED.contains(&name) {
        return Some(guarded(name));
    }
    let has_token = tool["inputSchema"]["properties"]["confirmation_token"].is_object();
    if has_token && expansion::domain_of(name) == Some("signing") {
        return Some(signing());
    }
    Some(match name {
        release::NAME => release_version(),
        release::cancel::NAME => cancel_release(),
        "set_subscription_prices" => subscription_prices(),
        "apply_metadata_plan" => applied_plan(),
        "start_ci_build_run" => started_build(),
        _ => return None,
    })
}

/// `safety::plan::Plan::preview`, or what the write itself returns.
fn guarded(name: &str) -> Value {
    let mut properties = json!({
        "status":status(),
        "write_performed":boolean(),
        "requests":array_of(record(json!({"method":string(),"path":string()}))),
        "warnings":array_of(string()),
        "confirmation_token":string(),
        "expires_at":integer(),
        "human_approval_attested":boolean(),
        "data":object()
    });
    let mut shapes = vec![
        when(&["preview"], &["confirmation_token", "requests"]),
        has(&["data"]),
        when(&["success"], &[]),
    ];
    // The only tool that reports a partly finished chain of writes.
    if name == "submit_app_for_review" {
        properties["failed_step"] = string();
        properties["completed_steps"] = array_of(string());
        properties["submission_id"] = nullable("string");
        properties["outcome_unknown"] = boolean();
        shapes.push(has(&["failed_step", "completed_steps", "outcome_unknown"]));
    }
    root(properties, shapes)
}

/// `signing::confirm::run`.
fn signing() -> Value {
    root(
        json!({
            "status":status(),
            "tool":string(),
            "request":record(json!({"method":string(),"path":string()})),
            "confirmation_token":string(),
            "expires_at":integer(),
            "human_approval_attested":boolean(),
            "response":object()
        }),
        vec![
            when(&["preview"], &["tool", "request", "confirmation_token"]),
            when(&["success"], &["tool", "target"]),
        ],
    )
}

fn release_version() -> Value {
    root(
        json!({
            "status":status(),
            "target":record(json!({"app_id":string(),"version_id":string()})),
            "observed_state":nullable("string"),
            "confirmation_token":string(),
            "expires_at":integer(),
            "request_id":string(),
            "automatic_retry":boolean(),
            "last_outcome":record(json!({"status":string()})),
            "reason":string(),
            "message":string()
        }),
        vec![
            when(&["prepared"], &["target", "confirmation_token"]),
            when(&["release_attempt_recorded"], &["target", "last_outcome"]),
            when(&["release_request_created"], &["target", "request_id"]),
            when(&["outcome_unknown"], &["reason"]),
        ],
    )
}

/// `release::cancel::call`.
fn cancel_release() -> Value {
    root(
        json!({
            "status":status(),
            "target":record(json!({"app_id":string(),"version_id":string(),
                "submission_id":string(),"platform":string()})),
            "observed_state":nullable("string"),
            "observation_error":string(),
            "proposed_change":record(json!({"from":string(),"to":string()})),
            "requests":array_of(record(json!({"method":string(),"path":string()}))),
            "write_performed":boolean(),
            "confirmation_token":string(),
            "expires_at":integer(),
            "human_approval_attested":boolean(),
            "warning":string(),
            "automatic_retry":boolean(),
            "acceptance_observed":boolean(),
            "last_outcome":record(json!({"status":string()})),
            "reason":string(),
            "message":string()
        }),
        vec![
            when(
                &["prepared"],
                &["target", "proposed_change", "confirmation_token"],
            ),
            when(
                &["release_cancel_attempt_recorded"],
                &["target", "last_outcome"],
            ),
            when(&["release_cancel_accepted"], &["target", "observed_state"]),
            when(&["outcome_unknown"], &["reason"]),
        ],
    )
}

fn subscription_prices() -> Value {
    let change = record(json!({
        "territory":string(),"currency":nullable("string"),"old_price":nullable("string"),
        "new_price":string(),"change":string()
    }));
    root(
        json!({
            "status":status(),
            "subscription":record(json!({"id":string(),"name":nullable("string"),
                "state":nullable("string")})),
            "start_date":nullable("string"),
            "plan_type":nullable("string"),
            "changes":array_of(change),
            "dry_run":boolean(),
            "requests":array_of(object()),
            "confirmation_token":string(),
            "token_expires_in_seconds":integer()
        }),
        vec![when(
            &["preview", "no_changes", "applied"],
            &["subscription", "changes", "dry_run"],
        )],
    )
}

fn applied_plan() -> Value {
    let entry = record(json!({
        "target":string(),"locale":string(),"action":string(),"status":string(),
        "fields":array_of(string())
    }));
    root(
        json!({
            "status":status(),
            "written":integer(),
            "mismatched":integer(),
            "unverified":integer(),
            "counts":object(),
            "results":array_of(entry),
            "note":string()
        }),
        vec![when(
            &["stale", "applied", "partial", "failed"],
            &["written", "results"],
        )],
    )
}

/// Apple's response plus the source that was read back.
fn started_build() -> Value {
    let resolved = record(json!({
        "status":{"type":"string","enum":["resolved","commit_pending","readback_failed"]},
        "commit_sha":nullable("string")
    }));
    root(
        json!({"data":object(),"resolved":resolved}),
        vec![has(&["resolved"])],
    )
}
