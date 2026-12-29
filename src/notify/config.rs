//! `ASC_NOTIFY_*` settings, validated fail-closed. Errors never echo a value,
//! because any of them may hold a pasted webhook URL.
use super::{
    model::{DestinationKind, EventFilter, EventKind, Locale, NotifyEvent},
    rules::{CONFIG_PATH, StatusRules},
};
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fmt, path::Path, time::Duration};

const SLACK_URL: &str = "ASC_NOTIFY_SLACK_WEBHOOK_URL";
const DISCORD_URL: &str = "ASC_NOTIFY_DISCORD_WEBHOOK_URL";
const APP_IDS: &str = "ASC_NOTIFY_APP_IDS";
const ALLOWLIST: &str = "ASC_APP_ALLOWLIST";
const LOCALE: &str = "ASC_NOTIFY_LOCALE";
const EVENTS: &str = "ASC_NOTIFY_EVENTS";
const CUSTOM_EVENTS: &str = "ASC_NOTIFY_CUSTOM_EVENTS";
const INCLUDE_BODY: &str = "ASC_NOTIFY_INCLUDE_MESSAGE_BODY";
const POLL_INTERVAL: &str = "ASC_NOTIFY_POLL_INTERVAL_SECS";

const MAX_APP_ID_DIGITS: usize = 32;
const DEFAULT_POLL_SECS: u64 = 300;

#[derive(Clone)]
pub struct Destination {
    pub kind: DestinationKind,
    /// sha256("{kind}\0{url}") hex
    pub hash: String,
    url: url::Url,
}

impl Destination {
    fn new(kind: DestinationKind, url: url::Url) -> Self {
        let mut digest = Sha256::new();
        digest.update(kind.as_str().as_bytes());
        digest.update([0]);
        digest.update(url.as_str().as_bytes());
        Self {
            kind,
            hash: hex::encode(digest.finalize()),
            url,
        }
    }

    pub(crate) fn url(&self) -> &url::Url {
        &self.url
    }

    #[cfg(test)]
    pub(crate) fn for_test(kind: DestinationKind, url: &str) -> Self {
        Self::new(kind, url::Url::parse(url).expect("test webhook URL"))
    }
}

impl fmt::Debug for Destination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Destination")
            .field("kind", &self.kind)
            .field("hash", &self.hash)
            .field("url", &crate::output::redact::SECRET)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct NotifyConfig {
    pub destinations: Vec<Destination>,
    /// Empty means every visible app, only possible without `ASC_APP_ALLOWLIST`.
    pub app_ids: Vec<String>,
    pub locale: Locale,
    pub events: EventFilter,
    /// Status filters from the optional `ASC_NOTIFY_CONFIG_PATH` file.
    pub status_rules: StatusRules,
    pub include_message_body: bool,
    pub poll_interval: Duration,
}

impl NotifyConfig {
    pub fn from_env() -> Result<Option<Self>> {
        // Lossy on purpose: a non-UTF-8 value must fail validation, not vanish.
        Self::from_lookup(|name| {
            std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
        })
    }

    /// `Ok(None)` when no webhook URL is set, whatever else is.
    pub(crate) fn from_lookup(raw: impl Fn(&str) -> Option<String>) -> Result<Option<Self>> {
        let get = |name: &str| {
            raw(name)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let slack = get(SLACK_URL);
        let discord = get(DISCORD_URL);
        if slack.is_none() && discord.is_none() {
            return Ok(None);
        }
        // Registered before validation so a rejected URL is scrubbed too.
        for raw in slack.iter().chain(discord.iter()) {
            crate::output::redact::remember(raw);
        }
        let mut destinations = Vec::new();
        if let Some(raw) = slack {
            destinations.push(slack_destination(&raw)?);
        }
        if let Some(raw) = discord {
            destinations.push(discord_destination(&raw)?);
        }
        Ok(Some(Self {
            destinations,
            // Unfiltered: a blank allowlist is an error, not an unset one.
            app_ids: scope_app_ids(parse_app_ids(get(APP_IDS))?, raw(ALLOWLIST))?,
            locale: parse_locale(get(LOCALE))?,
            events: parse_events(get(EVENTS), get(CUSTOM_EVENTS))?,
            status_rules: load_status_rules(get(CONFIG_PATH))?,
            include_message_body: parse_include_body(get(INCLUDE_BODY))?,
            poll_interval: parse_poll_interval(get(POLL_INTERVAL))?,
        }))
    }

    /// A status rule for the event's domain replaces the event selection.
    pub fn allows_event(&self, bundle_id: Option<&str>, event: &NotifyEvent) -> bool {
        self.status_rules
            .allows_event(bundle_id, event)
            .unwrap_or_else(|| self.events.allows(event.kind()))
    }

    pub fn destination(&self, hash: &str) -> Option<&Destination> {
        self.destinations.iter().find(|d| d.hash == hash)
    }
}

fn is_token(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

// Both validators check the raw text: `Url` would silently normalise default
// ports, empty userinfo, dot segments and control characters.
fn slack_destination(raw: &str) -> Result<Destination> {
    let valid = raw
        .strip_prefix("https://hooks.slack.com/services/")
        .is_some_and(|path| {
            let segments: Vec<&str> = path.split('/').collect();
            segments.len() == 3 && segments.iter().all(|s| is_token(s))
        });
    if !valid {
        bail!("{SLACK_URL} must be https://hooks.slack.com/services/<a>/<b>/<c>");
    }
    destination(DestinationKind::Slack, raw, SLACK_URL)
}

fn discord_destination(raw: &str) -> Result<Destination> {
    let valid = raw
        .strip_prefix("https://discord.com/api/webhooks/")
        .or_else(|| raw.strip_prefix("https://discordapp.com/api/webhooks/"))
        .and_then(|path| path.split_once('/'))
        .is_some_and(|(id, token)| {
            !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) && is_token(token)
        });
    if !valid {
        bail!("{DISCORD_URL} must be https://discord.com/api/webhooks/<id>/<token>");
    }
    destination(DestinationKind::Discord, raw, DISCORD_URL)
}

fn destination(kind: DestinationKind, raw: &str, name: &str) -> Result<Destination> {
    let url = url::Url::parse(raw).with_context(|| format!("{name} is not a valid URL"))?;
    Ok(Destination::new(kind, url))
}

fn is_app_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_APP_ID_DIGITS && id.bytes().all(|b| b.is_ascii_digit())
}

