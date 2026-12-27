//! Operator settings that restrict the tool surface. Malformed settings stop
//! startup: ignoring one would leave tools enabled that the operator meant to
//! switch off.
use super::toolsets;
use anyhow::{Result, bail};
use serde_json::Value;
use std::{collections::BTreeSet, env::VarError};

pub const READ_ONLY: &str = "ASC_READ_ONLY";
pub const TOOLSETS: &str = "ASC_TOOLSETS";
pub const ALLOW: &str = "ASC_TOOLS_ALLOW";
pub const DENY: &str = "ASC_TOOLS_DENY";
pub const APPS: &str = "ASC_APP_ALLOWLIST";

/// `Default` is unrestricted: every tool is visible and callable.
#[derive(Clone, Debug, Default)]
pub struct Config {
    /// Any setting is present; adds `search_tools`.
    configured: bool,
    read_only: bool,
    toolsets: Option<BTreeSet<String>>,
    allow: Option<BTreeSet<String>>,
    deny: BTreeSet<String>,
    apps: Option<BTreeSet<String>>,
}

fn list(name: &str, value: &str) -> Result<BTreeSet<String>> {
    let items: BTreeSet<String> = value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect();
    if items.is_empty() {
        bail!("{name} is set but empty; unset it or list at least one entry")
    }
    Ok(items)
}

fn shown(value: &str) -> String {
    value.chars().take(64).collect()
}

/// Tool names and toolset names, as accepted by the allow and deny lists.
fn entries(name: &str, value: &str) -> Result<BTreeSet<String>> {
    let items = list(name, value)?;
    for item in &items {
        if !toolsets::is_toolset(item) && !toolsets::is_known(item) {
            bail!(
                "{name}: {:?} is neither a tool nor a toolset of this version",
                shown(item)
            )
        }
    }
    Ok(items)
}

fn matches(entries: &BTreeSet<String>, tool: &str) -> bool {
    entries
        .iter()
        .any(|entry| entry == tool || toolsets::contains(entry, tool))
}

pub fn is_read_only_tool(tool: &Value) -> bool {
    tool["annotations"]["readOnlyHint"] == true
        && !tool["name"].as_str().is_some_and(toolsets::is_always_write)
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|name| match std::env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(VarError::NotPresent) => Ok(None),
            Err(VarError::NotUnicode(_)) => bail!("{name} is not valid UTF-8"),
        })
    }

    pub(super) fn from_lookup(get: impl Fn(&str) -> Result<Option<String>>) -> Result<Self> {
        let mut config = Self::default();
        if let Some(value) = get(READ_ONLY)? {
            config.configured = true;
            config.read_only = match value.trim() {
                "true" | "1" => true,
                "false" | "0" => false,
                _ => bail!("{READ_ONLY} must be true or false"),
            };
        }
        if let Some(value) = get(TOOLSETS)? {
            let sets = list(TOOLSETS, &value)?;
            if let Some(unknown) = sets.iter().find(|set| !toolsets::is_toolset(set)) {
                let known: Vec<&str> = toolsets::TOOLSETS.iter().map(|(name, _)| *name).collect();
                bail!(
                    "{TOOLSETS}: unknown toolset {:?}; use all, default or {}",
                    shown(unknown),
                    known.join(", ")
                )
            }
            config.configured = true;
            config.toolsets = Some(sets);
        }
        if let Some(value) = get(ALLOW)? {
            config.configured = true;
            config.allow = Some(entries(ALLOW, &value)?);
        }
        if let Some(value) = get(DENY)? {
            config.configured = true;
            config.deny = entries(DENY, &value)?;
        }
        if let Some(value) = get(APPS)? {
            let apps = list(APPS, &value)?;
            if apps
                .iter()
                .any(|id| id.len() > 32 || !id.bytes().all(|b| b.is_ascii_digit()))
            {
                bail!("{APPS} must list numeric App Store Connect app IDs")
            }
            config.configured = true;
            config.apps = Some(apps);
        }
        Ok(config)
    }

    pub fn is_configured(&self) -> bool {
        self.configured
    }
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }
    pub fn apps(&self) -> Option<&BTreeSet<String>> {
        self.apps.as_ref()
    }
    pub fn toolsets(&self) -> Option<&BTreeSet<String>> {
        self.toolsets.as_ref()
    }

    /// Why a tool is switched off; `None` when it is available. The deny list
    /// wins, then read-only mode, then the enabled toolsets and allow list.
    pub fn refusal(&self, name: &str, tool: &Value) -> Option<String> {
        if matches(&self.deny, name) {
            return Some(format!(
                "{name} is disabled: the operator denied it with {DENY}"
            ));
        }
        if self.read_only && !is_read_only_tool(tool) {
            return Some(format!(
                "{name} is disabled: the server is in read-only mode ({READ_ONLY}) and this tool changes state"
            ));
        }
        // Discovery itself stays reachable unless it is denied by name.
        if name == toolsets::SEARCH || (self.toolsets.is_none() && self.allow.is_none()) {
            return None;
        }
        let enabled = [&self.toolsets, &self.allow]
            .into_iter()
            .flatten()
            .any(|entries| matches(entries, name));
        (!enabled).then(|| {
            let sets = toolsets::memberships(name);
            format!(
                "{name} is disabled: it belongs to toolset {}. The operator can enable it by adding {} to {TOOLSETS} or {name} to {ALLOW}, then restarting the server",
                sets.join(" and "),
                sets[0]
            )
        })
    }
}
