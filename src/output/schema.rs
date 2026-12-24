//! Output-only arguments added to tool descriptors, and the record of which
//! tool accepts which.
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{LazyLock, RwLock},
};

pub const OUTPUT_MODE: &str = "output_mode";
pub const MAX_OUTPUT_BYTES: &str = "max_output_bytes";
pub const INCLUDE_CONTENT: &str = "include_content";
pub const INCLUDE_SIGNED_URLS: &str = "include_signed_urls";
pub const PASSWORD_REF: &str = "demo_account_password_ref";

const CONTENT_TOOLS: [&str; 4] = [
    "list_profiles",
    "get_profile",
    "create_profile",
    "list_certificates",
];
/// Parts of tool names whose results carry upload or download links.
const SIGNED_URL_TOOLS: [&str; 6] = [
    "analytics_report_segments",
    "beta_feedback_screenshot",
    "upload_files",
    "build_upload",
    "alternative_distribution_package",
    "artifact",
];
/// Single-resource reads that can legitimately exceed the default limit.
const LARGE_TOOLS: [&str; 6] = [
    "get_analytics_report",
    "get_beta_feedback_crash_log",
    "get_finance_report",
    "get_profile",
    "get_sales_report",
    "list_diagnostic_logs",
];

#[derive(Clone, Debug, Default)]
pub struct Spec {
    accepted: BTreeSet<String>,
    added: BTreeSet<String>,
}

impl Spec {
    pub fn accepts(&self, key: &str) -> bool {
        self.accepted.contains(key)
    }
    pub fn added(&self) -> impl Iterator<Item = &str> {
        self.added.iter().map(String::as_str)
    }
}

static SPECS: LazyLock<RwLock<HashMap<String, Spec>>> = LazyLock::new(Default::default);

pub fn spec(name: &str) -> Option<Spec> {
    SPECS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(name)
        .cloned()
}

fn wanted(name: &str, has: impl Fn(&str) -> bool) -> Vec<(&'static str, Value)> {
    let flag = |description: &str| json!({"type":"boolean","description":description});
    let mut out = Vec::new();
    if has("cursor") {
        out.push((
            OUTPUT_MODE,
            json!({"type":"string","enum":["full","compact"]}),
        ));
    }
    if has("demo_account_password") {
        out.push((
            PASSWORD_REF,
            json!({"type":"string","description":"Use server env ASC_SECRET_<ref> as the demo password."}),
        ));
    }
    if CONTENT_TOOLS.contains(&name) {
        out.push((INCLUDE_CONTENT, flag("Return base64 file content.")));
    }
    if SIGNED_URL_TOOLS.iter().any(|part| name.contains(part)) && !name.starts_with("delete_") {
        out.push((INCLUDE_SIGNED_URLS, flag("Return signed transfer URLs.")));
    }
    if LARGE_TOOLS.contains(&name) {
        out.push((
            MAX_OUTPUT_BYTES,
            json!({"type":"integer","minimum":super::MIN_MAX_BYTES,"maximum":super::HARD_MAX_BYTES}),
        ));
    }
    out
}

/// Add output arguments. Never removes, renames or requires anything, and
/// leaves a property the tool already declares untouched.
pub fn enhance(tools: &mut [Value]) {
    let mut specs = SPECS.write().unwrap_or_else(|e| e.into_inner());
    for tool in tools {
        let Some(name) = tool["name"].as_str().map(str::to_owned) else {
            continue;
        };
        let Some(properties) = tool
            .pointer_mut("/inputSchema/properties")
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        let spec = specs.entry(name.clone()).or_default();
        let content_hint =
            CONTENT_TOOLS.contains(&name.as_str()) && !properties.contains_key(INCLUDE_CONTENT);
        for (key, property) in wanted(&name, |k| properties.contains_key(k)) {
            spec.accepted.insert(key.to_owned());
            if !properties.contains_key(key) {
                spec.added.insert(key.to_owned());
                properties.insert(key.to_owned(), property);
            }
        }
        // A tool's own opt-in also lifts the matching redaction.
        for key in [INCLUDE_CONTENT, INCLUDE_SIGNED_URLS] {
            if properties.contains_key(key) {
                spec.accepted.insert(key.to_owned());
            }
        }
        if let Some(cursor) = properties.get_mut("cursor") {
            spec.accepted.insert("cursor".to_owned());
            if cursor["description"]
                .as_str()
                .is_some_and(|d| d.to_ascii_lowercase().contains("next cursor"))
            {
                cursor["description"] = json!("next_cursor from the previous result, unchanged.");
            }
        }
        if content_hint && let Some(description) = tool["description"].as_str() {
            tool["description"] = json!(format!(
                "{description} File content is omitted unless include_content=true."
            ));
        }
    }
}
