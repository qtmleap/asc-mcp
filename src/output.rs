//! Single exit point for tool results: redaction of sensitive values (S5) and
//! bounded, resumable, optionally compact output (L3). Every result goes
//! through [`render`] or [`render_error`]. See `docs/features/output.md`.
use anyhow::{Result, bail};
use serde_json::{Value, json};

mod compact;
mod compound;
mod guard;
mod page;
pub mod progress;
pub(crate) mod redact;
mod schema;
mod secrets;
mod sections;
mod shrink;
mod table;
#[cfg(test)]
mod tests;

/// Register a secret value so every later result and error scrubs it. Values
/// shorter than 4 bytes are ignored: replacing them would mangle unrelated text.
pub use redact::remember;
pub use schema::enhance;

/// Default limit for the serialized `structuredContent` of one result.
pub const DEFAULT_MAX_BYTES: usize = 40_000;
/// Range accepted by `ASC_OUTPUT_MAX_BYTES` and `max_output_bytes`.
pub const MIN_MAX_BYTES: usize = 4_000;
pub const HARD_MAX_BYTES: usize = 400_000;

/// Per-call output choices taken from the arguments.
#[derive(Clone, Debug, Default)]
pub struct Options {
    max_bytes: Option<usize>,
    compact: Option<bool>,
    include_content: bool,
    include_signed_urls: bool,
    /// The tool has a `cursor` argument, so a cut list page can be continued.
    resumable: bool,
    resume: Option<page::Resume>,
    request_cursor: Option<String>,
    /// Arguments of a first-page call, to repeat it from a continuation.
    first_page: Vec<(String, String)>,
}

impl Options {
    /// Cursor that repeats this call and resumes at `resume`.
    fn continuation(&self, resume: &page::Resume) -> Option<String> {
        match &self.request_cursor {
            Some(cursor) => page::resume_cursor(cursor, resume),
            None => page::first_page_cursor(&self.first_page, resume),
        }
    }
}

/// Server-wide settings.
#[derive(Clone, Debug)]
pub(crate) struct Settings {
    max_bytes: usize,
    compact: bool,
    text_summary: bool,
    redact_personal: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_BYTES,
            compact: false,
            text_summary: false,
            redact_personal: false,
        }
    }
}

impl Settings {
    fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    pub(crate) fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let is =
            |name: &str, wanted: &str| get(name).is_some_and(|v| v.eq_ignore_ascii_case(wanted));
        Self {
            max_bytes: get("ASC_OUTPUT_MAX_BYTES")
                .and_then(|v| v.trim().parse::<usize>().ok())
                .map_or(DEFAULT_MAX_BYTES, |n| {
                    n.clamp(MIN_MAX_BYTES, HARD_MAX_BYTES)
                }),
            compact: is("ASC_OUTPUT_MODE", "compact"),
            text_summary: is("ASC_OUTPUT_TEXT", "summary"),
            redact_personal: is("ASC_REDACT_PERSONAL_DATA", "true")
                || is("ASC_REDACT_PERSONAL_DATA", "1"),
        }
    }
}

/// Read and remove the output-only arguments. Arguments a tool declares itself
/// (for example `include_content` on certificate tools) are read but kept.
pub fn prepare(name: &str, args: &Value) -> Result<(Options, Value)> {
    if redact::contains_marker(args) {
        bail!(
            "arguments contain an asc-mcp redaction placeholder; writing it back would destroy the real value. Omit that field or supply the real value"
        );
    }
    let mut args = args.clone();
    let mut options = Options::default();
    let Some(spec) = schema::spec(name) else {
        return Ok((options, args));
    };
    let Some(object) = args.as_object_mut() else {
        return Ok((options, args));
    };
    let flag = |key: &str| spec.accepts(key) && object.get(key) == Some(&Value::Bool(true));
    options.include_content = flag(schema::INCLUDE_CONTENT);
    options.include_signed_urls = flag(schema::INCLUDE_SIGNED_URLS);
    if spec.accepts(schema::OUTPUT_MODE) {
        options.compact = object
            .get(schema::OUTPUT_MODE)
            .and_then(Value::as_str)
            .map(|mode| mode == "compact");
    }
    if spec.accepts(schema::MAX_OUTPUT_BYTES) {
        options.max_bytes = object
            .get(schema::MAX_OUTPUT_BYTES)
            .and_then(Value::as_u64)
            .map(|n| (n as usize).clamp(MIN_MAX_BYTES, HARD_MAX_BYTES));
    }
    for key in spec.added() {
        // The secret reference survives until `resolve_secrets`, so previews
        // and confirmation tokens only ever see the reference.
        if key != schema::PASSWORD_REF {
            object.remove(key);
        }
    }
    options.resumable = spec.accepts("cursor");
    if options.resumable
        && let Some(cursor) = object.get("cursor").and_then(Value::as_str)
    {
        let (cursor, resume) = page::split_cursor(cursor)?;
        if let Some(first) = page::first_page_arguments(&cursor) {
            // Repeat the first page with the arguments it was made with.
            object.remove("cursor");
            object.extend(first);
        } else {
            if resume.is_some() {
                // The cursor already carries the page size.
                object.remove("limit");
                object.insert("cursor".into(), json!(cursor));
            }
            options.request_cursor = Some(cursor);
        }
        options.resume = resume;
    }
    if options.resumable && options.request_cursor.is_none() {
        options.first_page = page::repeatable(object);
    }
    Ok((options, args))
}

