//! Durable notifier state: per-app baselines, the auth latch and the delivery outbox live in one
//! private `notify-state.json`, so a detected change and its queued delivery commit together.
use super::model::{
    BuildSnap, DestinationKind, MAX_STATE_BYTES, NotifyEvent, SubmissionSnap, VersionSnap,
};
use crate::reviewer::{atomic_json, ensure_root, open_private_lock, private_read, state_root};
use anyhow::{Result, anyhow, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

pub const STATE_VERSION: u8 = 1;
pub const MAX_OUTBOX_ITEMS: usize = 200;
pub const MAX_BUILDS_PER_APP: usize = 100;

const STATE_FILE: &str = "notify-state.json";
const LOCK_FILE: &str = ".notify.lock";

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotifyState {
    /// `STATE_VERSION` once saved or loaded; `Default` leaves it 0.
    pub version: u8,
    #[serde(default)]
    pub apps: BTreeMap<String, AppState>,
    #[serde(default)]
    pub reviewer_auth: ReviewerAuthState,
    #[serde(default)]
    pub outbox: Vec<OutboxItem>,
    /// Destination hash to the Unix time until which its rate limit holds every delivery,
    /// including ones queued after the 429.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rate_limited_until: BTreeMap<String, i64>,
}

/// Each domain is `None` until its first complete read, which is recorded without notifying.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppState {
    pub name: Option<String>,
    pub bundle_id: Option<String>,
    pub versions: Option<BTreeMap<String, VersionSnap>>,
    pub submissions: Option<BTreeMap<String, SubmissionSnap>>,
    pub builds: Option<BuildDomainState>,
    pub reviewer_messages: Option<BTreeMap<String, MessageBaselineEntry>>,
    /// Missing in files written before customer reviews were polled.
    #[serde(default)]
    pub customer_reviews: Option<BTreeMap<String, CustomerReviewBaselineEntry>>,
    /// A read behind this baseline filled its window, so there may be older reviews that the
    /// baseline does not know. Stays set until the baseline is forgotten.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub customer_reviews_saturated: bool,
}
impl AppState {
    /// The next complete read then records the reviews silently again. Returns whether there was
    /// a baseline.
    pub(super) fn forget_customer_reviews(&mut self) -> bool {
        self.customer_reviews_saturated = false;
        self.customer_reviews.take().is_some()
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuildDomainState {
    /// Latest RFC 3339 `uploaded_date` seen. Untracked builds at or before it are historical.
    pub watermark: Option<String>,
    pub items: BTreeMap<String, BuildSnap>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageBaselineEntry {
    /// sha256 of the date, body and codes; the body itself is never stored here.
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerReviewBaselineEntry {
    pub rating: u8,
    /// sha256("{rating}\0{title}\0{body}") hex; the text itself is never stored here.
    pub fingerprint: String,
    /// Normalized UTC RFC 3339 `createdDate`, which orders eviction and marks how far back
    /// the known reviews reach.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_date: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewerAuthState {
    pub alerted: bool,
    pub alerted_generation: Option<String>,
    pub alerted_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutboxItem {
    pub delivery_id: String,
    pub dest_hash: String,
    pub dest_kind: DestinationKind,
    pub app_id: Option<String>,
    pub app_name: Option<String>,
    pub bundle_id: Option<String>,
    pub events: Vec<NotifyEvent>,
    pub created_at: i64,
    pub attempts: u32,
    pub next_attempt_at: i64,
}

pub(super) fn parse_date(value: Option<&str>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value?)
        .ok()
        .map(|date| date.to_utc())
}

/// Upload order. An undated build sorts newest: the watermark cannot recognize it, so evicting
/// one that is still listed would announce it again.
fn upload_order(build: &BuildSnap) -> DateTime<Utc> {
    parse_date(build.uploaded_date.as_deref()).unwrap_or(DateTime::<Utc>::MAX_UTC)
}

impl BuildDomainState {
    /// Evict resolved builds before unresolved ones, oldest upload first.
    pub(super) fn prune(&mut self) {
        let excess = self.items.len().saturating_sub(MAX_BUILDS_PER_APP);
        if excess == 0 {
            return;
        }
        let mut order: Vec<_> = self
            .items
            .values()
            .map(|build| (build.is_unresolved(), upload_order(build), build.id.clone()))
            .collect();
        order.sort();
        for (_, _, id) in order.into_iter().take(excess) {
            self.items.remove(&id);
        }
    }
}

/// Pretty-printed size, which is what `atomic_json` writes.
fn json_len(value: &impl Serialize) -> usize {
    struct Counter(usize);
    impl io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    match serde_json::to_writer_pretty(&mut counter, value) {
        Ok(()) => counter.0,
        Err(_) => usize::MAX,
    }
}

impl NotifyState {
    /// Tracked builds that may still change, newest first so a capped follow-up keeps the latest.
    pub fn unresolved_build_ids(&self) -> BTreeMap<String, Vec<String>> {
        let mut result = BTreeMap::new();
        for (app_id, app) in &self.apps {
            let Some(domain) = &app.builds else { continue };
            let mut builds: Vec<_> = domain
                .items
                .values()
                .filter(|build| build.is_unresolved())
                .collect();
            if builds.is_empty() {
                continue;
            }
            builds.sort_by_key(|build| std::cmp::Reverse(upload_order(build)));
            let ids = builds.into_iter().map(|build| build.id.clone()).collect();
            result.insert(app_id.clone(), ids);
        }
        result
    }

    /// Cap builds and outbox, then shed data until the file fits in `MAX_STATE_BYTES`.
    pub fn prune_to_bounds(&mut self) {
        self.prune_to(MAX_STATE_BYTES);
    }

    fn prune_to(&mut self, max_bytes: usize) {
        for domain in self.apps.values_mut().filter_map(|app| app.builds.as_mut()) {
            domain.prune();
        }
        let excess = self.outbox.len().saturating_sub(MAX_OUTBOX_ITEMS);
        self.outbox.drain(..excess);

        let mut total = json_len(self);
        if total <= max_bytes {
            return;
        }
        // Oldest deliveries go first, but only from an outbox that takes over half the budget.
        let mut kept = 0usize;
        let keep = self
            .outbox
            .iter()
            .rev()
            .take_while(|item| {
                kept = kept.saturating_add(json_len(item));
                kept <= max_bytes / 2
            })
            .count();
        self.outbox.drain(..self.outbox.len() - keep);
        total = json_len(self);
        // Forget whole baselines, largest first: a forgotten domain re-baselines silently, while a
        // partly evicted one would announce old items as new.
        while total > max_bytes && self.forget_largest_domain() {
            total = json_len(self);
        }
    }

    fn forget_largest_domain(&mut self) -> bool {
        let largest = self
            .apps
            .iter()
            .flat_map(|(id, app)| {
                [
                    app.versions.as_ref().map(json_len),
                    app.submissions.as_ref().map(json_len),
                    app.builds.as_ref().map(json_len),
                    app.reviewer_messages.as_ref().map(json_len),
                    app.customer_reviews.as_ref().map(json_len),
                ]
                .into_iter()
                .enumerate()
                .filter_map(move |(domain, size)| Some((size?, id, domain)))
            })
            .max()
            .map(|(_, id, domain)| (id.clone(), domain));
        let Some((id, domain)) = largest else {
            return false;
        };
        if let Some(app) = self.apps.get_mut(&id) {
            match domain {
                0 => app.versions = None,
                1 => app.submissions = None,
                2 => app.builds = None,
                3 => app.reviewer_messages = None,
                _ => {
                    app.forget_customer_reviews();
                }
            }
        }
        true
    }
}

/// Exclusive writer lock, held for a whole tick.
pub struct NotifyLock(fs::File);
impl Drop for NotifyLock {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

pub struct NotifyStore {
    root: PathBuf,
}

impl NotifyStore {
    pub fn default_root() -> Result<Self> {
        Ok(Self::new(state_root()?))
    }

    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn path(&self) -> PathBuf {
        self.root.join(STATE_FILE)
    }

    /// Non-blocking; `Ok(None)` means another process holds the lock.
    pub fn try_lock(&self) -> Result<Option<NotifyLock>> {
        ensure_root(&self.root)?;
        let file = open_private_lock(&self.root, LOCK_FILE)?;
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => Ok(Some(NotifyLock(file))),
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    || error.raw_os_error() == fs2::lock_contended_error().raw_os_error() =>
            {
                Ok(None)
            }
            Err(_) => bail!("notify_state_lock_unavailable"),
        }
    }

    /// A missing file is a fresh start. Anything unreadable is an error, never a silent reset,
    /// because a reset would discard queued deliveries.
    pub fn load(&self, _lock: &NotifyLock) -> Result<NotifyState> {
        let path = self.path();
        if is_missing(&path)? {
            return Ok(NotifyState {
                version: STATE_VERSION,
                ..NotifyState::default()
            });
        }
        let bytes = private_read(&path, MAX_STATE_BYTES)
            .map_err(|_| anyhow!("notify_state_unreadable: {STATE_FILE} must be a private file"))?;
        // Parse errors can quote file contents, so they are not passed on.
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| anyhow!("notify_state_invalid"))?;
        if value["version"] != STATE_VERSION {
            bail!("notify_state_version_unsupported");
        }
        serde_json::from_value(value).map_err(|_| anyhow!("notify_state_invalid"))
    }

    /// Prunes `state` in place to its bounds and replaces the file atomically.
    pub fn save(&self, _lock: &NotifyLock, state: &mut NotifyState) -> Result<()> {
        state.version = STATE_VERSION;
        state.prune_to_bounds();
        if json_len(state) > MAX_STATE_BYTES {
            bail!("notify_state_too_large");
        }
        atomic_json(&self.path(), &serde_json::to_value(&*state)?)
            .map_err(|_| anyhow!("notify_state_unwritable"))?;
        Ok(())
    }
}

fn is_missing(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(_) => bail!("notify_state_unreadable"),
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
