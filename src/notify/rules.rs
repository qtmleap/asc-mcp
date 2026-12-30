//! Optional `notifications.yaml` status filters, validated fail-closed. Errors
//! never echo file contents or the path, only positions and fixed section names.
use super::model::NotifyEvent;
use anyhow::{Result, anyhow, bail};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    io::Read,
    path::Path,
};

mod raw;

pub(super) const CONFIG_PATH: &str = "ASC_NOTIFY_CONFIG_PATH";

const MAX_CONFIG_BYTES: u64 = 64 * 1024;
const MAX_APP_ENTRIES: usize = 200;
const MAX_STATUSES: usize = 64;
const MAX_BUNDLE_ID_LEN: usize = 255;
const ANY: &str = "*";
const EXPIRED: &str = "EXPIRED";

/// Build processing, beta distribution and beta review states.
const TESTFLIGHT: [&str; 20] = [
    "NOT_APPLICABLE",
    "PROCESSING",
    "VALID",
    "FAILED",
    "INVALID",
    EXPIRED,
    "PROCESSING_EXCEPTION",
    "MISSING_EXPORT_COMPLIANCE",
    "IN_EXPORT_COMPLIANCE_REVIEW",
    "READY_FOR_BETA_SUBMISSION",
    "READY_FOR_BETA_TESTING",
    "IN_BETA_TESTING",
    "WAITING_FOR_REVIEW",
    "WAITING_FOR_BETA_REVIEW",
    "IN_REVIEW",
    "IN_BETA_REVIEW",
    "REJECTED",
    "BETA_REJECTED",
    "APPROVED",
    "BETA_APPROVED",
];