/// Replace a server-side secret reference with its value.
pub fn resolve_secrets(name: &str, args: Value) -> Result<Value> {
    secrets::resolve(name, args, |variable| std::env::var(variable).ok())
}

/// Build the MCP result for a successful call.
pub fn render(_name: &str, options: &Options, data: Value) -> Value {
    render_with(&Settings::from_env(), options, data)
}

pub(crate) fn render_with(settings: &Settings, options: &Options, mut data: Value) -> Value {
    let policy = redact::Policy {
        include_content: options.include_content,
        include_signed_urls: options.include_signed_urls,
        personal: settings.redact_personal,
    };
    let limit = options.max_bytes.unwrap_or(settings.max_bytes);
    if compound::is_mcp_content(&data) {
        return compound::render(data, &policy, limit);
    }
    redact::redact(&mut data, &policy);
    if !data.is_object() {
        data = json!({ "data": data });
    }
    let compact = options.compact.unwrap_or(settings.compact);
    let fitted = if guard::has_token(&data) {
        guard::fit(data, limit)
    } else if sections::matches(&data) && options.resumable {
        sections::fit(data, options, limit)
    } else if let Some(key) = table::rows_key(&data) {
        Ok(table::fit(data, key, limit))
    } else {
        page::fit(data, options, compact, limit)
    };
    match fitted {
        Ok(structured) => result(settings, structured, false),
        Err(message) => render_error_with(settings, message, None),
    }
}

/// Build the MCP result for a failed call.
pub fn render_error(_name: &str, text: String, structured: Option<Value>) -> Value {
    render_error_with(&Settings::from_env(), text, structured)
}

fn render_error_with(settings: &Settings, text: String, structured: Option<Value>) -> Value {
    let policy = redact::Policy {
        personal: settings.redact_personal,
        ..Default::default()
    };
    let mut text = Value::String(text);
    redact::redact(&mut text, &policy);
    let text = shrink::cut(text.as_str().unwrap_or_default(), settings.max_bytes);
    let mut out = json!({"content":[{"type":"text","text":text}],"isError":true});
    if let Some(mut data) = structured {
        redact::redact(&mut data, &policy);
        if shrink::size(&data) > settings.max_bytes {
            guard::strip_tokens(&mut data);
        }
        shrink::shrink(&mut data, settings.max_bytes);
        out["structuredContent"] = data;
    }
    out
}

fn result(settings: &Settings, structured: Value, is_error: bool) -> Value {
    let serialized = serde_json::to_string(&structured).unwrap_or_default();
    let text = if settings.text_summary {
        summary(&structured, serialized.len())
    } else {
        serialized
    };
    json!({"content":[{"type":"text","text":text}],"structuredContent":structured,"isError":is_error})
}

fn summary(value: &Value, bytes: usize) -> String {
    let mut text = format!("Result is in structuredContent ({bytes} bytes).");
    if let Some(items) = value["data"].as_array() {
        text.push_str(&format!(" data has {} items.", items.len()));
    }
    if value["truncated"] == true {
        text.push_str(" TRUNCATED.");
    }
    if let Some(cursor) = value["next_cursor"].as_str() {
        text.push_str(&format!(" next_cursor: {cursor}"));
    }
    text
}
