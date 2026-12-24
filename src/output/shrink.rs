//! Last-resort truncation for results that cannot be continued by cursor.
use serde_json::{Value, json};

const MIN_STRING: usize = 200;
const MAX_NOTES: usize = 8;

pub fn size(value: &Value) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |s| s.len())
}

/// Cut text to at most `limit` bytes on a character boundary.
pub fn cut(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit.saturating_sub(16);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… [truncated]", &text[..end])
}

#[derive(Default)]
struct Largest {
    array: Option<(usize, String)>,
    string: Option<(usize, String)>,
}

fn pointer(parent: &str, key: &str) -> String {
    format!("{parent}/{}", key.replace('~', "~0").replace('/', "~1"))
}

/// Serialized size of `value`, recording the biggest cuttable descendants.
fn survey(value: &Value, path: &str, found: &mut Largest) -> usize {
    match value {
        Value::Array(items) => {
            let total: usize = items
                .iter()
                .enumerate()
                .map(|(i, v)| survey(v, &pointer(path, &i.to_string()), found) + 1)
                .sum::<usize>()
                + 2;
            if items.len() > 1 && found.array.as_ref().is_none_or(|(n, _)| total > *n) {
                found.array = Some((total, path.to_owned()));
            }
            total
        }
        Value::Object(map) => {
            map.iter()
                .map(|(k, v)| survey(v, &pointer(path, k), found) + k.len() + 4)
                .sum::<usize>()
                + 2
        }
        Value::String(s) => {
            if s.len() > MIN_STRING && found.string.as_ref().is_none_or(|(n, _)| s.len() > *n) {
                found.string = Some((s.len(), path.to_owned()));
            }
            s.len() + 2
        }
        _ => size(value),
    }
}

fn note(notes: &mut Vec<Value>, field: &str, entry: Value) {
    if let Some(old) = notes.iter_mut().find(|n| n["field"] == field) {
        // Keep the original total, update what is returned now.
        if !entry["returned"].is_null() {
            old["returned"] = entry["returned"].clone();
        }
    } else if notes.len() < MAX_NOTES {
        notes.push(entry);
    }
}

/// Keep counts beside a trimmed array, and `complete` flags above any cut,
/// truthful.
fn correct(value: &mut Value, path: &str, total: usize, returned: usize) {
    if let Some((parent, key)) = path.rsplit_once('/')
        && let Some(map) = value.pointer_mut(parent).and_then(Value::as_object_mut)
    {
        for name in [
            format!("{key}_count"),
            "returned".into(),
            "returned_rows".into(),
        ] {
            if map.get(&name).and_then(Value::as_u64) == Some(total as u64) {
                map.insert(name, json!(returned));
            }
        }
        if let Some(omitted) = map.get("omitted_count").and_then(Value::as_u64) {
            map.insert(
                "omitted_count".into(),
                json!(omitted + (total - returned) as u64),
            );
        }
    }
}

fn mark_incomplete(value: &mut Value, path: &str) {
    let mut at = String::new();
    for segment in std::iter::once("").chain(path.split('/').skip(1)) {
        if !segment.is_empty() {
            at.push('/');
            at.push_str(segment);
        }
        if let Some(flag) = value.pointer_mut(&at).and_then(|v| v.get_mut("complete"))
            && flag.is_boolean()
        {
            *flag = json!(false);
        }
    }
}

/// Trim arrays and strings until `value` fits. Returns true if anything was
/// removed, and marks an object result with `truncated` and `truncation`.
pub fn shrink(value: &mut Value, limit: usize) -> bool {
    if size(value) <= limit {
        return false;
    }
    // Room for the truncation report itself.
    let target = limit.saturating_sub(1_200);
    let mut notes = Vec::new();
    while size(value) > target {
        let mut found = Largest::default();
        survey(value, "", &mut found);
        let string_first = found.string.as_ref().is_some_and(|(n, _)| *n > target / 2);
        match (found.array, found.string) {
            (Some((_, path)), _) if !string_first => {
                let Some(Value::Array(items)) = value.pointer_mut(&path) else {
                    break;
                };
                let total = items.len();
                items.truncate(total / 2);
                correct(value, &path, total, total / 2);
                mark_incomplete(value, &path);
                let entry = json!({"field":path,"returned":total / 2,"total":total});
                note(&mut notes, &path, entry);
            }
            (_, Some((length, path))) => {
                let Some(Value::String(text)) = value.pointer_mut(&path) else {
                    break;
                };
                *text = cut(text, (length / 2).max(MIN_STRING));
                mark_incomplete(value, &path);
                let entry = json!({"field":path,"original_bytes":length});
                note(&mut notes, &path, entry);
            }
            _ => break,
        }
    }
    if size(value) > target {
        let text = serde_json::to_string(value).unwrap_or_default();
        *value = json!({"preview":cut(&text, target / 3)});
        notes = vec![json!({"field":"","original_bytes":text.len()})];
    }
    if let Some(map) = value.as_object_mut() {
        map.insert("truncated".into(), json!(true));
        map.insert("truncation".into(), json!({ "cuts": notes }));
    }
    true
}
