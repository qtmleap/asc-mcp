//! Shared types of the customer review history: what the sync engine hands to
//! the store, what queries accept and what they return. No SQL and no I/O.
//!
//! Timestamps are UTC with milliseconds (`YYYY-MM-DDTHH:MM:SS.fffZ`), so they
//! sort as text. Titles, bodies, nicknames and response texts are untrusted.
use serde::{Deserialize, Serialize};

pub const CURRENT_SCHEMA_VERSION: i32 = 1;
pub const SCHEMA_APP_ID: &str = "asc-mcp-customer-reviews";
pub const SYNC_KIND_CUSTOMER_REVIEWS: &str = "customer_reviews";
pub const MAX_LATE_RESPONSE_REFRESHES: usize = 25;
pub const SEARCH_QUERY_TIMEOUT_SECS: u64 = 5;

/// Stable codes that start the message of a store error, as `code: detail`.
/// Details never contain SQL, credentials, file contents or review text.
pub mod error_code {
    pub const TEST_DB_REQUIRED: &str = "review_history_test_db_required";
    pub const UNSAFE_PATH: &str = "review_history_unsafe_path";
    pub const UNSAFE_PARENT_DIR: &str = "review_history_unsafe_parent_dir";
    pub const UNSAFE_PERMISSIONS: &str = "review_history_unsafe_permissions";
    pub const DB_CORRUPT: &str = "review_history_db_corrupt";
    pub const DB_VERSION_UNSUPPORTED: &str = "review_history_db_version_unsupported";
    pub const DB_UNRECOGNIZED_SCHEMA: &str = "review_history_db_unrecognized_schema";
    pub const DB_PROFILE_MISMATCH: &str = "review_history_db_profile_mismatch";
    pub const DB_MIGRATION_REQUIRED: &str = "review_history_db_migration_required";
    pub const WAL_REQUIRED: &str = "review_history_wal_required";
    pub const APP_OWNERSHIP_CONFLICT: &str = "review_history_app_ownership_conflict";
    pub const QUERY_TIMEOUT: &str = "review_history_query_timeout";
}

// Sync input

/// What one fetched review says about its developer response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResponseUpdate {
    /// Apple links no response.
    Cleared,
    Present {
        id: String,
        body: Option<String>,
        state: Option<String>,
        last_modified: Option<String>,
    },
    /// Linked, but missing from `included`. Stored details of the same response
    /// are kept and no revision is recorded for them.
    LinkOnly { id: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IncomingReview {
    pub review_id: String,
    pub rating: i64,
    pub title: Option<String>,
    pub body: Option<String>,
    pub reviewer_nickname: Option<String>,
    pub territory: Option<String>,
    pub created_at: String,
    /// Apple sent no date, so `created_at` is the sync time. Such a value never
    /// moves the coverage bounds and never ends an incremental sync.
    pub created_at_is_fallback: bool,
    pub response: ResponseUpdate,
}

/// One `sync_state` row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SyncStateRow {
    pub app_id: String,
    pub kind: String,
    pub app_name: Option<String>,
    pub bundle_id: Option<String>,
    pub last_synced_at: Option<String>,
    pub last_full_sync_at: Option<String>,
    pub newest_created_at: Option<String>,
    pub covered_since: Option<String>,
    pub history_complete: bool,
    pub sync_generation: i64,
    pub total_synced: i64,
    pub last_error: Option<String>,
}

/// Claim on one app's sync. Only the newest generation may commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncLease {
    pub generation: i64,
    /// State before this claim; `None` when the app was never claimed.
    pub prior: Option<SyncStateRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppSyncCommit {
    pub app_id: String,
    pub claimed_generation: i64,
    pub app_name: Option<String>,
    pub bundle_id: Option<String>,
    /// Freshest first: the first occurrence of a review ID wins.
    pub reviews: Vec<IncomingReview>,
    /// Reviews that Apple answered with 404.
    pub explicitly_removed_ids: Vec<String>,
    pub synced_at: String,
    /// A full scan that reached the natural end of the listing. Only then may
    /// stored reviews missing from `reviews` be marked as removed.
    pub full_scan_completed: bool,
    pub hit_page_limit: bool,
    pub hit_deadline: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CommitOutcome {
    Committed(AppSyncStats),
    /// A newer sync of the same app has started; nothing was written.
    Superseded,
}

/// Counts cover active reviews of one app after the commit.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct AppSyncStats {
    pub new_reviews: usize,
    pub updated_reviews: usize,
    pub removed_reviews: usize,
    pub rating_changes: usize,
    pub total_stored: usize,
    pub unanswered_count: usize,
    pub pending_response_count: usize,
    pub avg_rating: Option<f64>,
    pub history_complete: bool,
}

