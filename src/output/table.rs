//! Offset-paged tables (`rows` or `csv_lines` with `offset`): cut between rows
//! and say exactly where to continue. Totals computed by the handler over the
//! whole report are left alone.
use super::shrink;
use serde_json::{Value, json};

pub fn rows_key(data: &Value) -> Option<&'static str> {
    data["offset"].as_u64()?;
    ["rows", "csv_lines"]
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
    // Leave at least 40% of the budget for rows.
    shrink::shrink(&mut data, limit / 5 * 3);
    let build = |count: usize| {
        let mut out = data.clone();
        out[key] = json!(rows[..count]);
        if out["returned_row_count"].is_u64() {
            out["returned_row_count"] = json!(count);
        }
        if count < rows.len() {
            out["truncated"] = json!(true);
            out["next_offset"] = json!(offset + count as u64);
            out["truncation"]["rows"] = json!({"returned":count,"of_requested":rows.len(),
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
        let used = shrink::size(&out) - shrink::size(&out[key]);
        let mut row = out[key].take();
        shrink::shrink(&mut row, limit.saturating_sub(used).max(1_400));
        out[key] = row;
    }
    out
}
