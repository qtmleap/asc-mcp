//! Results that carry a token which authorizes a later step (confirm a write,
//! apply a plan, acknowledge messages) are never trimmed: the caller must see
//! everything the token covers. They are returned complete up to the hard
//! ceiling, otherwise the call fails and the token is withheld.
use super::{HARD_MAX_BYTES, shrink};
use serde_json::{Value, json};

pub const WITHHELD: &str = "The preview is too large to show completely, so its token was withheld and it cannot be confirmed. Nothing was trimmed. Narrow the request (fewer fields, locales, territories or items) and preview again.";

const TOKEN_KEYS: [&str; 6] = [
    "confirmationtoken",
    "confirmtoken",
    "planid",
    "snapshottoken",
    "approvaltoken",
    "previewtoken",
];

fn is_token(key: &str, value: &Value) -> bool {
    let key: String = key
        .chars()
        .filter(|c| !matches!(c, '_' | '-'))
        .map(|c| c.to_ascii_lowercase())
        .collect();
    TOKEN_KEYS.contains(&key.as_str()) && value.as_str().is_some_and(|s| !s.is_empty())
}

pub fn has_token(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(k, v)| is_token(k, v) || has_token(v)),
        Value::Array(items) => items.iter().any(has_token),
        _ => false,
    }
}

pub fn strip_tokens(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.retain(|k, v| !is_token(k, v));
            map.values_mut().for_each(strip_tokens);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_tokens),
        _ => {}
    }
}

/// Keep a token-bearing result whole. Multi-app message checks may drop whole
/// apps (each with its own token) and name them; nothing else is removed.
pub fn fit(mut data: Value, limit: usize) -> Result<Value, String> {
    let ceiling = HARD_MAX_BYTES.max(limit);
    let mut omitted = Vec::new();
    while shrink::size(&data) > ceiling {
        let per_app = data["omitted_app_ids"].is_array();
        let Some(app) = data["apps"]
            .as_array_mut()
            .filter(|apps| per_app && apps.len() > 1)
            .and_then(Vec::pop)
        else {
            return Err(WITHHELD.into());
        };
        omitted.push(app["app_id"].clone());
        data["complete"] = json!(false);
        if let Some(list) = data["omitted_app_ids"].as_array_mut() {
            list.push(app["app_id"].clone());
        }
        if data["apps_with_new_messages"].is_u64() {
            let count = data["apps"].as_array().map_or(0, |apps| {
                apps.iter()
                    .filter(|a| a["status"] == "new_messages")
                    .count()
            });
            data["apps_with_new_messages"] = json!(count);
        }
    }
    Ok(data)
}
