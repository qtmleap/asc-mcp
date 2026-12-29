//! `outputSchema` for tools whose structured result has a stable shape
//! (`docs/features/schema.md`). A schema describes `structuredContent` after
//! `crate::output` has compacted or trimmed it, and also admits the structured
//! content of a failed call. Tools without an entry here declare none.
use serde_json::Value;

mod reads;
mod reports;
mod review_history;
mod shapes;
mod workflows;
mod writes;

/// Adds missing schemas. An existing `outputSchema` is left alone, and names
/// that are not in `tools` are ignored, so partial lists are fine.
pub(super) fn enhance(tools: &mut [Value]) {
    for tool in tools {
        if !tool["outputSchema"].is_null() {
            continue;
        }
        let Some(schema) = schema_for(tool) else {
            continue;
        };
        tool["outputSchema"] = schema;
    }
}

fn schema_for(tool: &Value) -> Option<Value> {
    let name = tool["name"].as_str()?;
    writes::schema(name, tool)
        .or_else(|| reports::schema(name))
        .or_else(|| review_history::schema(name))
        .or_else(|| workflows::schema(name))
        .or_else(|| reads::schema(name, tool))
}
