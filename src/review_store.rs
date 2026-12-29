//! Local SQLite history of customer reviews.
//!
//! Every operation opens its own short-lived connection on a blocking thread:
//! [`fs_guard`] checks the path, [`schema`] identifies or migrates the database
//! and [`queries`] runs in one transaction. Reads never create a database.
use crate::client::ApiClient;
use anyhow::{Result, anyhow, bail};
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use rusqlite::{Connection, TransactionBehavior};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Component, Path, PathBuf},
    time::Duration,
};

mod fs_guard;
pub mod models;
mod queries;
mod schema;
pub use models::*;

/// Operator override of the database path.
pub const ENV_DB_PATH: &str = "ASC_REVIEW_HISTORY_DB";
/// First SQLite release with the fix for the WAL-reset corruption bug, in the
/// format of [`rusqlite::version_number`].
pub const MIN_SQLITE_VERSION: i32 = 3_051_003;
/// Code of the error for an older SQLite library.
pub const UNSUPPORTED_SQLITE_VERSION: &str = "review_history_unsupported_sqlite_version";
/// Leading fingerprint characters that tell the default databases apart.
const PROFILE_KEY_LENGTH: usize = 16;
/// Length of `YYYY-MM-DDTHH:MM:SS.fffZ`. Other lengths would not sort as text.
const TIMESTAMP_LENGTH: usize = 24;

/// Refuses an SQLite library older than [`MIN_SQLITE_VERSION`]. The bundled one
/// passes; a build can still link another.
pub fn check_sqlite_version(version: i32) -> Result<()> {
    if version < MIN_SQLITE_VERSION {
        bail!(
            "{UNSUPPORTED_SQLITE_VERSION}: the review history needs SQLite 3.51.3 or newer, but {}.{}.{} is linked",
            version / 1_000_000,
            version / 1_000 % 1_000,
            version % 1_000
        )
    }
    Ok(())
}

/// Reads and checks [`ENV_DB_PATH`]: `None` when unset or empty, an error when
/// it is not an absolute, normalized file path.
pub fn validate_env_path() -> Result<Option<PathBuf>> {
    std::env::var_os(ENV_DB_PATH)
        .filter(|raw| !raw.is_empty())
        .map(|raw| fs_guard::validate_override(&raw))
        .transpose()
}

/// The database of one credential in the private state directory.
pub fn default_db_path(credential_fingerprint: &str) -> Result<PathBuf> {
    let key = credential_fingerprint
        .get(..PROFILE_KEY_LENGTH)
        .filter(|key| key.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| {
            anyhow!(
                "{}: the credential fingerprint is not a hash",
                error_code::UNSAFE_PATH
            )
        })?;
    // Relative state roots work for the reviewer session files, so also here.
    let mut root = crate::reviewer::state_root()?;
    if root.is_relative() {
        let current = std::env::current_dir().map_err(|_| {
            anyhow!(
                "{}: the relative state directory cannot be resolved",
                error_code::UNSAFE_PATH
            )
        })?;
        root = current.join(root);
    }
    let mut path = PathBuf::new();
    for component in root.components() {
        match component {
            Component::CurDir => (),
            Component::ParentDir => {
                path.pop();
            }
            component => path.push(component),
        }
    }
    path.push(format!("customer-reviews-{key}.sqlite3"));
    Ok(path)
}

/// The database for `client`: its own path, then [`ENV_DB_PATH`], then the
/// default. An offline test client must bring its own path, so that a test can
/// never open an operator's history.
pub fn resolve_db_path(client: &ApiClient) -> Result<PathBuf> {
    if let Some(path) = client.review_history_db() {
        return Ok(path.to_owned());
    }
    if client.is_offline_test() {
        bail!(
            "{}: offline test client must configure an isolated review_history_db path",
            error_code::TEST_DB_REQUIRED
        )
    }
    match validate_env_path()? {
        Some(path) => Ok(path),
        None => default_db_path(&client.review_history_fingerprint()),
    }
}

fn format_timestamp(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let time = DateTime::parse_from_rfc3339(raw).ok()?;
    Some(time.with_timezone(&Utc))
}