// Stored rows

/// An active review. Removed reviews are never returned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StoredReview {
    pub review_id: String,
    pub app_id: String,
    pub app_name: Option<String>,
    pub bundle_id: Option<String>,
    pub rating: i64,
    pub title: Option<String>,
    pub body: Option<String>,
    pub reviewer_nickname: Option<String>,
    pub territory: Option<String>,
    pub created_at: String,
    pub response_id: Option<String>,
    pub response_body: Option<String>,
    pub response_state: Option<String>,
    pub response_last_modified: Option<String>,
    pub first_seen_at: String,
    pub last_synced_at: String,
    pub acknowledged_at: Option<String>,
    pub updated_at: String,
    /// Oldest first; `None` (and absent from JSON) unless requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revisions: Option<Vec<ReviewRevision>>,
}

/// The [`OutputMode::Compact`] form of a stored review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CompactReview {
    pub review_id: String,
    pub app_id: String,
    pub app_name: Option<String>,
    pub rating: i64,
    pub title: Option<String>,
    /// At most 200 characters of the body.
    pub body_preview: Option<String>,
    pub territory: Option<String>,
    pub created_at: String,
    /// No response exists, not even one pending publication.
    pub unanswered: bool,
    pub acknowledged: bool,
    pub response_state: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReviewRevision {
    pub id: i64,
    pub review_id: String,
    pub app_id: String,
    /// `rating_changed`, `review_edited`, `response_changed` or
    /// `review_and_response_changed`.
    pub change_kind: String,
    pub prev_rating: i64,
    pub new_rating: i64,
    pub prev_title: Option<String>,
    pub new_title: Option<String>,
    pub prev_body: Option<String>,
    pub new_body: Option<String>,
    pub prev_response_id: Option<String>,
    pub new_response_id: Option<String>,
    pub prev_response_body: Option<String>,
    pub new_response_body: Option<String>,
    pub prev_response_state: Option<String>,
    pub new_response_state: Option<String>,
    pub detected_at: String,
}

// Queries. `app_ids`/`app_id` is the caller's filter and `authorized_app_ids`
// the operator's allowlist; both apply. `None` does not restrict, while an
// empty list matches nothing.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputMode {
    #[default]
    Full,
    Compact,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxQuery {
    pub app_ids: Option<Vec<String>>,
    pub authorized_app_ids: Option<Vec<String>>,
    pub only_unacknowledged: bool,
    pub only_unanswered: bool,
    pub max_rating: Option<i64>,
    pub limit: usize,
    pub offset: usize,
    pub output_mode: OutputMode,
}

