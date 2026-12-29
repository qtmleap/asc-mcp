//! The customer review history tools.
use super::shapes::*;
use serde_json::{Value, json};

pub fn schema(name: &str) -> Option<Value> {
    Some(match name {
        "sync_customer_reviews" => sync(),
        "check_all_customer_reviews" => inbox(),
        "query_customer_review_history" => history(),
        "get_customer_review_summary" => summary(),
        "acknowledge_customer_reviews" => acknowledgement(),
        _ => return None,
    })
}

/// A record with these string, integer, boolean and nullable string keys.
fn fields(strings: &[&str], integers: &[&str], booleans: &[&str], optional: &[&str]) -> Value {
    let mut properties = json!({});
    for (keys, kind) in [
        (strings, string()),
        (integers, integer()),
        (booleans, boolean()),
        (optional, nullable("string")),
    ] {
        for key in keys {
            properties[*key] = kind.clone();
        }
    }
    record(properties)
}

fn strings() -> Value {
    array_of(string())
}

/// An average or a difference of averages, `null` when there is none.
fn average() -> Value {
    json!({"anyOf":[number(), {"type":"null"}]})
}

fn sync() -> Value {
    let mut app = fields(
        &["app_id", "sync_mode"],
        &[
            "pages_fetched",
            "reviews_fetched",
            "new_reviews",
            "updated_reviews",
            "removed_reviews",
            "rating_changes",
            "total_stored",
            "unanswered_count",
            "pending_response_count",
        ],
        &[
            "history_complete",
            "hit_page_limit",
            "hit_deadline",
            "late_response_refresh_truncated",
        ],
        &["app_name", "bundle_id"],
    );
    app["properties"]["avg_rating"] = average();
    let totals = fields(
        &[],
        &[
            "apps_synced",
            "apps_failed",
            "new_reviews",
            "updated_reviews",
            "removed_reviews",
            "rating_changes",
            "unanswered_count",
        ],
        &[],
        &[],
    );
    root(
        json!({"scope":{"type":"string","enum":["single_app","requested_apps","all_apps"]},
            "synced_at":string(),"complete":boolean(),"apps":array_of(app),"totals":totals,
            "not_synced_app_ids":strings(),"notes":strings()}),
        vec![has(&["scope", "synced_at", "complete", "apps", "totals"])],
    )
}

/// One stored or compact review.
fn review() -> Value {
    fields(
        &["review_id", "app_id", "created_at"],
        &["rating"],
        &[],
        &["app_name", "title", "body", "territory", "response_state"],
    )
}

fn inbox() -> Value {
    let count = fields(
        &["app_id"],
        &["matching_count", "unacknowledged_count", "unanswered_count"],
        &[],
        &["app_name"],
    );
    let mut properties = json!({
        "synced":boolean(),"complete":boolean(),"as_of":string(),
        "output_mode":{"type":"string","enum":["full","compact"]},
        "reviews":array_of(review()),"per_app_counts":array_of(count),
        "sync_summary":nullable("object"),"sync_errors":array(),"not_synced_app_ids":strings(),
        "has_more":boolean(),"next_offset":nullable("integer"),
        "untrusted_fields":strings(),"notes":strings(),"truncation":object()
    });
    for key in ["limit", "offset", "total_matching", "returned_count"] {
        properties[key] = integer();
    }
    root(
        properties,
        vec![has(&[
            "synced",
            "complete",
            "as_of",
            "output_mode",
            "limit",
            "offset",
            "total_matching",
            "returned_count",
            "has_more",
            "reviews",
        ])],
    )
}

fn history() -> Value {
    let mut item = review();
    item["properties"]["response_body"] = nullable("string");
    item["properties"]["acknowledged_at"] = nullable("string");
    item["properties"]["revisions"] = array_of(fields(
        &["change_kind", "detected_at"],
        &["prev_rating", "new_rating"],
        &[],
        &["prev_body", "new_body"],
    ));
    let mut properties = json!({
        "as_of":string(),"reviews":array_of(item),"has_more":boolean(),
        "next_offset":nullable("integer"),"untrusted_fields":strings(),"notes":strings(),
        "truncation":object()
    });
    for key in ["total", "limit", "offset", "returned_count"] {
        properties[key] = integer();
    }
    root(
        properties,
        vec![has(&[
            "as_of",
            "total",
            "limit",
            "offset",
            "returned_count",
            "has_more",
            "reviews",
        ])],
    )
}

/// Counts shared by the overall and the per-app summary.
fn counts(mut summary: Value) -> Value {
    for key in [
        "total_reviews",
        "unanswered_count",
        "pending_response_count",
        "unacknowledged_count",
    ] {
        summary["properties"][key] = integer();
    }
    summary["properties"]["avg_rating"] = average();
    summary["properties"]["distribution"] = object();
    summary
}

fn summary() -> Value {
    let overall = counts(fields(&[], &["app_count"], &[], &[]));
    let mut app = counts(fields(
        &["app_id"],
        &[],
        &["history_complete"],
        &[
            "app_name",
            "last_synced_at",
            "last_full_sync_at",
            "last_error",
        ],
    ));
    let mut snapshot = fields(
        &["snapshot_date"],
        &["total_reviews"],
        &["history_complete"],
        &[],
    );
    snapshot["properties"]["avg_rating"] = average();
    app["properties"]["rating_delta"] = average();
    app["properties"]["snapshots"] = array_of(snapshot);
    let change = fields(
        &["review_id", "app_id", "detected_at"],
        &["prev_rating", "new_rating"],
        &[],
        &["prev_title", "new_title"],
    );
    root(
        json!({"overall":overall,"apps":array_of(app),"recent_rating_changes":array_of(change),
            "untrusted_fields":strings(),"notes":strings()}),
        vec![has(&["overall", "apps", "recent_rating_changes"])],
    )
}

fn acknowledgement() -> Value {
    root(
        json!({"acknowledged_at":string(),"app_id":nullable("string"),
            "acknowledged_count":integer(),"already_acknowledged_count":integer(),
            "not_found_review_ids":strings(),"changed_since_read":strings(),"notes":strings()}),
        vec![has(&[
            "acknowledged_at",
            "acknowledged_count",
            "already_acknowledged_count",
            "not_found_review_ids",
            "changed_since_read",
        ])],
    )
}
