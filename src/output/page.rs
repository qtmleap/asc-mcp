//! JSON:API list pages: `next_cursor`, and lossless continuation of pages that
//! exceed the size limit. A continuation cursor is Apple's own page URL plus
//! `ascResume=<offset>:<hash of delivered ids>`, so no server state is kept:
//! the page is read again and continued only if the delivered prefix is
//! unchanged.
use super::{Options, compact, shrink};
use anyhow::{Result, bail};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use url::Url;

const PARAMETER: &str = "ascResume";

#[derive(Clone, Debug, PartialEq)]
pub struct Resume {
    pub offset: usize,
    pub hash: u64,
}

/// Separate our marker from a cursor. Other cursors are returned unchanged.
pub fn split_cursor(cursor: &str) -> Result<(String, Option<Resume>)> {
    let unchanged = (cursor.to_owned(), None);
    if !cursor.contains(PARAMETER) {
        return Ok(unchanged);
    }
    let Ok(mut url) = Url::parse(cursor) else {
        return Ok(unchanged);
    };
    let mut marker = None;
    let rest: Vec<(String, String)> = url
        .query_pairs()
        .filter_map(|(k, v)| {
            if k == PARAMETER {
                marker = Some(v.into_owned());
                None
            } else {
                Some((k.into_owned(), v.into_owned()))
            }
        })
        .collect();
    let Some(marker) = marker else {
        return Ok(unchanged);
    };
    let resume = marker.split_once(':').and_then(|(offset, hash)| {
        Some(Resume {
            offset: offset.parse().ok()?,
            hash: u64::from_str_radix(hash, 16).ok()?,
        })
    });
    let Some(resume) = resume else {
        bail!("invalid continuation cursor")
    };
    set_query(&mut url, &rest);
    Ok((url.into(), Some(resume)))
}

fn set_query(url: &mut Url, pairs: &[(String, String)]) {
    if pairs.is_empty() {
        url.set_query(None);
    } else {
        url.query_pairs_mut().clear().extend_pairs(pairs);
    }
}

/// Stands for "the first page" when a tool's output does not name its URL.
const FIRST_PAGE: &str = "https://first-page.invalid/";

/// Scalar arguments that shape a first page. IDs are not carried: the caller
/// passes them again, so access checks always see them.
pub(super) fn repeatable(args: &Map<String, Value>) -> Vec<(String, String)> {
    args.iter()
        .filter(|(k, v)| {
            !v.is_null() && k.as_str() != "cursor" && !k.ends_with("_id") && !k.ends_with("_ids")
        })
        .map(|(k, v)| (k.clone(), v.to_string()))
        .collect()
}

pub(super) fn first_page_cursor(args: &[(String, String)], resume: &Resume) -> Option<String> {
    let mut url = Url::parse(FIRST_PAGE).ok()?;
    set_query(&mut url, args);
    resume_cursor(url.as_str(), resume)
}

pub(super) fn first_page_arguments(cursor: &str) -> Option<Map<String, Value>> {
    if !cursor.starts_with(FIRST_PAGE) {
        return None;
    }
    let url = Url::parse(cursor).ok()?;
    Some(
        url.query_pairs()
            .filter(|(k, _)| !k.ends_with("_id") && !k.ends_with("_ids") && k != "cursor")
            .filter_map(|(k, v)| Some((k.into_owned(), serde_json::from_str(&v).ok()?)))
            .collect(),
    )
}

pub(super) fn resume_cursor(page_url: &str, resume: &Resume) -> Option<String> {
    let mut url = Url::parse(page_url).ok()?;
    url.query_pairs_mut().append_pair(
        PARAMETER,
        &format!("{}:{:016x}", resume.offset, resume.hash),
    );
    Some(url.into())
}

