//! The unanswered-review view: two lists from one Apple page. A cut is made
//! between reviews, counts describe what is returned, and the continuation
//! cursor re-reads the same page.
use super::{Options, page, shrink};
use serde_json::{Value, json};

const SECTIONS: [&str; 2] = ["unanswered", "response_not_published"];

pub fn matches(data: &Value) -> bool {
    SECTIONS.iter().all(|key| data[*key].is_array())
}

pub fn fit(mut data: Value, options: &Options, limit: usize) -> Result<Value, String> {
    let lists = SECTIONS.map(|key| match data[key].take() {
        Value::Array(items) => items,
        _ => Vec::new(),
    });
    let first = lists[0].len();
    let items: Vec<Value> = lists.into_iter().flatten().collect();
    let start = match &options.resume {
        Some(resume) => {
            if resume.offset > items.len() || page::hash(&items[..resume.offset]) != resume.hash {
                return Err("the reviews changed since the previous chunk; restart from the first page without cursor".into());
            }
            resume.offset
        }
        None => 0,
    };
    let build = |count: usize| {
        let end = start + count;
        let mut out = data.clone();
        for (key, range) in SECTIONS.iter().zip([
            start.min(first)..end.min(first),
            start.max(first)..end.max(first),
        ]) {
            out[*key] = json!(items[range.clone()]);
            out[format!("{key}_count")] = json!(range.len());
        }
        if end < items.len() {
            out["complete"] = json!(false);
            out["truncated"] = json!(true);
            out["truncation"] = json!({"returned":count,"offset":start,"page_items":items.len(),
                "note":"Call the same tool again with cursor set to next_cursor for the remaining reviews."});
            let resume = page::Resume {
                offset: end,
                hash: page::hash(&items[..end]),
            };
            out["next_cursor"] = json!(options.continuation(&resume));
        }
        out
    };
    let remaining = items.len() - start;
    let (mut low, mut high) = (remaining.min(1), remaining);
    while low < high {
        let middle = low + (high - low).div_ceil(2);
        if shrink::size(&build(middle)) <= limit {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    let mut out = build(low);
    if shrink::size(&out) > limit {
        // One oversized review: cut its text, keep the cursor and counts.
        let cursor = out["next_cursor"].take();
        shrink::shrink(&mut out, limit.saturating_sub(shrink::size(&cursor) + 40));
        out["next_cursor"] = cursor;
    }
    Ok(out)
}