/// App Store version states, then the states only review submissions have.
const APP_STORE: [&str; 26] = [
    "PREPARE_FOR_SUBMISSION",
    "READY_FOR_REVIEW",
    "WAITING_FOR_REVIEW",
    "IN_REVIEW",
    "ACCEPTED",
    "PENDING_DEVELOPER_RELEASE",
    "PENDING_APPLE_RELEASE",
    "PENDING_CONTRACT",
    "PREORDER_READY_FOR_SALE",
    "REJECTED",
    "METADATA_REJECTED",
    "INVALID_BINARY",
    "DEVELOPER_REJECTED",
    "DEVELOPER_REMOVED_FROM_SALE",
    "REMOVED_FROM_SALE",
    "WAITING_FOR_EXPORT_COMPLIANCE",
    "REPLACED_WITH_NEW_VERSION",
    "NOT_APPLICABLE",
    "READY_FOR_SALE",
    "READY_FOR_DISTRIBUTION",
    "PROCESSING_FOR_APP_STORE",
    "PROCESSING_FOR_DISTRIBUTION",
    "UNRESOLVED_ISSUES",
    "CANCELING",
    "COMPLETING",
    "COMPLETE",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusDomain {
    TestFlight,
    AppStore,
}
impl StatusDomain {
    fn known(self) -> &'static [&'static str] {
        match self {
            Self::TestFlight => &TESTFLIGHT,
            Self::AppStore => &APP_STORE,
        }
    }

    /// One name per state that Apple reports under two names.
    pub(super) fn canonical(self, status: &str) -> &str {
        match (self, status) {
            (Self::TestFlight, "WAITING_FOR_REVIEW") => "WAITING_FOR_BETA_REVIEW",
            (Self::TestFlight, "IN_REVIEW") => "IN_BETA_REVIEW",
            (Self::TestFlight, "REJECTED") => "BETA_REJECTED",
            (Self::TestFlight, "APPROVED") => "BETA_APPROVED",
            (Self::AppStore, "READY_FOR_SALE") => "READY_FOR_DISTRIBUTION",
            (Self::AppStore, "PROCESSING_FOR_APP_STORE") => "PROCESSING_FOR_DISTRIBUTION",
            _ => status,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusRule {
    /// Every status, including expiry and states this version does not know.
    All,
    /// Canonical status names; an empty set mutes the domain.
    Only(BTreeSet<String>),
}
impl StatusRule {
    fn new(domain: StatusDomain, statuses: &[Option<&'static str>], section: &str) -> Result<Self> {
        if statuses.contains(&Some(ANY)) {
            if statuses.iter().any(|status| *status != Some(ANY)) {
                bail!("{CONFIG_PATH} file: {section} must not combine '*' with other statuses");
            }
            return Ok(Self::All);
        }
        let mut only = BTreeSet::new();
        for (index, status) in statuses.iter().enumerate() {
            let Some(status) = status.filter(|status| domain.known().contains(status)) else {
                bail!(
                    "{CONFIG_PATH} file: {section} entry {} is not a supported status",
                    index + 1
                );
            };
            only.insert(domain.canonical(status).to_owned());
        }
        Ok(Self::Only(only))
    }

    fn allows(&self, domain: StatusDomain, status: &str) -> bool {
        match self {
            Self::All => true,
            Self::Only(only) => only.contains(domain.canonical(status)),
        }
    }
}

/// `None` inherits: an app from the global rules, the global rules from the
/// `ASC_NOTIFY_EVENTS` selection.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DomainRules {
    pub testflight: Option<StatusRule>,
    pub app_store: Option<StatusRule>,
}
impl DomainRules {
    fn new(raw: Option<raw::Domains>, section: &str) -> Result<Self> {
        let raw = raw.unwrap_or_default();
        let rule = |domain, raw: Option<raw::Domain>, name: &str| {
            raw.and_then(|raw| raw.statuses)
                .map(|statuses| {
                    StatusRule::new(domain, &statuses.0, &format!("{section}.{name}.statuses"))
                })
                .transpose()
        };
        Ok(Self {
            testflight: rule(StatusDomain::TestFlight, raw.testflight, "testflight")?,
            app_store: rule(StatusDomain::AppStore, raw.app_store, "app_store")?,
        })
    }

    fn get(&self, domain: StatusDomain) -> Option<&StatusRule> {
        match domain {
            StatusDomain::TestFlight => self.testflight.as_ref(),
            StatusDomain::AppStore => self.app_store.as_ref(),
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StatusRules {
    pub global: DomainRules,
    /// Overrides by bundle ID.
    pub apps: BTreeMap<String, DomainRules>,
}

impl StatusRules {
    pub fn load(path: &Path) -> Result<Self> {
        let unreadable = || anyhow!("unable to read {CONFIG_PATH} file");
        let require_file = |meta: io::Result<fs::Metadata>| {
            if !meta.map_err(|_| unreadable())?.is_file() {
                bail!("{CONFIG_PATH} must name a regular file");
            }
            Ok(())
        };
        // Checked before opening too, because opening a FIFO would block.
        require_file(fs::metadata(path))?;
        let file = fs::File::open(path).map_err(|_| unreadable())?;
        require_file(file.metadata())?;
        let mut bytes = Vec::new();
        file.take(MAX_CONFIG_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| unreadable())?;
        if bytes.len() as u64 > MAX_CONFIG_BYTES {
            bail!("{CONFIG_PATH} file exceeds the size limit");
        }
        Self::parse_yaml(&bytes)
    }

    pub(crate) fn parse_yaml(bytes: &[u8]) -> Result<Self> {
        // An empty or comments-only file sets no rule.
        let raw = raw::parse(bytes)?.unwrap_or_default();
        let entries = raw.apps.unwrap_or_default().0;
        let mut apps = BTreeMap::new();
        for (index, (bundle_id, domains)) in entries.into_iter().enumerate() {
            let section = format!("apps entry {}", index + 1);
            let Some(bundle_id) = bundle_id else {
                bail!(
                    "{CONFIG_PATH} file: {section} must be a bundle ID of 1-{MAX_BUNDLE_ID_LEN} characters of A-Z a-z 0-9 . _ -"
                );
            };
            let rules = DomainRules::new(domains, &section)?;
            if apps.insert(bundle_id, rules).is_some() {
                bail!("{CONFIG_PATH} file: {section} repeats an earlier bundle ID");
            }
        }
        Ok(Self {
            global: DomainRules::new(raw.notifications, "notifications")?,
            apps,
        })
    }

    /// `Some` when a rule governs the event, `None` to use `ASC_NOTIFY_EVENTS`.
    pub(crate) fn allows_event(
        &self,
        bundle_id: Option<&str>,
        event: &NotifyEvent,
    ) -> Option<bool> {
        let (domain, status) = event_status(event)?;
        bundle_id
            .and_then(|id| self.apps.get(id))
            .and_then(|rules| rules.get(domain))
            .or_else(|| self.global.get(domain))
            .map(|rule| rule.allows(domain, status))
    }
}

/// `None` for events that do not report an Apple status.
fn event_status(event: &NotifyEvent) -> Option<(StatusDomain, &str)> {
    match event {
        NotifyEvent::BuildProcessing { expired: true, .. } => {
            Some((StatusDomain::TestFlight, EXPIRED))
        }
        NotifyEvent::BuildProcessing { to_state, .. }
        | NotifyEvent::BetaReview { to_state, .. }
        | NotifyEvent::BetaDistribution { to_state, .. } => {
            Some((StatusDomain::TestFlight, to_state.as_str()))
        }
        NotifyEvent::AppStoreVersion { to_state, .. }
        | NotifyEvent::ReviewSubmission { to_state, .. } => {
            Some((StatusDomain::AppStore, to_state.as_str()))
        }
        NotifyEvent::ReviewerMessage { .. }
        | NotifyEvent::ReviewerAuthRequired { .. }
        | NotifyEvent::CustomerReview { .. } => None,
    }
}

fn is_bundle_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_BUNDLE_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;
