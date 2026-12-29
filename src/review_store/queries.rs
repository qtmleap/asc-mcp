//! Statements over one open connection. The caller owns the transaction, so
//! every function sees, or changes, a single consistent state.
//!
//! `updated_at` is a logical clock. Each commit that changes anything a read
//! returns about a review itself, whether or not it is worth a revision, stamps it
//! later than everything stored before, whichever sync finished first, and a
//! read returns the clock of its snapshot as `as_of`. A review with
//! `updated_at <= as_of` was therefore visible, unchanged, to that read.
use super::{error_code, models::*, next_monotonic_timestamp};
use anyhow::{Result, anyhow};
use chrono::{Days, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter, types::Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    time::{Duration, Instant},
};

/// `db_meta` key of the logical clock.
const CHANGE_CLOCK: &str = "change_clock";
/// `as_of` of a store in which no review was ever visible.
const CLOCK_START: &str = "1970-01-01T00:00:00.000Z";
const MAX_SEARCH_CHARS: usize = 300;
const MAX_SEARCH_TOKENS: usize = 16;
const MAX_ERROR_CHARS: usize = 500;
const PREVIEW_CHARS: usize = 200;
/// SQLite instructions between two looks at the clock.
const PROGRESS_STEPS: i32 = 10_000;

fn change_clock(conn: &Connection) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT value FROM db_meta WHERE key = ?1",
            params![CHANGE_CLOCK],
            |row| row.get(0),
        )
        .optional()?)
}

fn as_of(conn: &Connection) -> Result<String> {
    Ok(change_clock(conn)?.unwrap_or_else(|| CLOCK_START.to_owned()))
}

fn count(value: i64) -> usize {
    usize::try_from(value).unwrap_or_default()
}

fn integer(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn round_4dp(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

// Filters

/// Conjunction of SQL conditions with their parameters, in order.
struct Filter {
    sql: String,
    params: Vec<Value>,
}

impl Filter {
    fn new(condition: &str) -> Self {
        Self {
            sql: condition.to_owned(),
            params: Vec::new(),
        }
    }

    fn and(&mut self, condition: &str, params: impl IntoIterator<Item = Value>) {
        self.sql.push_str(" AND ");
        self.sql.push_str(condition);
        self.params.extend(params);
    }

    /// Restricts `column` to the apps of [`scope`].
    fn scope(&mut self, column: &str, scope: Option<&[String]>) {
        match scope {
            None => (),
            Some([]) => self.and("0", []),
            Some([app_id]) => self.and(&format!("{column} = ?"), [Value::from(app_id.clone())]),
            Some(app_ids) => self.and(
                &format!("{column} IN (SELECT value FROM json_each(?))"),
                [Value::from(serde_json::json!(app_ids).to_string())],
            ),
        }
    }
}

/// Apps that the caller asked for and the operator allows; `None` is all.
fn scope(requested: Option<&[String]>, authorized: Option<&[String]>) -> Option<Vec<String>> {
    match (requested, authorized) {
        (None, None) => None,
        (Some(only), None) | (None, Some(only)) => Some(only.to_vec()),
        (Some(requested), Some(authorized)) => Some(
            requested
                .iter()
                .filter(|app_id| authorized.contains(app_id))
                .cloned()
                .collect(),
        ),
    }
}

/// Characters of scripts that put spaces between words, where the tokenizer of
/// the full-text index and the reader agree on what a word is.
fn is_space_delimited_fts_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '\u{00C0}'..='\u{024F}'
                | '\u{0370}'..='\u{03FF}'
                | '\u{0400}'..='\u{052F}'
                | '\u{0590}'..='\u{05FF}'
                | '\u{0600}'..='\u{06FF}'
                | '\u{1E00}'..='\u{1EFF}'
        )
}

/// Every token must match. Text that the index cannot tokenize into words is
/// searched as a substring instead.
fn add_search(filter: &mut Filter, search: &str) {
    let text: String = search
        .chars()
        .filter(|c| *c != '\0')
        .take(MAX_SEARCH_CHARS)
        .collect();
    let tokens: Vec<&str> = text.split_whitespace().take(MAX_SEARCH_TOKENS).collect();
    if tokens.is_empty() {
        return;
    }
    let indexed = tokens.iter().all(|token| {
        token.chars().any(char::is_alphanumeric)
            && token
                .chars()
                .all(|c| c.is_ascii_punctuation() || is_space_delimited_fts_char(c))
    });
    if indexed {
        // Inside double quotes no FTS5 operator has a meaning.
        let phrases: Vec<String> = tokens
            .iter()
            .map(|token| {
                let prefix = if token.chars().all(char::is_alphanumeric) {
                    "*"
                } else {
                    ""
                };
                format!("\"{}\"{prefix}", token.replace('"', "\"\""))
            })
            .collect();
        filter.and(
            "r.id IN (SELECT rowid FROM customer_reviews_fts WHERE customer_reviews_fts MATCH ?)",
            [Value::from(phrases.join(" "))],
        );
        return;
    }
    for token in tokens {
        let escaped = token
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = Value::from(format!("%{escaped}%"));
        filter.and(
            r"(r.title LIKE ? ESCAPE '\' OR r.body LIKE ? ESCAPE '\'
               OR r.reviewer_nickname LIKE ? ESCAPE '\' OR r.response_body LIKE ? ESCAPE '\')",
            std::iter::repeat_n(pattern, 4),
        );
    }
}

// Sync state

const STATE_COLUMNS: &str = "app_id, kind, app_name, bundle_id, last_synced_at, \
    last_full_sync_at, newest_created_at, covered_since, history_complete, sync_generation, \
    total_synced, last_error";