/// RFC 3339 to UTC with milliseconds.
pub fn normalize_timestamp(raw: &str) -> Result<String> {
    parse_timestamp(raw)
        .map(format_timestamp)
        // An offset can move the first and last representable days out of range.
        .filter(|normalized| normalized.len() == TIMESTAMP_LENGTH)
        .ok_or_else(|| anyhow!("invalid_timestamp: expected an RFC 3339 timestamp"))
}

/// Like [`normalize_timestamp`], and also accepts `YYYY-MM-DD` as the first or
/// last millisecond of that UTC day.
pub fn normalize_date_bound(raw: &str, end_of_day: bool) -> Result<String> {
    // Comparing the round trip refuses the loose forms that chrono parses.
    let is_date = NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .is_ok_and(|date| date.to_string() == raw && raw.len() == 10);
    if !is_date {
        return normalize_timestamp(raw).map_err(|_| {
            anyhow!("invalid_timestamp: expected an RFC 3339 timestamp or a YYYY-MM-DD date")
        });
    }
    let time = if end_of_day {
        "23:59:59.999"
    } else {
        "00:00:00.000"
    };
    Ok(format!("{raw}T{time}Z"))
}

/// `now`, or one millisecond after `prev` when the clock has not passed it.
pub fn next_monotonic_timestamp(now_rfc3339: &str, prev_rfc3339: Option<&str>) -> String {
    // Stored precision decides which of the two is later.
    let millis = |raw: &str| parse_timestamp(raw).map(|time| time.timestamp_millis());
    let now = millis(now_rfc3339);
    let after_prev = prev_rfc3339
        .and_then(millis)
        .and_then(|prev| prev.checked_add(1));
    now.max(after_prev)
        .and_then(DateTime::<Utc>::from_timestamp_millis)
        .map_or_else(|| now_rfc3339.to_owned(), format_timestamp)
}

/// Handle to one credential's database. Creating it opens nothing.
#[derive(Clone, Debug)]
pub struct ReviewHistoryStore {
    path: PathBuf,
    credential_fingerprint: String,
    search_timeout: Duration,
}

impl ReviewHistoryStore {
    pub fn from_path(path: PathBuf, credential_fingerprint: String) -> Self {
        Self {
            path,
            credential_fingerprint,
            search_timeout: Duration::from_secs(SEARCH_QUERY_TIMEOUT_SECS),
        }
    }

