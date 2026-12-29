//! Offset-paged tables (`rows`, `csv_lines` or `reviews` with `offset`): cut
//! between rows and say exactly where to continue. Totals computed by the
//! handler over the whole result are left alone.
use super::shrink;
use serde_json::{Value, json};

const REVIEWS: &str = "reviews";
/// Envelope keys that warn about untrusted text. They are never cut.
const WARNINGS: [&str; 2] = ["untrusted_fields", "notes"];
/// The strings of a stored or compact review and of its revisions that may be
/// shortened.
const REVIEW_TEXT: [&str; 15] = [
    "reviewer_nickname",
    "app_name",
    "bundle_id",
    "territory",
    "response_id",
    "title",
    "body",
    "body_preview",
    "response_body",
    "prev_title",
    "new_title",
    "prev_body",
    "new_body",
    "prev_response_body",
    "new_response_body",
];
/// Successive byte limits for the text of a single oversized review.
const REVIEW_TEXT_LIMITS: [usize; 6] = [8_000, 2_000, 800, 300, 100, 20];
/// All that is left of a review that no shortening makes fit.
const REVIEW_IDENTITY: [&str; 4] = ["review_id", "app_id", "rating", "truncated"];

pub fn rows_key(data: &Value) -> Option<&'static str> {
    data["offset"].as_u64()?;
    ["rows", "csv_lines", REVIEWS]
        .into_iter()
        .find(|key| data[*key].is_array())
}

pub fn fit(mut data: Value, key: &'static str, limit: usize) -> Value {
    if shrink::size(&data) <= limit {
        return data;
    }
    let offset = data["offset"].as_u64().unwrap_or(0);
    let rows = match data[key].take() {
        Value::Array(rows) => rows,
        _ => Vec::new(),
    };
    data[key] = json!([]);
    let warnings: Vec<(&str, Value)> = WARNINGS
        .into_iter()
        .filter_map(|name| Some((name, data.as_object_mut()?.remove(name)?)))
        .collect();
    let reserved: usize = warnings
        .iter()
        .map(|(name, value)| name.len() + 4 + shrink::size(value))
        .sum();
    // Leave at least 40% of the budget for rows. The floor keeps a small limit
    // from replacing the whole envelope with a preview.
    let envelope = (limit / 5 * 3).saturating_sub(reserved).max(2_400);
    shrink::shrink(&mut data, envelope);
    for (name, value) in warnings {
        data[name] = value;
    }
    let trimmed = if key == REVIEWS { REVIEWS } else { "rows" };
    let build = |count: usize| {
        let mut out = data.clone();
        out[key] = json!(rows[..count]);
        for name in ["returned_row_count", "returned_count"] {
            if out.get(name).is_some_and(Value::is_u64) {
                out[name] = json!(count);
            }
        }
        if count < rows.len() {
            out["truncated"] = json!(true);
            out["next_offset"] = json!(offset + count as u64);
            for (name, value) in [("has_more", true), ("complete", false)] {
                if out.get(name).is_some_and(Value::is_boolean) {
                    out[name] = json!(value);
                }
            }
            out["truncation"][trimmed] = json!({"returned":count,"of_requested":rows.len(),
                "note":"Repeat the same call with offset set to next_offset."});
        }
        out
    };
    let (mut low, mut high) = (rows.len().min(1), rows.len());
    while low < high {
        let middle = low + (high - low).div_ceil(2);
        if shrink::size(&build(middle)) <= limit {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    let mut out = build(low);
    if shrink::size(&out) > limit && low == 1 {
        // A single oversized row: cut its cells, but it still counts.
        if key == REVIEWS {
            cut_review(&mut out, limit);
        } else {
            let used = shrink::size(&out) - shrink::size(&out[key]);
            let mut row = out[key].take();
            shrink::shrink(&mut row, limit.saturating_sub(used).max(1_400));
            out[key] = row;
        }
    }
    out
}

fn cut_text(value: &mut Value, limit: usize) {
    let Some(map) = value.as_object_mut() else {
        return;
    };
    for name in REVIEW_TEXT {
        if let Some(Value::String(text)) = map.get_mut(name)
            && text.len() > limit
        {
            *text = shrink::cut(text, limit);
        }
    }
    if let Some(Value::Array(revisions)) = map.get_mut("revisions") {
        for revision in revisions {
            cut_text(revision, limit);
        }
    }
}

/// Shortens only the text of the single returned review, so it keeps its ID,
/// rating and dates. Oldest revisions go when shorter text is not enough, and
/// as a last resort everything but its identity. The envelope is not touched.
fn cut_review(out: &mut Value, limit: usize) {
    if !out[REVIEWS][0].is_object() {
        return;
    }
    out["truncated"] = json!(true);
    out["truncation"]["review_text"] =
        json!({"note":"Text of this review was shortened to fit the output limit."});
    out[REVIEWS][0]["truncated"] = json!(true);
    for text_limit in REVIEW_TEXT_LIMITS {
        cut_text(&mut out[REVIEWS][0], text_limit);
        if shrink::size(out) <= limit {
            return;
        }
    }
    while shrink::size(out) > limit {
        let Some(revisions) = out[REVIEWS][0]
            .get_mut("revisions")
            .and_then(Value::as_array_mut)
            .filter(|revisions| !revisions.is_empty())
        else {
            break;
        };
        let keep = revisions.len() / 2;
        revisions.drain(..revisions.len() - keep);
    }
    if shrink::size(out) > limit
        && let Some(review) = out[REVIEWS][0].as_object_mut()
    {
        review.retain(|name, _| REVIEW_IDENTITY.contains(&name.as_str()));
    }
}