/// The defaults of `check_all_customer_reviews`.
impl Default for InboxQuery {
    fn default() -> Self {
        Self {
            app_ids: None,
            authorized_app_ids: None,
            only_unacknowledged: true,
            only_unanswered: false,
            max_rating: None,
            limit: 50,
            offset: 0,
            output_mode: OutputMode::Full,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct InboxResult {
    pub as_of: String,
    pub total_matching: usize,
    pub returned_count: usize,
    pub has_more: bool,
    /// Serialized [`StoredReview`] or [`CompactReview`], by output mode.
    pub reviews: Vec<serde_json::Value>,
    pub per_app_counts: Vec<AppInboxCount>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AppInboxCount {
    pub app_id: String,
    pub app_name: Option<String>,
    pub matching_count: usize,
    pub unacknowledged_count: usize,
    pub unanswered_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryQuery {
    pub app_id: Option<String>,
    pub authorized_app_ids: Option<Vec<String>>,
    pub search: Option<String>,
    pub min_rating: Option<i64>,
    pub max_rating: Option<i64>,
    pub territory: Option<String>,
    /// Inclusive bounds on `created_at`, already normalized.
    pub since: Option<String>,
    pub until: Option<String>,
    pub only_unacknowledged: bool,
    pub only_unanswered: bool,
    pub include_revisions: bool,
    pub limit: usize,
    pub offset: usize,
}

/// The defaults of `query_customer_review_history`.
impl Default for HistoryQuery {
    fn default() -> Self {
        Self {
            app_id: None,
            authorized_app_ids: None,
            search: None,
            min_rating: None,
            max_rating: None,
            territory: None,
            since: None,
            until: None,
            only_unacknowledged: false,
            only_unanswered: false,
            include_revisions: false,
            limit: 50,
            offset: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HistoryResult {
    pub as_of: String,
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    pub returned_count: usize,
    pub has_more: bool,
    pub reviews: Vec<StoredReview>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SummaryQuery {
    pub app_ids: Option<Vec<String>>,
    pub authorized_app_ids: Option<Vec<String>>,
    pub days: usize,
    pub recent_changes_limit: usize,
}

/// The defaults of `get_customer_review_summary`.
impl Default for SummaryQuery {
    fn default() -> Self {
        Self {
            app_ids: None,
            authorized_app_ids: None,
            days: 30,
            recent_changes_limit: 20,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SummaryResult {
    pub overall: OverallSummary,
    pub apps: Vec<AppSummary>,
    pub recent_rating_changes: Vec<RecentRatingChange>,
}

/// Number of active reviews per star rating.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct RatingDistribution {
    #[serde(rename = "1")]
    pub one: usize,
    #[serde(rename = "2")]
    pub two: usize,
    #[serde(rename = "3")]
    pub three: usize,
    #[serde(rename = "4")]
    pub four: usize,
    #[serde(rename = "5")]
    pub five: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct OverallSummary {
    pub app_count: usize,
    pub total_reviews: usize,
    pub unanswered_count: usize,
    pub pending_response_count: usize,
    pub unacknowledged_count: usize,
    pub avg_rating: Option<f64>,
    pub distribution: RatingDistribution,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AppSummary {
    pub app_id: String,
    pub app_name: Option<String>,
    pub bundle_id: Option<String>,
    pub total_reviews: usize,
    pub unanswered_count: usize,
    pub pending_response_count: usize,
    pub unacknowledged_count: usize,
    pub avg_rating: Option<f64>,
    pub distribution: RatingDistribution,
    pub last_synced_at: Option<String>,
    pub last_full_sync_at: Option<String>,
    pub history_complete: bool,
    pub last_error: Option<String>,
    /// Latest minus earliest average over complete snapshots in the window;
    /// `None` with fewer than two of them.
    pub rating_delta: Option<f64>,
    /// Oldest first.
    pub snapshots: Vec<RatingSnapshotPoint>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RatingSnapshotPoint {
    /// UTC day, `YYYY-MM-DD`.
    pub snapshot_date: String,
    pub total_reviews: usize,
    pub unanswered_count: usize,
    pub avg_rating: Option<f64>,
    pub history_complete: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RecentRatingChange {
    pub review_id: String,
    pub app_id: String,
    pub app_name: Option<String>,
    pub change_kind: String,
    pub prev_rating: i64,
    pub new_rating: i64,
    pub prev_title: Option<String>,
    pub new_title: Option<String>,
    pub detected_at: String,
}

// Acknowledgement

/// Reviews updated after `as_of` are reported instead of acknowledged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcknowledgeTarget {
    ByIds {
        app_id: Option<String>,
        authorized_app_ids: Option<Vec<String>>,
        review_ids: Vec<String>,
        as_of: Option<String>,
    },
    ByApp {
        app_id: String,
        authorized_app_ids: Option<Vec<String>>,
        /// Inclusive upper bound on `created_at`.
        before: String,
        as_of: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AcknowledgeResult {
    pub acknowledged_at: String,
    pub app_id: Option<String>,
    pub acknowledged_count: usize,
    pub already_acknowledged_count: usize,
    /// Unknown, removed or outside the authorized apps; never told apart.
    pub not_found_review_ids: Vec<String>,
    pub changed_since_read: Vec<String>,
}