    pub fn with_search_timeout(mut self, timeout: Duration) -> Self {
        self.search_timeout = timeout;
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Runs `work` in one snapshot. `None` when there is no database yet.
    async fn read<T, F>(&self, work: F) -> Result<Option<T>>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
    {
        self.blocking(move |store| {
            let opened = schema::open_ro(&store.path, &store.credential_fingerprint)?;
            let Some(mut conn) = opened else {
                return Ok(None);
            };
            let snapshot = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
            work(&snapshot).map(Some)
        })
        .await
    }

    /// Runs `work` in one write transaction, which an error rolls back.
    async fn write<T, F>(&self, work: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
    {
        self.blocking(move |store| {
            let mut conn = schema::open_rw(&store.path, &store.credential_fingerprint)?;
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let value = work(&tx)?;
            tx.commit()?;
            Ok(value)
        })
        .await
    }

    /// The only way out for an error, so none can carry SQL or review text.
    async fn blocking<T, F>(&self, work: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Self) -> Result<T> + Send + 'static,
    {
        let store = self.clone();
        tokio::task::spawn_blocking(move || work(&store))
            .await
            .map_err(|_| anyhow!("review_history_db_error: the database task failed"))?
            .map_err(schema::public_error)
    }

    /// Keyed by app ID; apps that were never synced are absent.
    pub async fn get_sync_states(
        &self,
        app_ids: &[String],
    ) -> Result<BTreeMap<String, SyncStateRow>> {
        let app_ids = app_ids.to_vec();
        let states = self
            .read(move |conn| queries::sync_states(conn, &app_ids))
            .await?;
        Ok(states.unwrap_or_default())
    }

    /// Claims the next sync generation of an app.
    pub async fn begin_app_sync(
        &self,
        app_id: &str,
        app_name: Option<String>,
        bundle_id: Option<String>,
    ) -> Result<SyncLease> {
        let app_id = app_id.to_owned();
        self.write(move |conn| {
            queries::begin_sync(conn, &app_id, app_name.as_deref(), bundle_id.as_deref())
        })
        .await
    }

    /// Whether every review is already stored, active and identical.
    pub async fn has_unchanged_page(
        &self,
        app_id: &str,
        reviews: &[IncomingReview],
    ) -> Result<bool> {
        let app_id = app_id.to_owned();
        let mut reviews = reviews.to_vec();
        normalize_reviews(&mut reviews)?;
        let nothing_to_find = reviews.is_empty();
        let unchanged = self
            .read(move |conn| queries::has_unchanged_page(conn, &app_id, &reviews))
            .await?;
        Ok(unchanged.unwrap_or(nothing_to_find))
    }

    /// Stored reviews without a published response that appear in neither set,
    /// at most `limit`; the flag tells whether more exist.
    pub async fn find_stale_unanswered_review_ids(
        &self,
        app_id: &str,
        seen_in_unanswered: &HashSet<String>,
        already_fetched: &HashSet<String>,
        limit: usize,
    ) -> Result<(Vec<String>, bool)> {
        let app_id = app_id.to_owned();
        let seen = seen_in_unanswered.clone();
        let fetched = already_fetched.clone();
        let stale = self
            .read(move |conn| queries::stale_unanswered(conn, &app_id, &seen, &fetched, limit))
            .await?;
        Ok(stale.unwrap_or_default())
    }

    /// Writes one app's sync in a single transaction.
    pub async fn commit_app_sync(&self, mut commit: AppSyncCommit) -> Result<CommitOutcome> {
        commit.synced_at = normalize_timestamp(&commit.synced_at)?;
        normalize_reviews(&mut commit.reviews)?;
        self.write(move |conn| queries::commit_sync(conn, &commit))
            .await
    }

    /// `false` when a newer sync has started and nothing was written.
    pub async fn record_app_sync_error(
        &self,
        app_id: &str,
        claimed_generation: i64,
        app_name: Option<String>,
        bundle_id: Option<String>,
        error_message: &str,
    ) -> Result<bool> {
        let app_id = app_id.to_owned();
        let message = error_message.to_owned();
        self.write(move |conn| {
            queries::record_sync_error(
                conn,
                &app_id,
                claimed_generation,
                app_name.as_deref(),
                bundle_id.as_deref(),
                &message,
            )
        })
        .await
    }

    pub async fn query_inbox(&self, query: InboxQuery) -> Result<InboxResult> {
        let inbox = self.read(move |conn| queries::inbox(conn, &query)).await?;
        Ok(inbox.unwrap_or_else(queries::empty_inbox))
    }

    pub async fn query_history(&self, query: HistoryQuery) -> Result<HistoryResult> {
        let empty = queries::empty_history(&query);
        let timeout = self.search_timeout;
        let history = self
            .read(move |conn| queries::history(conn, &query, timeout))
            .await?;
        Ok(history.unwrap_or(empty))
    }

    pub async fn get_summary(&self, query: SummaryQuery) -> Result<SummaryResult> {
        let summary = self
            .read(move |conn| queries::summary(conn, &query))
            .await?;
        Ok(summary.unwrap_or_default())
    }

    pub async fn acknowledge(
        &self,
        mut target: AcknowledgeTarget,
        acknowledged_at: String,
    ) -> Result<AcknowledgeResult> {
        let acknowledged_at = normalize_timestamp(&acknowledged_at)?;
        match &mut target {
            AcknowledgeTarget::ByIds { as_of, .. } => {
                if let Some(as_of) = as_of {
                    *as_of = normalize_timestamp(as_of)?;
                }
            }
            AcknowledgeTarget::ByApp { before, as_of, .. } => {
                *before = normalize_timestamp(before)?;
                *as_of = normalize_timestamp(as_of)?;
            }
        }
        self.write(move |conn| queries::acknowledge(conn, &target, &acknowledged_at))
            .await
    }
}

/// Mixed precisions would not sort as text.
fn normalize_reviews(reviews: &mut [IncomingReview]) -> Result<()> {
    for review in reviews {
        review.created_at = normalize_timestamp(&review.created_at)?;
    }
    Ok(())
}
