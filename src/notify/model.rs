//! Types shared by the notification modules, and the plain-text excerpt helper.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_STATE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_APPS: usize = 50;
pub const MAX_EXCERPT_CHARS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Locale {
    En,
    Ja,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DestinationKind {
    Slack,
    Discord,
}
impl DestinationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Slack => "slack",
            Self::Discord => "discord",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// Major or unknown App Store version state.
    AppStoreVersion,
    /// Routine App Store version state.
    AppStoreVersionMinor,
    /// `UNRESOLVED_ISSUES`.
    ReviewSubmissionIssue,
    /// Any other submission state. `COMPLETE` does not mean approved.
    ReviewSubmission,
    /// New or updated message from Apple.
    ReviewerMessage,
    /// Processing finished, failed, or reached an unknown state.
    BuildProcessed,
    /// Upload still processing.
    BuildActivity,
    /// Build expired. Only sent when a custom selection or a status rule names it.
    BuildExpired,
    /// External TestFlight review state change.
    BetaReview,
    /// TestFlight availability change for internal or external testers.
    BetaDistribution,
    /// The reviewer session needs a human login.
    ReviewerAuthRequired,
}
impl EventKind {
    /// Every kind that can be named, including those outside the `all` preset.
    const ALL: [Self; 11] = [
        Self::AppStoreVersion,
        Self::AppStoreVersionMinor,
        Self::ReviewSubmissionIssue,
        Self::ReviewSubmission,
        Self::ReviewerMessage,
        Self::BuildProcessed,
        Self::BuildActivity,
        Self::BuildExpired,
        Self::BetaReview,
        Self::BetaDistribution,
        Self::ReviewerAuthRequired,
    ];

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == s)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AppStoreVersion => "app_store_version",
            Self::AppStoreVersionMinor => "app_store_version_minor",
            Self::ReviewSubmissionIssue => "review_submission_issue",
            Self::ReviewSubmission => "review_submission",
            Self::ReviewerMessage => "reviewer_message",
            Self::BuildProcessed => "build_processed",
            Self::BuildActivity => "build_activity",
            Self::BuildExpired => "build_expired",
            Self::BetaReview => "beta_review",
            Self::BetaDistribution => "beta_distribution",
            Self::ReviewerAuthRequired => "reviewer_auth_required",
        }
    }

    pub fn is_important(self) -> bool {
        !matches!(
            self,
            Self::AppStoreVersionMinor
                | Self::ReviewSubmission
                | Self::BuildActivity
                | Self::BuildExpired
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventFilter(pub BTreeSet<EventKind>);
impl EventFilter {
    pub fn important() -> Self {
        Self(
            EventKind::ALL
                .into_iter()
                .filter(|kind| kind.is_important())
                .collect(),
        )
    }

    /// Every kind except build expiry, which has to be opted into by name.
    pub fn all() -> Self {
        Self(
            EventKind::ALL
                .into_iter()
                .filter(|kind| *kind != EventKind::BuildExpired)
                .collect(),
        )
    }

    pub fn allows(&self, kind: EventKind) -> bool {
        self.0.contains(&kind)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppMeta {
    pub id: String,
    pub name: Option<String>,
    pub bundle_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionSnap {
    pub id: String,
    pub platform: Option<String>,
    pub version_string: Option<String>,
    /// `appVersionState` if present, else `appStoreState`.
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmissionSnap {
    pub id: String,
    pub platform: Option<String>,
    pub state: String,
    pub version_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildSnap {
    pub id: String,
    pub version: String,
    pub marketing_version: Option<String>,
    pub platform: Option<String>,
    pub uploaded_date: Option<String>,
    pub processing_state: String,
    pub expired: bool,
    pub internal_build_state: Option<String>,
    pub external_build_state: Option<String>,
    pub beta_review_state: Option<String>,
}
impl BuildSnap {
    /// Apple is still expected to move this build on its own, so it stays
    /// tracked after it leaves the first page. States that wait for the
    /// developer are excluded: old builds can stay in them until they expire.
    pub fn is_unresolved(&self) -> bool {
        let pending = |state: &Option<String>| {
            matches!(
                state.as_deref(),
                Some(
                    "PROCESSING"
                        | "IN_EXPORT_COMPLIANCE_REVIEW"
                        | "WAITING_FOR_BETA_REVIEW"
                        | "IN_BETA_REVIEW"
                        | "BETA_APPROVED"
                )
            )
        };
        !self.expired
            && (self.processing_state == "PROCESSING"
                || pending(&self.internal_build_state)
                || pending(&self.external_build_state)
                || matches!(
                    self.beta_review_state.as_deref(),
                    Some("WAITING_FOR_REVIEW" | "IN_REVIEW")
                ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewerMessageSnap {
    pub id: String,
    pub thread_id: String,
    pub submission_id: String,
    pub created_date: Option<String>,
    /// Never persisted in the baseline.
    pub body_html: Option<String>,
    pub rejection_codes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NotifyEvent {
    AppStoreVersion {
        kind: EventKind,
        version_id: String,
        platform: Option<String>,
        version_string: Option<String>,
        from_state: Option<String>,
        to_state: String,
    },
    ReviewSubmission {
        kind: EventKind,
        submission_id: String,
        platform: Option<String>,
        version_id: Option<String>,
        from_state: Option<String>,
        to_state: String,
    },
    BuildProcessing {
        kind: EventKind,
        build_id: String,
        build_version: String,
        marketing_version: Option<String>,
        platform: Option<String>,
        from_state: Option<String>,
        to_state: String,
        expired: bool,
    },
    BetaReview {
        build_id: String,
        build_version: String,
        marketing_version: Option<String>,
        platform: Option<String>,
        from_state: Option<String>,
        to_state: String,
    },
    BetaDistribution {
        build_id: String,
        build_version: String,
        marketing_version: Option<String>,
        platform: Option<String>,
        /// `internal` or `external`.
        audience: String,
        from_state: Option<String>,
        to_state: String,
    },
    ReviewerMessage {
        message_id: String,
        thread_id: String,
        submission_id: String,
        created_date: Option<String>,
        rejection_codes: Vec<String>,
        /// Sanitized plain text, only while the operator allows disclosure.
        body_excerpt: Option<String>,
    },
    ReviewerAuthRequired {
        reason: Option<String>,
    },
}
impl NotifyEvent {
    pub fn kind(&self) -> EventKind {
        match self {
            // Events queued by older versions store expiry as `build_activity`.
            Self::BuildProcessing { expired: true, .. } => EventKind::BuildExpired,
            Self::AppStoreVersion { kind, .. }
            | Self::ReviewSubmission { kind, .. }
            | Self::BuildProcessing { kind, .. } => *kind,
            Self::BetaReview { .. } => EventKind::BetaReview,
            Self::BetaDistribution { .. } => EventKind::BetaDistribution,
            Self::ReviewerMessage { .. } => EventKind::ReviewerMessage,
            Self::ReviewerAuthRequired { .. } => EventKind::ReviewerAuthRequired,
        }
    }

    pub fn strip_body(&mut self) {
        if let Self::ReviewerMessage { body_excerpt, .. } = self {
            *body_excerpt = None;
        }
    }
}

/// `Some` means that the domain was read completely.
#[derive(Debug, Default)]
pub struct ApiAppPoll {
    pub versions: Option<Vec<VersionSnap>>,
    pub submissions: Option<Vec<SubmissionSnap>>,
    /// First page plus the follow-up for unresolved builds.
    pub builds: Option<Vec<BuildSnap>>,
}

#[derive(Debug, Default)]
pub struct ApiPollResult {
    pub apps: Vec<AppMeta>,
    pub per_app: BTreeMap<String, ApiAppPoll>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewerAuthOutcome {
    VerifiedOk,
    Transient,
    NeedsUser {
        generation: String,
        reason: Option<String>,
    },
}

#[derive(Debug)]
pub struct ReviewerPollResult {
    pub apps: Vec<AppMeta>,
    /// Complete Apple messages per app.
    pub messages: BTreeMap<String, Vec<ReviewerMessageSnap>>,
    /// Only filled when the public API is not configured.
    pub app_status: BTreeMap<String, (Vec<VersionSnap>, Vec<SubmissionSnap>)>,
    pub auth: ReviewerAuthOutcome,
}

#[derive(Debug, Default)]
pub struct PollBundle {
    pub api: Option<ApiPollResult>,
    pub reviewer: Option<ReviewerPollResult>,
}

/// Replace known secrets and signed URLs, as in every tool result.
pub(crate) fn scrub(text: String) -> String {
    let rendered = crate::output::render_error("", text, None);
    rendered["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// Untrusted HTML to one line of plain text, at most `max_chars` characters.
/// The result is not escaped for any markup.
pub(crate) fn html_to_plain_excerpt(html: &str, max_chars: usize) -> String {
    let text = super::plain_text::from_html(html);
    // Redact before cutting, so that no part of a secret survives at the end.
    let text = scrub(text);
    if text.chars().count() <= max_chars {
        return text;
    }
    let Some(keep) = max_chars.checked_sub(1) else {
        return String::new();
    };
    let mut cut: String = text.chars().take(keep).collect();
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    cut
}
