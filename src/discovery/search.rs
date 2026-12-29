//! `search_tools`: ranks tools for a task by words in their names and
//! descriptions. It reads descriptors only and never contacts Apple.
use super::{
    config::{Config, is_read_only_tool},
    toolsets::{self, SEARCH, TOOLSETS},
};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const DEFAULT_LIMIT: u64 = 10;
const MAX_LIMIT: u64 = 50;
const MAX_QUERY: usize = 300;

/// How to choose between tools with similar names.
pub const CHOICES: &[(&str, &str)] = &[
    (
        "get_app_info",
        "Takes one app_info_id; use get_app_infos to find it from an app_id.",
    ),
    (
        "get_app_infos",
        "Takes an app_id and returns its appInfo IDs; use get_app_info to read one of them.",
    ),
    (
        "get_app_versions",
        "Older short form; prefer list_app_store_versions.",
    ),
    (
        "list_app_store_versions",
        "Preferred over get_app_versions for finding a version_id.",
    ),
    (
        "list_review_submissions",
        "Submission records through the API key; for rejection reasons use get_app_review_status and get_app_rejection_details.",
    ),
    (
        "get_app_review_status",
        "Version and review state through the Apple ID session; list_review_submissions needs only the API key.",
    ),
    (
        "list_customer_reviews",
        "Live ratings and reviews by customers of one app; stored history is in query_customer_review_history, and messages from Apple's App Review are in list_reviewer_threads.",
    ),
    (
        "list_unanswered_customer_reviews",
        "Live, one app at a time; check_all_customer_reviews reads the stored inbox of every app.",
    ),
    (
        "sync_customer_reviews",
        "Copies live reviews into the local history that the other history tools read; list_customer_reviews reads Apple without storing.",
    ),
    (
        "check_all_customer_reviews",
        "Stored inbox across apps, only unacknowledged reviews by default; use query_customer_review_history to search or in read-only mode.",
    ),
    (
        "query_customer_review_history",
        "Searches stored reviews and their past edits; list_customer_reviews reads the current ones from Apple.",
    ),
    (
        "get_customer_review_summary",
        "Counts, averages and rating trends from stored reviews; use query_customer_review_history for the reviews themselves.",
    ),
    (
        "acknowledge_customer_reviews",
        "Marks stored reviews as read locally; create_customer_review_response answers the customer.",
    ),
    (
        "list_reviewer_threads",
        "Messages from Apple's App Review; reviews by customers are in list_customer_reviews.",
    ),
];

/// Everyday words mapped to the words used in tool names.
const SYNONYMS: &[(&str, &[&str])] = &[
    ("iap", &["purchase"]),
    ("reject", &["rejection"]),
    ("rejected", &["rejection"]),
    ("cost", &["price"]),
    ("pricing", &["price"]),
    ("revenue", &["sales"]),
    ("earning", &["sales", "finance"]),
    ("publish", &["release"]),
    ("ship", &["release"]),
    ("rollout", &["phased"]),
    ("gradual", &["phased"]),
    ("description", &["localization"]),
    ("keyword", &["localization"]),
    ("translation", &["localization"]),
    ("changelog", &["localization"]),
    ("rating", &["review"]),
    ("country", &["territory"]),
    ("people", &["user"]),
    ("teammate", &["user"]),
    ("member", &["user"]),
    ("xcode", &["ci"]),
    ("cloud", &["ci"]),
    ("notarize", &["notarization"]),
    ("privacy", &["privacy"]),
    ("testflight", &["beta"]),
    ("ipa", &["build"]),
    ("binary", &["build"]),
    ("change", &["update"]),
    ("edit", &["update"]),
    ("add", &["create"]),
    ("remove", &["delete"]),
    ("answer", &["reply", "response"]),
    ("respond", &["reply", "response"]),
    ("show", &["get", "list"]),
    ("read", &["get", "list"]),
    ("see", &["get", "list"]),
    ("find", &["list"]),
];
const STOP: &[&str] = &[
    "a", "an", "and", "apple", "are", "at", "be", "by", "can", "do", "for", "from", "how", "i",
    "in", "is", "it", "me", "my", "of", "on", "or", "our", "please", "that", "the", "their",
    "this", "to", "want", "was", "we", "what", "which", "why", "with", "you",
];

pub fn tool() -> Value {
    let sets: Vec<&str> = TOOLSETS.iter().map(|(name, _)| *name).collect();
    json!({
        "name": SEARCH,
        "title": "Search tools",
        "description": "Find the tool for a task. Returns matching tool names with purpose, toolset, required credential, whether they change state, and whether this server has them enabled. Without arguments it lists the toolsets. Offline; changes nothing.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": {"type": "string", "maxLength": MAX_QUERY, "description": "The task in plain English, e.g. \"reply to a customer review\"."},
                "toolset": {"type": "string", "enum": sets, "description": "Only tools of this toolset."},
                "read_only": {"type": "boolean", "description": "true returns only tools that change nothing."},
                "limit": {"type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "default": DEFAULT_LIMIT}
            },
            "additionalProperties": false
        },
        "annotations": {"title": "Search tools", "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
    })
}

fn stem(word: &str) -> String {
    let word = word.to_lowercase();
    if let Some(base) = word.strip_suffix("ies").filter(|base| base.len() > 2) {
        return format!("{base}y");
    }
    match word.strip_suffix('s') {
        Some(base) if base.len() > 2 && !base.ends_with(['s', 'u', 'i']) => base.into(),
        _ => word,
    }
}

fn words(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(stem)
        .collect()
}

struct Entry<'a> {
    tool: &'a Value,
    name: &'a str,
    name_words: BTreeSet<String>,
    text_words: BTreeSet<String>,
}