/// FNV-1a over the identity of each item.
pub(super) fn hash(items: &[Value]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for item in items {
        let identity = match (item["type"].as_str(), item["id"].as_str()) {
            (Some(kind), Some(id)) => format!("{kind}\0{id}\0"),
            _ => match item["review_id"].as_str() {
                Some(id) => format!("{id}\0"),
                None => item.to_string(),
            },
        };
        for byte in identity.bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

fn references(resource: &Value, out: &mut Vec<(String, String)>) {
    let Some(relationships) = resource["relationships"].as_object() else {
        return;
    };
    for relationship in relationships.values() {
        let data = &relationship["data"];
        let linked = data
            .as_array()
            .map_or_else(|| std::slice::from_ref(data), Vec::as_slice);
        for item in linked {
            if let (Some(kind), Some(id)) = (item["type"].as_str(), item["id"].as_str()) {
                out.push((kind.to_owned(), id.to_owned()));
            }
        }
    }
}

fn reachable(items: &[Value], included: &[Value]) -> HashSet<(String, String)> {
    let mut pending = Vec::new();
    items.iter().for_each(|item| references(item, &mut pending));
    let mut seen = HashSet::new();
    while let Some(key) = pending.pop() {
        if seen.insert(key.clone())
            && let Some(resource) = included
                .iter()
                .find(|r| r["type"] == key.0.as_str() && r["id"] == key.1.as_str())
        {
            references(resource, &mut pending);
        }
    }
    seen
}

/// Included resources that belong with `items`. Resources no item links to are
/// delivered with the first chunk.
fn included_for(all: &[Value], part: &[Value], included: &[Value], first: bool) -> Vec<Value> {
    let wanted = reachable(part, included);
    let linked = reachable(all, included);
    included
        .iter()
        .filter(|r| {
            let key = (
                r["type"].as_str().unwrap_or_default().to_owned(),
                r["id"].as_str().unwrap_or_default().to_owned(),
            );
            wanted.contains(&key) || (first && !linked.contains(&key))
        })
        .cloned()
        .collect()
}

struct Page {
    base: Map<String, Value>,
    items: Vec<Value>,
    included: Option<Vec<Value>>,
    start: usize,
    compact: bool,
}

impl Page {
    fn chunk(&self, count: usize) -> Value {
        let part = &self.items[self.start..self.start + count];
        let mut out = self.base.clone();
        out.insert("data".into(), Value::Array(part.to_vec()));
        if let Some(included) = &self.included {
            let selected = if count == self.items.len() {
                included.clone()
            } else {
                included_for(&self.items, part, included, self.start == 0)
            };
            out.insert("included".into(), Value::Array(selected));
        }
        let mut value = Value::Object(out);
        if self.compact {
            compact::compact(&mut value);
        }
        value
    }
}

fn next_link(value: &Value) -> Option<String> {
    value["links"]["next"].as_str().map(str::to_owned)
}

/// Apple's next link must not be followed after items were dropped.
fn forget_next(value: &mut Value) {
    if let Some(links) = value.get_mut("links").and_then(Value::as_object_mut) {
        links.remove("next");
    }
    if let Some(map) = value.as_object_mut() {
        map.remove("next_cursor");
    }
}

/// Whether shrinking removed list items, as opposed to only cutting text.
fn dropped_items(value: &Value) -> bool {
    value["truncation"]["cuts"].as_array().is_some_and(|cuts| {
        cuts.iter()
            .any(|c| !c["returned"].is_null() || c["field"] == "")
    })
}

/// Shrink while keeping a `next_cursor` that is still valid afterwards.
fn shrink_keeping_cursor(value: &mut Value, limit: usize) {
    let cursor = value
        .as_object_mut()
        .and_then(|map| map.remove("next_cursor"));
    let room = cursor.as_ref().map_or(0, |c| shrink::size(c) + 20);
    shrink::shrink(value, limit.saturating_sub(room));
    if let Some(cursor) = cursor {
        value["next_cursor"] = cursor;
    }
}

fn narrow_hint(value: &mut Value) {
    forget_next(value);
    value["truncation"]["note"] = json!(
        "Items were dropped and cannot be paged. Repeat with a smaller limit, fewer include/fields values or narrower filters."
    );
}

fn fit_value(mut value: Value, compact: bool, limit: usize) -> Value {
    let next = next_link(&value);
    if compact {
        compact::compact(&mut value);
    }
    if let Some(next) = next {
        value["next_cursor"] = json!(next);
    }
    let paged = value.get("next_cursor").is_some();
    if shrink::shrink(&mut value, limit) && paged && dropped_items(&value) {
        narrow_hint(&mut value);
    }
    value
}

/// Shape an already redacted object result to the size limit. `Err` carries a
/// message for an error result.
pub fn fit(
    data: Value,
    options: &Options,
    compact: bool,
    limit: usize,
) -> std::result::Result<Value, String> {
    let is_page = data["data"].is_array() && data["links"].is_object();
    if !is_page {
        if options.resume.is_some() {
            return Err(
                "this continuation cursor does not match the result; restart without cursor".into(),
            );
        }
        return Ok(fit_value(data, compact, limit));
    }
    let next = next_link(&data);
    let page_url = data["links"]["self"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| options.request_cursor.clone());
    let Value::Object(mut base) = data else {
        unreachable!("page results are objects")
    };
    let Some(Value::Array(items)) = base.remove("data") else {
        unreachable!("page data is an array")
    };
    let included = match base.remove("included") {
        Some(Value::Array(included)) => Some(included),
        Some(other) => {
            base.insert("included".into(), other);
            None
        }
        None => None,
    };
    let start = match &options.resume {
        Some(resume) => {
            if resume.offset > items.len() || hash(&items[..resume.offset]) != resume.hash {
                return Err("the list changed since the previous chunk; restart from the first page without cursor".into());
            }
            resume.offset
        }
        None => 0,
    };
    let page = Page {
        base,
        items,
        included,
        start,
        compact,
    };
    let remaining = page.items.len() - start;
    let mut whole = page.chunk(remaining);
    if let Some(next) = &next {
        whole["next_cursor"] = json!(next);
    }
    if shrink::size(&whole) <= limit {
        return Ok(whole);
    }
    let resumable = options.resumable && remaining > 1;
    let Some(page_url) = page_url.filter(|u| resumable && Url::parse(u).is_ok()) else {
        // Either a single item or no way to continue inside this page.
        if remaining <= 1 {
            // No item of this page is skipped, so the next page stays valid.
            shrink_keeping_cursor(&mut whole, limit);
        } else {
            shrink::shrink(&mut whole, limit);
            narrow_hint(&mut whole);
        }
        return Ok(whole);
    };
    let build = |count: usize| {
        let mut value = page.chunk(count);
        forget_next(&mut value);
        let offset = start + count;
        let resume = Resume {
            offset,
            hash: hash(&page.items[..offset]),
        };
        value["next_cursor"] = json!(resume_cursor(&page_url, &resume));
        value["truncated"] = json!(true);
        value["truncation"] = json!({
            "returned": count,
            "offset": start,
            "page_items": page.items.len(),
            "note": "Call the same tool again with cursor set to next_cursor (omit limit) for the remaining items."
        });
        value
    };
    // Largest prefix that fits; always make progress by at least one item.
    let (mut low, mut high) = (1, remaining - 1);
    while low < high {
        let middle = low + (high - low).div_ceil(2);
        if shrink::size(&build(middle)) <= limit {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    let mut value = build(low);
    if shrink::size(&value) > limit {
        // One oversized item: cut its fields but keep the continuation.
        let cursor = value["next_cursor"].take();
        let truncation = value["truncation"].take();
        shrink::shrink(
            &mut value,
            limit.saturating_sub(shrink::size(&cursor) + 400),
        );
        let cuts = value["truncation"]["cuts"].take();
        value["next_cursor"] = cursor;
        value["truncation"] = truncation;
        value["truncation"]["cuts"] = cuts;
    }
    Ok(value)
}
