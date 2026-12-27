//! Read-only and planning workflow tools with a shape of their own.
use super::shapes::*;
use serde_json::{Value, json};

pub fn schema(name: &str) -> Option<Value> {
    Some(match name {
        "get_api_connection_status" => connection(),
        "check_submission_readiness" => readiness(),
        "list_unanswered_customer_reviews" => unanswered(),
        "get_review_submission_context" => submission_context(),
        "get_metadata_snapshot" => snapshot(),
        "plan_metadata_update" => plan(),
        "diagnose_ci_build_run" => diagnosis(),
        _ => return None,
    })
}

fn connection() -> Value {
    let probe = record(json!({
        "check":string(),"endpoint":string(),"status":string(),"next_step":string()
    }));
    root(
        json!({
            "status":status(),
            "next_step":string(),
            "profile":nullable("string"),
            "key_type":nullable("string"),
            "probes":array_of(probe),
            "notes":array_of(string())
        }),
        vec![has(&["status", "next_step", "probes"])],
    )
}

fn readiness() -> Value {
    let verdicts = json!({"type":"string","enum":["pass","fail","unknown"]});
    let check = record(json!({
        "id":string(),
        "status":verdicts,
        "failures":array_of(string()),
        "unknowns":array_of(string()),
        "notes":array_of(string()),
        "fix_tools":array_of(string())
    }));
    let count = record(json!({"pass":integer(),"fail":integer(),"unknown":integer()}));
    root(
        json!({
            "status":status(),
            "app":record(json!({"id":string(),"name":nullable("string"),"bundle_id":nullable("string")})),
            "version":record(json!({"id":string(),"version_string":nullable("string"),
                "platform":nullable("string")})),
            "build":nullable("object"),
            "checks":array_of(check),
            "summary":count
        }),
        vec![when(
            &["pass", "fail", "unknown"],
            &["app", "version", "checks", "summary"],
        )],
    )
}

fn unanswered() -> Value {
    let review = record(json!({
        "review_id":string(),
        "rating":nullable("integer"),
        "title":nullable("string"),
        "body":nullable("string"),
        "response_id":string()
    }));
    root(
        json!({
            "app_id":string(),
            "unanswered":array_of(review.clone()),
            "response_not_published":array_of(review),
            "unanswered_count":integer(),
            "response_not_published_count":integer(),
            "next_cursor":nullable("string"),
            "complete":boolean(),
            "matching_total":nullable("integer"),
            "notes":array_of(string())
        }),
        vec![has(&["unanswered", "response_not_published", "complete"])],
    )
}

fn submission_context() -> Value {
    let item = record(json!({
        "id":string(),"state":nullable("string"),"target":nullable("object"),
        "version_string":nullable("string")
    }));
    let build = record(json!({
        "version_id":string(),
        "status":{"type":"string","enum":["read","no_build","unavailable"]},
        "build":nullable("object")
    }));
    root(
        json!({
            "app_id":string(),
            "review_submission_id":string(),
            "state":nullable("string"),
            "platform":nullable("string"),
            "submitted_date":nullable("string"),
            "items":array_of(item),
            "builds":array_of(build),
            "complete":boolean(),
            "incomplete_reasons":array_of(string()),
            "notes":array_of(string())
        }),
        vec![has(&[
            "review_submission_id",
            "items",
            "builds",
            "complete",
        ])],
    )
}

/// `metadata::snapshot::header` with what one tool adds to it.
fn resource(extra: Value) -> Value {
    let mut properties = json!({
        "target":string(),"id":string(),"app_id":nullable("string"),"state":nullable("string"),
        "platform":nullable("string"),"version_string":nullable("string")
    });
    if let (Some(properties), Value::Object(extra)) = (properties.as_object_mut(), extra) {
        properties.extend(extra);
    }
    record(properties)
}

fn snapshot() -> Value {
    let localization = record(json!({
        "locale":string(),"localization_id":string(),"fields":object()
    }));
    let resource = resource(json!({
        "localizations":array_of(localization),
        "missing_text":object(),
        "locales_not_found":array_of(string())
    }));
    root(
        json!({"resources":array_of(resource)}),
        vec![has(&["resources"])],
    )
}

fn plan() -> Value {
    let change = record(json!({
        "target":string(),"locale":string(),"action":{"type":"string","enum":["update","create"]},
        "localization_id":nullable("string"),"fields":array_of(object())
    }));
    root(
        json!({
            "status":status(),
            "resources":array_of(resource(json!({}))),
            "changes":array_of(change),
            "unchanged_fields":integer(),
            "skipped":array_of(object()),
            "warnings":array_of(object()),
            "violations":array_of(object()),
            "plan_id":string(),
            "expires_in_seconds":integer(),
            "note":string()
        }),
        vec![
            when(&["planned"], &["changes", "plan_id"]),
            when(&["no_changes"], &["changes"]),
            when(&["invalid"], &["violations"]),
        ],
    )
}

fn diagnosis() -> Value {
    root(
        json!({
            "timed_out":boolean(),
            "build_run":record(json!({
                "id":nullable("string"),"number":nullable("integer"),
                "progress":nullable("string"),"status":nullable("string"),
                "commit_sha":nullable("string")
            })),
            "failing_actions":array_of(object()),
            "other_actions":array_of(object()),
            "omitted_failing_actions":integer(),
            "note":string()
        }),
        vec![has(&["build_run", "failing_actions", "other_actions"])],
    )
}