/// Word weights fall with frequency, so "app" counts for little and "phased"
/// for much. A name match counts three times a description match.
fn rank<'a>(entries: Vec<Entry<'a>>, query: &str) -> Vec<Entry<'a>> {
    let asked: Vec<BTreeSet<String>> = words(query)
        .into_iter()
        .filter(|word| !STOP.contains(&word.as_str()))
        .map(|word| {
            let more = SYNONYMS.iter().filter(|(from, _)| *from == word);
            let mut group: BTreeSet<String> = more
                .flat_map(|(_, to)| to.iter().map(|w| stem(w)))
                .collect();
            group.insert(word);
            group
        })
        .collect();
    let total = entries.len() as f64;
    let mut frequency: BTreeMap<&str, f64> = BTreeMap::new();
    for word in asked.iter().flatten() {
        let count = entries
            .iter()
            .filter(|e| e.name_words.contains(word) || e.text_words.contains(word))
            .count();
        frequency.insert(word, (1.0 + total / (1.0 + count as f64)).ln());
    }
    let exact = query.trim().to_lowercase();
    let score = |entry: &Entry| {
        let mut sum = if entry.name == exact { 100.0 } else { 0.0 };
        let mut covered = 0.0;
        for group in &asked {
            // One asked word scores once, by its best form.
            sum += group
                .iter()
                .map(|word| {
                    let weight = frequency[word.as_str()];
                    if entry.name_words.contains(word) {
                        3.0 * weight
                    } else if entry.text_words.contains(word) {
                        weight
                    } else {
                        0.0
                    }
                })
                .fold(0.0, f64::max);
        }
        if sum > 0.0 {
            // Prefer the tool whose name says little beyond what was asked.
            covered = entry
                .name_words
                .iter()
                .filter(|word| asked.iter().any(|group| group.contains(*word)))
                .count() as f64
                / entry.name_words.len().max(1) as f64;
        }
        sum * (1.0 + covered)
    };
    let mut scored: Vec<(f64, Entry)> = entries
        .into_iter()
        .map(|entry| (score(&entry), entry))
        .filter(|(score, _)| *score > 0.0)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.name.cmp(b.1.name)));
    scored.into_iter().map(|(_, entry)| entry).collect()
}

fn purpose(tool: &Value) -> String {
    let text = tool["description"].as_str().unwrap_or_default();
    let end = text.find(". ").map_or(text.len(), |at| at + 1);
    let mut short: String = text[..end].chars().take(200).collect();
    if short.len() < end {
        short.push('…');
    }
    short
}

fn describe(config: &Config, entry: &Entry) -> Value {
    let tool = entry.tool;
    let mut value = json!({
        "name": entry.name,
        "purpose": purpose(tool),
        "toolsets": toolsets::memberships(entry.name),
        "credential": toolsets::credential(entry.name),
        "changes_state": !is_read_only_tool(tool),
        "enabled": true,
    });
    if let Some(reason) = config.refusal(entry.name, tool) {
        value["enabled"] = json!(false);
        value["reason"] = json!(reason);
    }
    if let Some((_, choice)) = CHOICES.iter().find(|(name, _)| *name == entry.name) {
        value["choose"] = json!(choice);
    }
    value
}

fn overview(config: &Config, all: &[Value]) -> Value {
    let sets: Vec<Value> = TOOLSETS
        .iter()
        .map(|(set, about)| {
            let tools: Vec<&Value> = all
                .iter()
                .filter(|tool| toolsets::contains(set, tool["name"].as_str().unwrap_or("")))
                .collect();
            let enabled = tools
                .iter()
                .filter(|tool| {
                    config
                        .refusal(tool["name"].as_str().unwrap_or(""), tool)
                        .is_none()
                })
                .count();
            json!({"toolset": set, "about": about, "tools": tools.len(), "enabled": enabled})
        })
        .collect();
    json!({
        "toolsets": sets,
        "read_only_mode": config.is_read_only(),
        "next": "pass query or toolset to list tools; zero tools means that this credential is not configured"
    })
}

pub fn run(config: &Config, all: &[Value], args: &Value) -> Result<Value> {
    let query = args["query"].as_str().unwrap_or("").trim();
    if query.chars().count() > MAX_QUERY {
        bail!("query must be at most {MAX_QUERY} characters")
    }
    let toolset = args["toolset"].as_str();
    if let Some(set) = toolset
        && !TOOLSETS.iter().any(|(name, _)| *name == set)
    {
        bail!("unknown toolset; call {SEARCH} without arguments to list them")
    }
    if query.is_empty() && toolset.is_none() {
        return Ok(overview(config, all));
    }
    let limit = args["limit"].as_u64().unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        bail!("limit must be between 1 and {MAX_LIMIT}")
    }
    let entries: Vec<Entry> = all
        .iter()
        .filter_map(|tool| Some((tool["name"].as_str()?, tool)))
        .filter(|(name, tool)| {
            *name != SEARCH
                && toolset.is_none_or(|set| toolsets::contains(set, name))
                && (args["read_only"] != true || is_read_only_tool(tool))
        })
        .map(|(name, tool)| Entry {
            tool,
            name,
            name_words: words(name),
            text_words: words(tool["description"].as_str().unwrap_or("")),
        })
        .collect();
    let found = if query.is_empty() {
        entries
    } else {
        rank(entries, query)
    };
    let total = found.len();
    let tools: Vec<Value> = found
        .iter()
        .take(limit as usize)
        .map(|entry| describe(config, entry))
        .collect();
    Ok(json!({"tools": tools, "matched": total, "truncated": total > tools.len()}))
}