fn state_row(row: &Row<'_>) -> rusqlite::Result<SyncStateRow> {
    Ok(SyncStateRow {
        app_id: row.get(0)?,
        kind: row.get(1)?,
        app_name: row.get(2)?,
        bundle_id: row.get(3)?,
        last_synced_at: row.get(4)?,
        last_full_sync_at: row.get(5)?,
        newest_created_at: row.get(6)?,
        covered_since: row.get(7)?,
        history_complete: row.get(8)?,
        sync_generation: row.get(9)?,
        total_synced: row.get(10)?,
        last_error: row.get(11)?,
    })
}

fn states_in(
    conn: &Connection,
    scope: Option<&[String]>,
) -> Result<BTreeMap<String, SyncStateRow>> {
    let mut filter = Filter::new("kind = ?");
    filter
        .params
        .push(SYNC_KIND_CUSTOMER_REVIEWS.to_owned().into());
    filter.scope("app_id", scope);
    let mut statement = conn.prepare(&format!(
        "SELECT {STATE_COLUMNS} FROM sync_state WHERE {}",
        filter.sql
    ))?;
    let rows = statement.query_map(params_from_iter(&filter.params), state_row)?;
    let mut states = BTreeMap::new();
    for state in rows {
        let state = state?;
        states.insert(state.app_id.clone(), state);
    }
    Ok(states)
}

pub(super) fn sync_states(
    conn: &Connection,
    app_ids: &[String],
) -> Result<BTreeMap<String, SyncStateRow>> {
    states_in(conn, Some(app_ids))
}

fn sync_state(conn: &Connection, app_id: &str) -> Result<Option<SyncStateRow>> {
    Ok(states_in(conn, Some(&[app_id.to_owned()]))?.remove(app_id))
}

pub(super) fn begin_sync(
    conn: &Connection,
    app_id: &str,
    app_name: Option<&str>,
    bundle_id: Option<&str>,
) -> Result<SyncLease> {
    let prior = sync_state(conn, app_id)?;
    let generation = prior.as_ref().map_or(0, |state| state.sync_generation) + 1;
    conn.execute(
        "INSERT INTO sync_state (app_id, kind, app_name, bundle_id, sync_generation)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (app_id, kind) DO UPDATE SET
             app_name = COALESCE(excluded.app_name, sync_state.app_name),
             bundle_id = COALESCE(excluded.bundle_id, sync_state.bundle_id),
             sync_generation = excluded.sync_generation",
        params![
            app_id,
            SYNC_KIND_CUSTOMER_REVIEWS,
            app_name,
            bundle_id,
            generation
        ],
    )?;
    Ok(SyncLease { generation, prior })
}

pub(super) fn record_sync_error(
    conn: &Connection,
    app_id: &str,
    claimed_generation: i64,
    app_name: Option<&str>,
    bundle_id: Option<&str>,
    message: &str,
) -> Result<bool> {
    let message: String = message.chars().take(MAX_ERROR_CHARS).collect();
    let changed = conn.execute(
        "UPDATE sync_state SET
             app_name = COALESCE(?4, app_name),
             bundle_id = COALESCE(?5, bundle_id),
             last_error = ?6
         WHERE app_id = ?1 AND kind = ?2 AND sync_generation = ?3",
        params![
            app_id,
            SYNC_KIND_CUSTOMER_REVIEWS,
            claimed_generation,
            app_name,
            bundle_id,
            message
        ],
    )?;
    Ok(changed > 0)
}

// Sync of reviews

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Response {
    id: Option<String>,
    body: Option<String>,
    state: Option<String>,
    last_modified: Option<String>,
}

impl Response {
    fn resolve(update: &ResponseUpdate, stored: Option<&Self>) -> Self {
        match update {
            ResponseUpdate::Cleared => Self::default(),
            ResponseUpdate::Present {
                id,
                body,
                state,
                last_modified,
            } => Self {
                id: Some(id.clone()),
                body: body.clone(),
                state: state.clone(),
                last_modified: last_modified.clone(),
            },
            ResponseUpdate::LinkOnly { id } => stored
                .filter(|stored| stored.id.as_ref() == Some(id))
                .cloned()
                .unwrap_or_else(|| Self {
                    id: Some(id.clone()),
                    ..Self::default()
                }),
        }
    }

    /// Whether the difference is worth a revision.
    fn differs(&self, other: &Self) -> bool {
        self.id != other.id || self.body != other.body || self.state != other.state
    }
}

/// The stored form of a review that a sync compares against.
struct Existing {
    app_id: String,
    rating: i64,
    title: Option<String>,
    body: Option<String>,
    reviewer_nickname: Option<String>,
    territory: Option<String>,
    created_at: String,
    response: Response,
    acknowledged_at: Option<String>,
    removed: bool,
    updated_at: String,
}

fn existing(conn: &Connection, review_id: &str) -> Result<Option<Existing>> {
    let mut statement = conn.prepare_cached(
        "SELECT app_id, rating, title, body, reviewer_nickname, territory, created_at,
                response_id, response_body, response_state, response_last_modified,
                acknowledged_at, removed_at IS NOT NULL, updated_at
         FROM customer_reviews WHERE review_id = ?1",
    )?;
    Ok(statement
        .query_row(params![review_id], |row| {
            Ok(Existing {
                app_id: row.get(0)?,
                rating: row.get(1)?,
                title: row.get(2)?,
                body: row.get(3)?,
                reviewer_nickname: row.get(4)?,
                territory: row.get(5)?,
                created_at: row.get(6)?,
                response: Response {
                    id: row.get(7)?,
                    body: row.get(8)?,
                    state: row.get(9)?,
                    last_modified: row.get(10)?,
                },
                acknowledged_at: row.get(11)?,
                removed: row.get(12)?,
                updated_at: row.get(13)?,
            })
        })
        .optional()?)
}