fn parse_app_ids(value: Option<String>) -> Result<Vec<String>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let mut seen = BTreeSet::new();
    let mut ids = Vec::new();
    for id in value.split(',').map(str::trim) {
        if !is_app_id(id) {
            bail!("{APP_IDS} must be a comma-separated list of numeric app IDs");
        }
        if seen.insert(id) {
            ids.push(id.to_owned());
        }
    }
    if ids.len() > super::model::MAX_APPS {
        bail!("{APP_IDS} allows at most {} apps", super::model::MAX_APPS);
    }
    Ok(ids)
}

/// `ASC_APP_ALLOWLIST` is the default scope and `explicit` may only narrow it.
/// The list is read as tool discovery reads it: empty entries are skipped, but a
/// set list without any entry is rejected.
fn scope_app_ids(explicit: Vec<String>, allowlist: Option<String>) -> Result<Vec<String>> {
    let Some(allowlist) = allowlist else {
        return Ok(explicit);
    };
    let allowed: BTreeSet<&str> = allowlist
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .collect();
    if allowed.is_empty() || !allowed.iter().all(|id| is_app_id(id)) {
        bail!("{ALLOWLIST} must list numeric App Store Connect app IDs");
    }
    if !explicit.is_empty() {
        if !explicit.iter().all(|id| allowed.contains(id.as_str())) {
            bail!("{APP_IDS} must only list apps that are in {ALLOWLIST}");
        }
        return Ok(explicit);
    }
    if allowed.len() > super::model::MAX_APPS {
        bail!(
            "{ALLOWLIST} has more than {max} apps; set {APP_IDS} to at most {max} of them",
            max = super::model::MAX_APPS
        );
    }
    Ok(allowed.into_iter().map(str::to_owned).collect())
}

fn parse_locale(value: Option<String>) -> Result<Locale> {
    let Some(value) = value else {
        return Ok(Locale::En);
    };
    match value
        .split_once('-')
        .map_or(value.as_str(), |(lang, _)| lang)
    {
        "en" => Ok(Locale::En),
        "ja" => Ok(Locale::Ja),
        _ => bail!("{LOCALE} must be en, en-*, ja or ja-*"),
    }
}

fn parse_events(mode: Option<String>, custom: Option<String>) -> Result<EventFilter> {
    let mode = mode.unwrap_or_else(|| "important".to_owned());
    if mode != "custom" && custom.is_some() {
        bail!("{CUSTOM_EVENTS} is only allowed when {EVENTS}=custom");
    }
    match mode.as_str() {
        "important" => Ok(EventFilter::important()),
        "all" => Ok(EventFilter::all()),
        "custom" => {
            let custom = custom
                .with_context(|| format!("{CUSTOM_EVENTS} is required when {EVENTS}=custom"))?;
            custom
                .split(',')
                .map(|name| {
                    EventKind::parse(name.trim())
                        .with_context(|| format!("{CUSTOM_EVENTS} has an unknown event name"))
                })
                .collect::<Result<BTreeSet<_>>>()
                .map(EventFilter)
        }
        _ => bail!("{EVENTS} must be important, all or custom"),
    }
}

fn load_status_rules(path: Option<String>) -> Result<StatusRules> {
    path.map_or_else(
        || Ok(StatusRules::default()),
        |path| StatusRules::load(Path::new(&path)),
    )
}

fn parse_include_body(value: Option<String>) -> Result<bool> {
    match value.as_deref() {
        None | Some("false" | "0") => Ok(false),
        Some("true" | "1") => Ok(true),
        Some(_) => bail!("{INCLUDE_BODY} must be true, 1, false or 0"),
    }
}

fn parse_poll_interval(value: Option<String>) -> Result<Duration> {
    let seconds = match value {
        None => DEFAULT_POLL_SECS,
        Some(value) => value
            .parse::<u64>()
            .ok()
            .filter(|seconds| (60..=86_400).contains(seconds))
            .with_context(|| format!("{POLL_INTERVAL} must be an integer from 60 to 86400"))?,
    };
    Ok(Duration::from_secs(seconds))
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
