//! Results that a handler already shaped as MCP content blocks: redact and
//! bound them without changing their form.
use super::{guard, redact, shrink};
use serde_json::{Value, json};

pub fn is_mcp_content(data: &Value) -> bool {
    data.get("data").is_none()
        && data["content"].as_array().is_some_and(|blocks| {
            !blocks.is_empty()
                && blocks.iter().all(|b| {
                    matches!(
                        b["type"].as_str(),
                        Some("text" | "image" | "audio" | "resource" | "resource_link")
                    )
                })
        })
}

pub fn render(mut data: Value, policy: &redact::Policy, limit: usize) -> Value {
    let mut truncated = false;
    let mut budget = limit;
    if let Some(blocks) = data["content"].as_array_mut() {
        blocks.retain_mut(|block| {
            if block["type"] != "text" {
                redact::redact(block, policy);
                let size = shrink::size(block);
                let fits = size <= budget;
                budget = budget.saturating_sub(if fits { size } else { 0 });
                truncated |= !fits;
                return fits;
            }
            let text = block["text"].as_str().unwrap_or_default();
            let parsed = serde_json::from_str::<Value>(text)
                .ok()
                .filter(|v| v.is_object() || v.is_array());
            let text = match parsed {
                Some(mut value) => {
                    redact::redact(&mut value, policy);
                    if guard::has_token(&value) {
                        match guard::fit(value, budget) {
                            Ok(value) => value.to_string(),
                            Err(message) => message,
                        }
                    } else {
                        truncated |= shrink::shrink(&mut value, budget);
                        value.to_string()
                    }
                }
                None => {
                    let mut value = Value::String(text.to_owned());
                    redact::redact(&mut value, policy);
                    let text = value.as_str().unwrap_or_default();
                    truncated |= text.len() > budget;
                    shrink::cut(text, budget.max(16))
                }
            };
            budget = budget.saturating_sub(text.len());
            block["text"] = json!(text);
            true
        });
        if truncated {
            blocks.push(
                json!({"type":"text","text":"[asc-mcp: output truncated to the size limit]"}),
            );
        }
    }
    if let Some(structured) = data.get_mut("structuredContent") {
        redact::redact(structured, policy);
        if !guard::has_token(structured) {
            shrink::shrink(structured, limit);
        } else if shrink::size(structured) > super::HARD_MAX_BYTES {
            guard::strip_tokens(structured);
            shrink::shrink(structured, limit);
        }
    }
    data["isError"] = json!(false);
    data
}