pub(super) fn has_unchanged_page(
    conn: &Connection,
    app_id: &str,
    reviews: &[IncomingReview],
) -> Result<bool> {
    for review in reviews {
        let Some(stored) = existing(conn, &review.review_id)? else {
            return Ok(false);
        };
        let same = stored.app_id == app_id
            && !stored.removed
            && stored.rating == review.rating
            && stored.title == review.title
            && stored.body == review.body
            && stored.reviewer_nickname == review.reviewer_nickname
            && stored.territory == review.territory
            && (review.created_at_is_fallback || stored.created_at == review.created_at)
            && stored.response == Response::resolve(&review.response, Some(&stored.response));
        if !same {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn stale_unanswered(
    conn: &Connection,
    app_id: &str,
    seen_in_unanswered: &HashSet<String>,
    already_fetched: &HashSet<String>,
    limit: usize,
) -> Result<(Vec<String>, bool)> {
    // `IS NOT` also matches the unknown state of a response that was only linked.
    // Longest unchecked first, so that a capped refresh rotates over them all.
    let mut statement = conn.prepare(
        "SELECT review_id FROM customer_reviews
         WHERE app_id = ?1 AND removed_at IS NULL
           AND (response_id IS NULL OR response_state IS NOT 'PUBLISHED')
         ORDER BY last_synced_at, created_at DESC, review_id",
    )?;
    let mut rows = statement.query(params![app_id])?;
    let mut stale = Vec::new();
    while let Some(row) = rows.next()? {
        let review_id: String = row.get(0)?;
        if seen_in_unanswered.contains(&review_id) || already_fetched.contains(&review_id) {
            continue;
        }
        if stale.len() == limit {
            return Ok((stale, true));
        }
        stale.push(review_id);
    }
    Ok((stale, false))
}

pub(super) fn commit_sync(conn: &Connection, commit: &AppSyncCommit) -> Result<CommitOutcome> {
    let prior = match sync_state(conn, &commit.app_id)? {
        Some(state) if state.sync_generation == commit.claimed_generation => state,
        _ => return Ok(CommitOutcome::Superseded),
    };
    let stamp = next_monotonic_timestamp(&commit.synced_at, change_clock(conn)?.as_deref());
    let mut stats = AppSyncStats::default();
    let mut seen = HashSet::new();
    for review in &commit.reviews {
        if seen.insert(review.review_id.as_str()) {
            store_review(conn, commit, review, &stamp, &mut stats)?;
        }
    }
    let full_scan = commit.full_scan_completed && !commit.hit_page_limit && !commit.hit_deadline;
    remove_reviews(conn, commit, full_scan.then_some(&seen), &stamp, &mut stats)?;
    rename_app(conn, commit)?;
    if stats.new_reviews + stats.updated_reviews + stats.removed_reviews > 0 {
        conn.execute(
            "INSERT INTO db_meta (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![CHANGE_CLOCK, stamp],
        )?;
    }

    let totals = totals_by_app(conn, Some(std::slice::from_ref(&commit.app_id)))?
        .remove(&commit.app_id)
        .unwrap_or_default();
    stats.total_stored = totals.total();
    stats.unanswered_count = totals.unanswered;
    stats.pending_response_count = totals.pending;
    stats.avg_rating = totals.average().map(round_4dp);
    stats.history_complete =
        full_scan || (prior.history_complete && !commit.hit_page_limit && !commit.hit_deadline);
    save_snapshot(conn, commit, &totals, stats.history_complete)?;
    save_sync_state(conn, commit, &prior, &stats, full_scan)?;
    Ok(CommitOutcome::Committed(stats))
}

fn store_review(
    conn: &Connection,
    commit: &AppSyncCommit,
    review: &IncomingReview,
    stamp: &str,
    stats: &mut AppSyncStats,
) -> Result<()> {
    let old = existing(conn, &review.review_id)?;
    if old.as_ref().is_some_and(|old| old.app_id != commit.app_id) {
        return Err(ownership_conflict());
    }
    let response = Response::resolve(&review.response, old.as_ref().map(|old| &old.response));
    let mut created_at = review.created_at.as_str();
    let mut acknowledged_at = None;
    let mut updated_at = stamp;
    let mut change_kind = None;
    match &old {
        None => stats.new_reviews += 1,
        Some(old) => {
            let rating_changed = old.rating != review.rating;
            let customer_changed =
                rating_changed || old.title != review.title || old.body != review.body;
            let response_changed = old.response.differs(&response);
            change_kind = match (customer_changed, response_changed) {
                (true, true) => Some("review_and_response_changed"),
                (true, false) if rating_changed => Some("rating_changed"),
                (true, false) => Some("review_edited"),
                (false, true) => Some("response_changed"),
                (false, false) => None,
            };
            if !customer_changed {
                acknowledged_at = old.acknowledged_at.as_deref();
            }
            if review.created_at_is_fallback {
                created_at = &old.created_at;
            }
            // Visible to readers, but neither a revision nor news that resets the
            // acknowledgement.
            let metadata_changed = old.reviewer_nickname != review.reviewer_nickname
                || old.territory != review.territory
                || old.created_at != created_at
                || old.response.last_modified != response.last_modified;
            if change_kind.is_some() || metadata_changed || old.removed {
                stats.updated_reviews += 1;
            } else {
                updated_at = &old.updated_at;
            }
            stats.rating_changes += usize::from(rating_changed);
        }
    }

    // Never REPLACE: it would delete the row and cascade to its revisions.
    let written = conn
        .prepare_cached(
            "INSERT INTO customer_reviews (
                 review_id, app_id, app_name, bundle_id, rating, title, body, reviewer_nickname,
                 territory, created_at, response_id, response_body, response_state,
                 response_last_modified, first_seen_at, last_synced_at, acknowledged_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15, ?16, ?17)
             ON CONFLICT (review_id) DO UPDATE SET
                 app_name = COALESCE(excluded.app_name, customer_reviews.app_name),
                 bundle_id = COALESCE(excluded.bundle_id, customer_reviews.bundle_id),
                 rating = excluded.rating,
                 title = excluded.title,
                 body = excluded.body,
                 reviewer_nickname = excluded.reviewer_nickname,
                 territory = excluded.territory,
                 created_at = excluded.created_at,
                 response_id = excluded.response_id,
                 response_body = excluded.response_body,
                 response_state = excluded.response_state,
                 response_last_modified = excluded.response_last_modified,
                 last_synced_at = excluded.last_synced_at,
                 acknowledged_at = excluded.acknowledged_at,
                 removed_at = NULL,
                 updated_at = excluded.updated_at
             WHERE customer_reviews.app_id = excluded.app_id",
        )?
        .execute(params![
            review.review_id,
            commit.app_id,
            commit.app_name,
            commit.bundle_id,
            review.rating,
            review.title,
            review.body,
            review.reviewer_nickname,
            review.territory,
            created_at,
            response.id,
            response.body,
            response.state,
            response.last_modified,
            commit.synced_at,
            acknowledged_at,
            updated_at
        ])?;
    if written == 0 {
        return Err(ownership_conflict());
    }

    if let (Some(old), Some(change_kind)) = (&old, change_kind) {
        conn.prepare_cached(
            "INSERT INTO customer_review_revisions (
                 review_id, app_id, change_kind, prev_rating, new_rating, prev_title, new_title,
                 prev_body, new_body, prev_response_id, new_response_id, prev_response_body,
                 new_response_body, prev_response_state, new_response_state, detected_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        )?
        .execute(params![
            review.review_id,
            commit.app_id,
            change_kind,
            old.rating,
            review.rating,
            old.title,
            review.title,
            old.body,
            review.body,
            old.response.id,
            response.id,
            old.response.body,
            response.body,
            old.response.state,
            response.state,
            stamp
        ])?;
    }
    Ok(())
}

fn ownership_conflict() -> anyhow::Error {
    anyhow!(
        "{}: a fetched review is already stored for another app",
        error_code::APP_OWNERSHIP_CONFLICT
    )
}

/// Marks reviews that Apple no longer has: those answered with 404 and, after a
/// complete full scan, every active one that the scan did not return.
fn remove_reviews(
    conn: &Connection,
    commit: &AppSyncCommit,
    complete_scan: Option<&HashSet<&str>>,
    stamp: &str,
    stats: &mut AppSyncStats,
) -> Result<()> {
    let mut gone = commit.explicitly_removed_ids.clone();
    if let Some(seen) = complete_scan {
        let mut statement = conn.prepare(
            "SELECT review_id FROM customer_reviews WHERE app_id = ?1 AND removed_at IS NULL",
        )?;
        let mut rows = statement.query(params![commit.app_id])?;
        while let Some(row) = rows.next()? {
            let review_id: String = row.get(0)?;
            if !seen.contains(review_id.as_str()) {
                gone.push(review_id);
            }
        }
    }
    let mut remove = conn.prepare(
        "UPDATE customer_reviews SET removed_at = ?3, updated_at = ?4
         WHERE app_id = ?1 AND review_id = ?2 AND removed_at IS NULL",
    )?;
    for review_id in gone {
        // A repeated ID changes nothing the second time.
        stats.removed_reviews +=
            remove.execute(params![commit.app_id, review_id, commit.synced_at, stamp])?;
    }
    Ok(())
}

/// Carries a changed app name over to reviews outside this batch.
fn rename_app(conn: &Connection, commit: &AppSyncCommit) -> Result<()> {
    conn.execute(
        "UPDATE customer_reviews SET
             app_name = COALESCE(?2, app_name),
             bundle_id = COALESCE(?3, bundle_id)
         WHERE app_id = ?1 AND removed_at IS NULL
           AND (app_name IS NOT COALESCE(?2, app_name)
                OR bundle_id IS NOT COALESCE(?3, bundle_id))",
        params![commit.app_id, commit.app_name, commit.bundle_id],
    )?;
    Ok(())
}

fn save_snapshot(
    conn: &Connection,
    commit: &AppSyncCommit,
    totals: &Totals,
    history_complete: bool,
) -> Result<()> {
    let [one, two, three, four, five] = totals.stars.map(integer);
    conn.execute(
        "INSERT INTO rating_snapshots (
             app_id, snapshot_date, total_reviews, unanswered_count, avg_rating,
             count_1, count_2, count_3, count_4, count_5, history_complete, captured_at)
         VALUES (?1, substr(?11, 1, 10), ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT (app_id, snapshot_date) DO UPDATE SET
             total_reviews = excluded.total_reviews,
             unanswered_count = excluded.unanswered_count,
             avg_rating = excluded.avg_rating,
             count_1 = excluded.count_1,
             count_2 = excluded.count_2,
             count_3 = excluded.count_3,
             count_4 = excluded.count_4,
             count_5 = excluded.count_5,
             history_complete = excluded.history_complete,
             captured_at = excluded.captured_at",
        params![
            commit.app_id,
            integer(totals.total()),
            integer(totals.unanswered),
            totals.average(),
            one,
            two,
            three,
            four,
            five,
            history_complete,
            commit.synced_at
        ],
    )?;
    Ok(())
}

fn save_sync_state(
    conn: &Connection,
    commit: &AppSyncCommit,
    prior: &SyncStateRow,
    stats: &AppSyncStats,
    full_scan: bool,
) -> Result<()> {
    let newest = commit
        .reviews
        .iter()
        .filter(|review| !review.created_at_is_fallback)
        .map(|review| review.created_at.as_str())
        .chain(prior.newest_created_at.as_deref())
        .max();
    let covered_since: Option<String> = if stats.history_complete {
        conn.query_row(
            "SELECT MIN(created_at) FROM customer_reviews
             WHERE app_id = ?1 AND removed_at IS NULL",
            params![commit.app_id],
            |row| row.get(0),
        )?
    } else {
        partial_coverage(commit, prior)
    };
    conn.execute(
        "UPDATE sync_state SET
             app_name = COALESCE(?3, app_name),
             bundle_id = COALESCE(?4, bundle_id),
             last_synced_at = ?5,
             last_full_sync_at = CASE WHEN ?6 THEN ?5 ELSE last_full_sync_at END,
             newest_created_at = ?7,
             covered_since = ?8,
             history_complete = ?9,
             total_synced = ?10,
             last_error = NULL
         WHERE app_id = ?1 AND kind = ?2",
        params![
            commit.app_id,
            SYNC_KIND_CUSTOMER_REVIEWS,
            commit.app_name,
            commit.bundle_id,
            commit.synced_at,
            full_scan,
            newest,
            covered_since,
            stats.history_complete,
            integer(stats.total_stored)
        ],
    )?;
    Ok(())
}

/// Oldest `created_at` down from the newest one without a known gap.
fn partial_coverage(commit: &AppSyncCommit, prior: &SyncStateRow) -> Option<String> {
    let fetched = contiguous_oldest(&commit.reviews);
    let cut_off = commit.hit_page_limit || commit.hit_deadline;
    // An incremental sync only stops by itself inside the earlier coverage. One
    // that was cut off may not have reached it, which leaves a gap.
    let joins_prior = match (fetched, prior.newest_created_at.as_deref()) {
        (Some(oldest), Some(newest)) => !cut_off || oldest <= newest,
        _ => fetched.is_none(),
    };
    let prior_since = prior.covered_since.as_deref().filter(|_| joins_prior);
    match (prior_since, fetched) {
        (Some(since), Some(oldest)) if cut_off => Some(since.min(oldest)),
        (since, oldest) => since.or(oldest),
    }
    .map(str::to_owned)
}

/// End of the newest-first run in the batch that starts at its newest review.
/// Single refreshed reviews around that run say nothing about their neighbours.
fn contiguous_oldest(reviews: &[IncomingReview]) -> Option<&str> {
    let dates: Vec<&str> = reviews
        .iter()
        .filter(|review| !review.created_at_is_fallback)
        .map(|review| review.created_at.as_str())
        .collect();
    let newest = *dates.iter().max()?;
    let start = dates.iter().position(|date| *date == newest)?;
    let mut oldest = newest;
    for &date in &dates[start..] {
        if date > oldest {
            break;
        }
        oldest = date;
    }
    Some(oldest)
}

// Aggregates

/// Counts over the active reviews of one app, or of several added up.
#[derive(Clone, Copy, Debug, Default)]
struct Totals {
    unanswered: usize,
    pending: usize,
    unacknowledged: usize,
    /// Reviews with one to five stars.
    stars: [usize; 5],
}

impl Totals {
    fn total(&self) -> usize {
        self.stars.iter().sum()
    }

    fn average(&self) -> Option<f64> {
        let total = self.total();
        let sum: usize = self
            .stars
            .iter()
            .zip(1_usize..)
            .map(|(n, star)| n * star)
            .sum();
        if total > 0 {
            Some(sum as f64 / total as f64)
        } else {
            None
        }
    }

    fn distribution(&self) -> RatingDistribution {
        let [one, two, three, four, five] = self.stars;
        RatingDistribution {
            one,
            two,
            three,
            four,
            five,
        }
    }

    fn add(&mut self, other: &Self) {
        self.unanswered += other.unanswered;
        self.pending += other.pending;
        self.unacknowledged += other.unacknowledged;
        for (sum, stars) in self.stars.iter_mut().zip(other.stars) {
            *sum += stars;
        }
    }
}

fn totals_by_app(conn: &Connection, scope: Option<&[String]>) -> Result<BTreeMap<String, Totals>> {
    let mut filter = Filter::new("removed_at IS NULL");
    filter.scope("app_id", scope);
    let mut statement = conn.prepare(&format!(
        "SELECT app_id,
                COUNT(*) FILTER (WHERE response_id IS NULL),
                COUNT(*) FILTER (WHERE response_id IS NOT NULL AND response_state <> 'PUBLISHED'),
                COUNT(*) FILTER (WHERE acknowledged_at IS NULL),
                COUNT(*) FILTER (WHERE rating = 1),
                COUNT(*) FILTER (WHERE rating = 2),
                COUNT(*) FILTER (WHERE rating = 3),
                COUNT(*) FILTER (WHERE rating = 4),
                COUNT(*) FILTER (WHERE rating = 5)
         FROM customer_reviews WHERE {} GROUP BY app_id",
        filter.sql
    ))?;
    let rows = statement.query_map(params_from_iter(&filter.params), |row| {
        let mut stars = [0; 5];
        for (index, stars) in stars.iter_mut().enumerate() {
            *stars = count(row.get(4 + index)?);
        }
        let totals = Totals {
            unanswered: count(row.get(1)?),
            pending: count(row.get(2)?),
            unacknowledged: count(row.get(3)?),
            stars,
        };
        Ok((row.get::<_, String>(0)?, totals))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

// Reads

const REVIEW_COLUMNS: &str = "r.review_id, r.app_id, r.app_name, r.bundle_id, r.rating, r.title, \
    r.body, r.reviewer_nickname, r.territory, r.created_at, r.response_id, r.response_body, \
    r.response_state, r.response_last_modified, r.first_seen_at, r.last_synced_at, \
    r.acknowledged_at, r.updated_at";

fn review_row(row: &Row<'_>) -> rusqlite::Result<StoredReview> {
    Ok(StoredReview {
        review_id: row.get(0)?,
        app_id: row.get(1)?,
        app_name: row.get(2)?,
        bundle_id: row.get(3)?,
        rating: row.get(4)?,
        title: row.get(5)?,
        body: row.get(6)?,
        reviewer_nickname: row.get(7)?,
        territory: row.get(8)?,
        created_at: row.get(9)?,
        response_id: row.get(10)?,
        response_body: row.get(11)?,
        response_state: row.get(12)?,
        response_last_modified: row.get(13)?,
        first_seen_at: row.get(14)?,
        last_synced_at: row.get(15)?,
        acknowledged_at: row.get(16)?,
        updated_at: row.get(17)?,
        revisions: None,
    })
}

/// One page of matching reviews, newest first.
fn review_page(
    conn: &Connection,
    filter: &Filter,
    limit: usize,
    offset: usize,
) -> Result<Vec<StoredReview>> {
    let mut statement = conn.prepare(&format!(
        "SELECT {REVIEW_COLUMNS} FROM customer_reviews r WHERE {}
         ORDER BY r.created_at DESC, r.review_id LIMIT ? OFFSET ?",
        filter.sql
    ))?;
    let page = [Value::from(integer(limit)), Value::from(integer(offset))];
    let rows = statement.query_map(
        params_from_iter(filter.params.iter().chain(&page)),
        review_row,
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn compact(review: StoredReview) -> CompactReview {
    CompactReview {
        body_preview: review
            .body
            .map(|body| body.chars().take(PREVIEW_CHARS).collect()),
        unanswered: review.response_id.is_none(),
        acknowledged: review.acknowledged_at.is_some(),
        review_id: review.review_id,
        app_id: review.app_id,
        app_name: review.app_name,
        rating: review.rating,
        title: review.title,
        territory: review.territory,
        created_at: review.created_at,
        response_state: review.response_state,
    }
}

pub(super) fn inbox(conn: &Connection, query: &InboxQuery) -> Result<InboxResult> {
    let mut matching = Filter::new("1");
    if query.only_unacknowledged {
        matching.and("r.acknowledged_at IS NULL", []);
    }
    if query.only_unanswered {
        matching.and("r.response_id IS NULL", []);
    }
    if let Some(max) = query.max_rating {
        matching.and("r.rating <= ?", [max.into()]);
    }
    let scope = scope(
        query.app_ids.as_deref(),
        query.authorized_app_ids.as_deref(),
    );
    let mut active = Filter::new("r.removed_at IS NULL");
    active.scope("r.app_id", scope.as_deref());

    let per_app_counts = inbox_counts(conn, &matching, &active)?;
    let total_matching = per_app_counts.iter().map(|app| app.matching_count).sum();
    active.and(&matching.sql, matching.params);
    let reviews = review_page(conn, &active, query.limit, query.offset)?
        .into_iter()
        .map(|review| match query.output_mode {
            OutputMode::Full => serde_json::to_value(review),
            OutputMode::Compact => serde_json::to_value(compact(review)),
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(InboxResult {
        as_of: as_of(conn)?,
        total_matching,
        returned_count: reviews.len(),
        has_more: query.offset.saturating_add(reviews.len()) < total_matching,
        reviews,
        per_app_counts,
    })
}

/// Apps with at least one matching review. The other two counts cover all
/// active reviews of the app, whatever the filter.
fn inbox_counts(
    conn: &Connection,
    matching: &Filter,
    active: &Filter,
) -> Result<Vec<AppInboxCount>> {
    let mut statement = conn.prepare(&format!(
        "SELECT r.app_id, MAX(r.app_name),
                COUNT(*) FILTER (WHERE {}),
                COUNT(*) FILTER (WHERE r.acknowledged_at IS NULL),
                COUNT(*) FILTER (WHERE r.response_id IS NULL)
         FROM customer_reviews r WHERE {} GROUP BY r.app_id ORDER BY r.app_id",
        matching.sql, active.sql
    ))?;
    let rows = statement.query_map(
        params_from_iter(matching.params.iter().chain(&active.params)),
        |row| {
            Ok(AppInboxCount {
                app_id: row.get(0)?,
                app_name: row.get(1)?,
                matching_count: count(row.get(2)?),
                unacknowledged_count: count(row.get(3)?),
                unanswered_count: count(row.get(4)?),
            })
        },
    )?;
    let mut counts = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    counts.retain(|app| app.matching_count > 0);
    Ok(counts)
}

pub(super) fn history(
    conn: &Connection,
    query: &HistoryQuery,
    timeout: Duration,
) -> Result<HistoryResult> {
    let deadline = Instant::now() + timeout;
    conn.progress_handler(PROGRESS_STEPS, Some(move || Instant::now() >= deadline))?;
    let mut filter = Filter::new("r.removed_at IS NULL");
    let requested = query.app_id.as_ref().map(std::slice::from_ref);
    filter.scope(
        "r.app_id",
        scope(requested, query.authorized_app_ids.as_deref()).as_deref(),
    );
    if query.only_unacknowledged {
        filter.and("r.acknowledged_at IS NULL", []);
    }
    if query.only_unanswered {
        filter.and("r.response_id IS NULL", []);
    }
    if let Some(min) = query.min_rating {
        filter.and("r.rating >= ?", [min.into()]);
    }
    if let Some(max) = query.max_rating {
        filter.and("r.rating <= ?", [max.into()]);
    }
    for (condition, value) in [
        ("r.territory = ?", &query.territory),
        ("r.created_at >= ?", &query.since),
        ("r.created_at <= ?", &query.until),
    ] {
        if let Some(value) = value {
            filter.and(condition, [value.clone().into()]);
        }
    }
    if let Some(search) = &query.search {
        add_search(&mut filter, search);
    }

    let total = conn.query_row(
        &format!(
            "SELECT COUNT(*) FROM customer_reviews r WHERE {}",
            filter.sql
        ),
        params_from_iter(&filter.params),
        |row| row.get(0).map(count),
    )?;
    let mut reviews = review_page(conn, &filter, query.limit, query.offset)?;
    if query.include_revisions {
        for review in &mut reviews {
            review.revisions = Some(revisions(conn, &review.review_id, &review.app_id)?);
        }
    }
    Ok(HistoryResult {
        as_of: as_of(conn)?,
        total,
        limit: query.limit,
        offset: query.offset,
        returned_count: reviews.len(),
        has_more: query.offset.saturating_add(reviews.len()) < total,
        reviews,
    })
}

/// The unary plus keeps SQLite on the index by review, not by app.
fn revisions(conn: &Connection, review_id: &str, app_id: &str) -> Result<Vec<ReviewRevision>> {
    let mut statement = conn.prepare_cached(
        "SELECT id, review_id, app_id, change_kind, prev_rating, new_rating, prev_title, new_title,
                prev_body, new_body, prev_response_id, new_response_id, prev_response_body,
                new_response_body, prev_response_state, new_response_state, detected_at
         FROM customer_review_revisions WHERE review_id = ?1 AND +app_id = ?2
         ORDER BY detected_at, id",
    )?;
    let rows = statement.query_map(params![review_id, app_id], |row| {
        Ok(ReviewRevision {
            id: row.get(0)?,
            review_id: row.get(1)?,
            app_id: row.get(2)?,
            change_kind: row.get(3)?,
            prev_rating: row.get(4)?,
            new_rating: row.get(5)?,
            prev_title: row.get(6)?,
            new_title: row.get(7)?,
            prev_body: row.get(8)?,
            new_body: row.get(9)?,
            prev_response_id: row.get(10)?,
            new_response_id: row.get(11)?,
            prev_response_body: row.get(12)?,
            new_response_body: row.get(13)?,
            prev_response_state: row.get(14)?,
            new_response_state: row.get(15)?,
            detected_at: row.get(16)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn summary(conn: &Connection, query: &SummaryQuery) -> Result<SummaryResult> {
    let scope = scope(
        query.app_ids.as_deref(),
        query.authorized_app_ids.as_deref(),
    );
    let scope = scope.as_deref();
    let states = states_in(conn, scope)?;
    let totals = totals_by_app(conn, scope)?;
    let mut snapshots = snapshots(conn, scope, query.days)?;
    let mut names = app_names(conn, scope)?;

    // An app whose first sync failed has a state but no reviews.
    let app_ids: BTreeSet<&String> = states.keys().chain(totals.keys()).collect();
    let mut overall = Totals::default();
    let mut apps = Vec::with_capacity(app_ids.len());
    for app_id in app_ids {
        let totals = totals.get(app_id).copied().unwrap_or_default();
        overall.add(&totals);
        let state = states.get(app_id);
        let (stored_name, stored_bundle) = names.remove(app_id).unwrap_or_default();
        let snapshots = snapshots.remove(app_id).unwrap_or_default();
        apps.push(AppSummary {
            app_id: app_id.clone(),
            app_name: state
                .and_then(|state| state.app_name.clone())
                .or(stored_name),
            bundle_id: state
                .and_then(|state| state.bundle_id.clone())
                .or(stored_bundle),
            total_reviews: totals.total(),
            unanswered_count: totals.unanswered,
            pending_response_count: totals.pending,
            unacknowledged_count: totals.unacknowledged,
            avg_rating: totals.average().map(round_4dp),
            distribution: totals.distribution(),
            last_synced_at: state.and_then(|state| state.last_synced_at.clone()),
            last_full_sync_at: state.and_then(|state| state.last_full_sync_at.clone()),
            history_complete: state.is_some_and(|state| state.history_complete),
            last_error: state.and_then(|state| state.last_error.clone()),
            rating_delta: rating_delta(&snapshots),
            snapshots: snapshots
                .into_iter()
                .map(|point| RatingSnapshotPoint {
                    avg_rating: point.avg_rating.map(round_4dp),
                    ..point
                })
                .collect(),
        });
    }
    Ok(SummaryResult {
        overall: OverallSummary {
            app_count: apps.len(),
            total_reviews: overall.total(),
            unanswered_count: overall.unanswered,
            pending_response_count: overall.pending,
            unacknowledged_count: overall.unacknowledged,
            avg_rating: overall.average().map(round_4dp),
            distribution: overall.distribution(),
        },
        apps,
        recent_rating_changes: recent_rating_changes(conn, scope, query.recent_changes_limit)?,
    })
}

type AppNames = BTreeMap<String, (Option<String>, Option<String>)>;

fn app_names(conn: &Connection, scope: Option<&[String]>) -> Result<AppNames> {
    let mut filter = Filter::new("removed_at IS NULL");
    filter.scope("app_id", scope);
    let mut statement = conn.prepare(&format!(
        "SELECT app_id, MAX(app_name), MAX(bundle_id) FROM customer_reviews
         WHERE {} GROUP BY app_id",
        filter.sql
    ))?;
    let rows = statement.query_map(params_from_iter(&filter.params), |row| {
        Ok((row.get(0)?, (row.get(1)?, row.get(2)?)))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Snapshots of the last `days` days, oldest first.
fn snapshots(
    conn: &Connection,
    scope: Option<&[String]>,
    days: usize,
) -> Result<BTreeMap<String, Vec<RatingSnapshotPoint>>> {
    let today = Utc::now().date_naive();
    let first_day = u64::try_from(days)
        .ok()
        .and_then(|days| today.checked_sub_days(Days::new(days)))
        .unwrap_or(today)
        .to_string();
    let mut filter = Filter::new("snapshot_date >= ?");
    filter.params.push(first_day.into());
    filter.scope("app_id", scope);
    let mut statement = conn.prepare(&format!(
        "SELECT app_id, snapshot_date, total_reviews, unanswered_count, avg_rating,
                history_complete
         FROM rating_snapshots WHERE {} ORDER BY app_id, snapshot_date",
        filter.sql
    ))?;
    let mut rows = statement.query(params_from_iter(&filter.params))?;
    let mut snapshots: BTreeMap<String, Vec<RatingSnapshotPoint>> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        snapshots
            .entry(row.get(0)?)
            .or_default()
            .push(RatingSnapshotPoint {
                snapshot_date: row.get(1)?,
                total_reviews: count(row.get(2)?),
                unanswered_count: count(row.get(3)?),
                avg_rating: row.get(4)?,
                history_complete: row.get(5)?,
            });
    }
    Ok(snapshots)
}

/// A partial history would show the change of coverage as one of the rating.
fn rating_delta(snapshots: &[RatingSnapshotPoint]) -> Option<f64> {
    let averages: Vec<f64> = snapshots
        .iter()
        .filter(|point| point.history_complete)
        .filter_map(|point| point.avg_rating)
        .collect();
    match averages.as_slice() {
        [earliest, .., latest] => Some(round_4dp(latest - earliest)),
        _ => None,
    }
}

fn recent_rating_changes(
    conn: &Connection,
    scope: Option<&[String]>,
    limit: usize,
) -> Result<Vec<RecentRatingChange>> {
    let mut filter = Filter::new("v.prev_rating != v.new_rating AND r.removed_at IS NULL");
    filter.scope("r.app_id", scope);
    filter.params.push(integer(limit).into());
    let mut statement = conn.prepare(&format!(
        "SELECT v.review_id, r.app_id, r.app_name, v.change_kind, v.prev_rating, v.new_rating,
                v.prev_title, v.new_title, v.detected_at
         FROM customer_review_revisions v
         JOIN customer_reviews r ON r.review_id = v.review_id AND r.app_id = v.app_id
         WHERE {} ORDER BY v.detected_at DESC, v.id DESC LIMIT ?",
        filter.sql
    ))?;
    let rows = statement.query_map(params_from_iter(&filter.params), |row| {
        Ok(RecentRatingChange {
            review_id: row.get(0)?,
            app_id: row.get(1)?,
            app_name: row.get(2)?,
            change_kind: row.get(3)?,
            prev_rating: row.get(4)?,
            new_rating: row.get(5)?,
            prev_title: row.get(6)?,
            new_title: row.get(7)?,
            detected_at: row.get(8)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

// Results of a store that does not exist yet

pub(super) fn empty_inbox() -> InboxResult {
    InboxResult {
        as_of: CLOCK_START.to_owned(),
        total_matching: 0,
        returned_count: 0,
        has_more: false,
        reviews: Vec::new(),
        per_app_counts: Vec::new(),
    }
}

pub(super) fn empty_history(query: &HistoryQuery) -> HistoryResult {
    HistoryResult {
        as_of: CLOCK_START.to_owned(),
        total: 0,
        limit: query.limit,
        offset: query.offset,
        returned_count: 0,
        has_more: false,
        reviews: Vec::new(),
    }
}

// Acknowledgement

pub(super) fn acknowledge(
    conn: &Connection,
    target: &AcknowledgeTarget,
    acknowledged_at: &str,
) -> Result<AcknowledgeResult> {
    let mut result = AcknowledgeResult {
        acknowledged_at: acknowledged_at.to_owned(),
        app_id: None,
        acknowledged_count: 0,
        already_acknowledged_count: 0,
        not_found_review_ids: Vec::new(),
        changed_since_read: Vec::new(),
    };
    // What to acknowledge: the active reviews of the target in scope.
    let (requested, authorized, as_of) = match target {
        AcknowledgeTarget::ByIds {
            app_id,
            authorized_app_ids,
            as_of,
            ..
        } => (app_id.as_ref(), authorized_app_ids, as_of.as_deref()),
        AcknowledgeTarget::ByApp {
            app_id,
            authorized_app_ids,
            as_of,
            ..
        } => (Some(app_id), authorized_app_ids, Some(as_of.as_str())),
    };
    result.app_id = requested.cloned();
    let scope = scope(requested.map(std::slice::from_ref), authorized.as_deref());
    let mut filter = Filter::new("removed_at IS NULL");
    filter.scope("app_id", scope.as_deref());
    match target {
        AcknowledgeTarget::ByIds { review_ids, .. } => filter.and(
            "review_id IN (SELECT value FROM json_each(?))",
            [serde_json::json!(review_ids).to_string().into()],
        ),
        AcknowledgeTarget::ByApp { before, .. } => {
            filter.and("created_at <= ?", [before.clone().into()]);
        }
    }

    let mut statement = conn.prepare(&format!(
        "SELECT review_id, acknowledged_at IS NOT NULL, updated_at FROM customer_reviews
         WHERE {} ORDER BY created_at DESC, review_id",
        filter.sql
    ))?;
    let found = statement
        .query_map(params_from_iter(&filter.params), |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<rusqlite::Result<Vec<(String, bool, String)>>>()?;
    let mut mark =
        conn.prepare("UPDATE customer_reviews SET acknowledged_at = ?2 WHERE review_id = ?1")?;
    for (review_id, acknowledged, updated_at) in &found {
        if as_of.is_some_and(|as_of| updated_at.as_str() > as_of) {
            result.changed_since_read.push(review_id.clone());
        } else if *acknowledged {
            result.already_acknowledged_count += 1;
        } else {
            result.acknowledged_count += mark.execute(params![review_id, acknowledged_at])?;
        }
    }
    if let AcknowledgeTarget::ByIds { review_ids, .. } = target {
        // Reported once each, in the order of the request.
        let mut known: HashSet<&str> = found.iter().map(|(id, ..)| id.as_str()).collect();
        for review_id in review_ids {
            if known.insert(review_id) {
                result.not_found_review_ids.push(review_id.clone());
            }
        }
    }
    Ok(result)
}
