//! Opening, identifying and migrating the review history database.
//!
//! A database is identified before anything is written to it: files of other
//! applications, newer versions and other credentials are refused untouched.
use super::{CURRENT_SCHEMA_VERSION, SCHEMA_APP_ID, check_sqlite_version, error_code, fs_guard};
use anyhow::{Result, anyhow, bail};
use rusqlite::{
    Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior, config::DbConfig,
    params,
};
use std::{
    path::Path,
    time::{Duration, Instant},
};

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const WAL_RETRY_DELAY: Duration = Duration::from_millis(20);

// Neither flag set may create a file or parse a URI.
const WRITE_FLAGS: OpenFlags = OpenFlags::SQLITE_OPEN_READ_WRITE
    .union(OpenFlags::SQLITE_OPEN_NO_MUTEX)
    .union(OpenFlags::SQLITE_OPEN_NOFOLLOW);
const READ_FLAGS: OpenFlags = OpenFlags::SQLITE_OPEN_READ_ONLY
    .union(OpenFlags::SQLITE_OPEN_NO_MUTEX)
    .union(OpenFlags::SQLITE_OPEN_NOFOLLOW);

/// Opens for writing, creating and migrating the database when needed.
pub(super) fn open_rw(path: &Path, fingerprint: &str) -> Result<Connection> {
    // First, so that an unsupported library leaves no directory or file behind.
    check_sqlite_version(rusqlite::version_number())?;
    let target = fs_guard::prepare_write(path)?;
    let mut conn = Connection::open_with_flags(&target.path, WRITE_FLAGS)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    // Closing a refused database must not checkpoint a log it was found with.
    conn.set_db_config(
        DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        target.wal_present,
    )?;
    let version = inspect_snapshot(&conn, fingerprint)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)?;
    enable_wal(&conn)?;
    conn.execute_batch("PRAGMA synchronous = FULL;")?;
    if version != CURRENT_SCHEMA_VERSION {
        migrate(&mut conn, fingerprint)?;
    }
    Ok(conn)
}

/// Opens for reading. `None` when there is no database yet, or one that its
/// creator has not finished.
pub(super) fn open_ro(path: &Path, fingerprint: &str) -> Result<Option<Connection>> {
    check_sqlite_version(rusqlite::version_number())?;
    let fs_guard::ReadTarget::Present(path) = fs_guard::prepare_read(path)? else {
        return Ok(None);
    };
    let conn = Connection::open_with_flags(&path, READ_FLAGS)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.execute_batch("PRAGMA query_only = ON;")?;
    match inspect_snapshot(&conn, fingerprint)? {
        0 => Ok(None),
        CURRENT_SCHEMA_VERSION => Ok(Some(conn)),
        _ => bail!(
            "{}: run sync_customer_reviews once to upgrade the review history",
            error_code::DB_MIGRATION_REQUIRED
        ),
    }
}

/// [`inspect`] in one snapshot. Without it a concurrent first migration could
/// commit between two reads and look like a foreign schema.
fn inspect_snapshot(conn: &Connection, fingerprint: &str) -> Result<i32> {
    let snapshot = conn.unchecked_transaction()?;
    inspect(&snapshot, fingerprint)
}

/// The schema version, 0 for an empty database. Fails unless the database is
/// empty or belongs to this application and credential.
fn inspect(conn: &Connection, fingerprint: &str) -> Result<i32> {
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if !(0..=CURRENT_SCHEMA_VERSION).contains(&version) {
        bail!(
            "{}: schema version {version} is not supported by this asc-mcp version",
            error_code::DB_VERSION_UNSUPPORTED
        )
    }
    if version == 0 {
        let objects: i64 =
            conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |row| row.get(0))?;
        if objects > 0 {
            return Err(unrecognized());
        }
        return Ok(0);
    }
    let has_meta: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'db_meta')",
        [],
        |row| row.get(0),
    )?;
    if !has_meta || meta(conn, "schema_app")?.as_deref() != Some(SCHEMA_APP_ID) {
        return Err(unrecognized());
    }
    match meta(conn, "credential_fingerprint")? {
        Some(stored) if stored == fingerprint => Ok(version),
        Some(_) => bail!(
            "{}: the database belongs to another App Store Connect credential",
            error_code::DB_PROFILE_MISMATCH
        ),
        None => Err(unrecognized()),
    }
}

/// Reads one identity value. A `db_meta` of another shape is a foreign schema.
fn meta(conn: &Connection, key: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM db_meta WHERE key = ?1",
        params![key],
        |row| row.get(0),
    )
    .optional()
    .map_err(|error| match error.sqlite_error_code() {
        None | Some(ErrorCode::Unknown) => unrecognized(),
        Some(_) => error.into(),
    })
}

fn unrecognized() -> anyhow::Error {
    anyhow!(
        "{}: file is not an asc-mcp review history database",
        error_code::DB_UNRECOGNIZED_SCHEMA
    )
}

/// The switch upgrades a read lock, for which SQLite skips the busy handler,
/// so concurrent first writers are retried here.
fn enable_wal(conn: &Connection) -> Result<()> {
    let deadline = Instant::now() + BUSY_TIMEOUT;
    loop {
        match conn
            .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))
        {
            Ok(mode) if mode.eq_ignore_ascii_case("wal") => return Ok(()),
            Ok(_) => bail!(
                "{}: the file system does not support write-ahead logging",
                error_code::WAL_REQUIRED
            ),
            Err(error)
                if error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(WAL_RETRY_DELAY);
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn migrate(conn: &mut Connection, fingerprint: &str) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Another writer may have finished, or claimed the file for another
    // credential, since the first inspection.
    let version = inspect(&tx, fingerprint)?;
    if version == CURRENT_SCHEMA_VERSION {
        return Ok(());
    }
    if version < 1 {
        tx.execute_batch(V1)?;
        let mut insert = tx.prepare("INSERT INTO db_meta (key, value) VALUES (?1, ?2)")?;
        let profile_key: String = fingerprint
            .chars()
            .take(super::PROFILE_KEY_LENGTH)
            .collect();
        insert.execute(params!["schema_app", SCHEMA_APP_ID])?;
        insert.execute(params!["credential_fingerprint", fingerprint])?;
        insert.execute(params!["profile_key", profile_key])?;
    }
    tx.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(())
}

/// Replaces an SQLite error, whose text can quote SQL or stored data, by a
/// stable code. Other errors are already safe.
pub(super) fn public_error(error: anyhow::Error) -> anyhow::Error {
    let error = match error.downcast::<rusqlite::Error>() {
        Ok(error) => error,
        Err(error) => return error,
    };
    match error.sqlite_error_code() {
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => anyhow!(
            "{}: the review history file is damaged or not a database",
            error_code::DB_CORRUPT
        ),
        Some(ErrorCode::OperationInterrupted) => anyhow!(
            "{}: the query took too long; narrow it by app, date or search text",
            error_code::QUERY_TIMEOUT
        ),
        Some(code) => anyhow!("review_history_db_error: the database operation failed ({code:?})"),
        None => anyhow!("review_history_db_error: the database operation failed"),
    }
}

const V1: &str = r#"
CREATE TABLE IF NOT EXISTS db_meta (
    key   TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS customer_reviews (
    id                     INTEGER PRIMARY KEY,
    review_id              TEXT NOT NULL UNIQUE,
    app_id                 TEXT NOT NULL,
    app_name               TEXT,
    bundle_id              TEXT,
    rating                 INTEGER NOT NULL CHECK (rating BETWEEN 1 AND 5),
    title                  TEXT,
    body                   TEXT,
    reviewer_nickname      TEXT,
    territory              TEXT,
    created_at             TEXT NOT NULL,
    response_id            TEXT,
    response_body          TEXT,
    response_state         TEXT,
    response_last_modified TEXT,
    first_seen_at          TEXT NOT NULL,
    last_synced_at         TEXT NOT NULL,
    acknowledged_at        TEXT,
    removed_at             TEXT,
    updated_at             TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS customer_review_revisions (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    review_id           TEXT NOT NULL REFERENCES customer_reviews(review_id) ON DELETE CASCADE,
    app_id              TEXT NOT NULL,
    change_kind         TEXT NOT NULL CHECK (
        change_kind IN ('rating_changed', 'review_edited', 'response_changed', 'review_and_response_changed')
    ),
    prev_rating         INTEGER NOT NULL CHECK (prev_rating BETWEEN 1 AND 5),
    new_rating          INTEGER NOT NULL CHECK (new_rating BETWEEN 1 AND 5),
    prev_title          TEXT,
    new_title           TEXT,
    prev_body           TEXT,
    new_body            TEXT,
    prev_response_id    TEXT,
    new_response_id     TEXT,
    prev_response_body  TEXT,
    new_response_body   TEXT,
    prev_response_state TEXT,
    new_response_state  TEXT,
    detected_at         TEXT NOT NULL
) STRICT;

CREATE VIRTUAL TABLE IF NOT EXISTS customer_reviews_fts USING fts5(
    title,
    body,
    reviewer_nickname,
    response_body,
    content='customer_reviews',
    content_rowid='id',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS customer_reviews_fts_ai
AFTER INSERT ON customer_reviews BEGIN
    INSERT INTO customer_reviews_fts(rowid, title, body, reviewer_nickname, response_body)
    VALUES (
        new.id,
        COALESCE(new.title, ''),
        COALESCE(new.body, ''),
        COALESCE(new.reviewer_nickname, ''),
        COALESCE(new.response_body, '')
    );
END;

CREATE TRIGGER IF NOT EXISTS customer_reviews_fts_ad
AFTER DELETE ON customer_reviews BEGIN
    INSERT INTO customer_reviews_fts(customer_reviews_fts, rowid, title, body, reviewer_nickname, response_body)
    VALUES (
        'delete',
        old.id,
        COALESCE(old.title, ''),
        COALESCE(old.body, ''),
        COALESCE(old.reviewer_nickname, ''),
        COALESCE(old.response_body, '')
    );
END;

CREATE TRIGGER IF NOT EXISTS customer_reviews_fts_au
AFTER UPDATE OF title, body, reviewer_nickname, response_body ON customer_reviews
WHEN old.title IS NOT new.title
  OR old.body IS NOT new.body
  OR old.reviewer_nickname IS NOT new.reviewer_nickname
  OR old.response_body IS NOT new.response_body
BEGIN
    INSERT INTO customer_reviews_fts(customer_reviews_fts, rowid, title, body, reviewer_nickname, response_body)
    VALUES (
        'delete',
        old.id,
        COALESCE(old.title, ''),
        COALESCE(old.body, ''),
        COALESCE(old.reviewer_nickname, ''),
        COALESCE(old.response_body, '')
    );
    INSERT INTO customer_reviews_fts(rowid, title, body, reviewer_nickname, response_body)
    VALUES (
        new.id,
        COALESCE(new.title, ''),
        COALESCE(new.body, ''),
        COALESCE(new.reviewer_nickname, ''),
        COALESCE(new.response_body, '')
    );
END;

CREATE TABLE IF NOT EXISTS rating_snapshots (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    app_id           TEXT NOT NULL,
    snapshot_date    TEXT NOT NULL,
    total_reviews    INTEGER NOT NULL CHECK (total_reviews >= 0),
    unanswered_count INTEGER NOT NULL CHECK (unanswered_count >= 0),
    avg_rating       REAL,
    count_1          INTEGER NOT NULL CHECK (count_1 >= 0),
    count_2          INTEGER NOT NULL CHECK (count_2 >= 0),
    count_3          INTEGER NOT NULL CHECK (count_3 >= 0),
    count_4          INTEGER NOT NULL CHECK (count_4 >= 0),
    count_5          INTEGER NOT NULL CHECK (count_5 >= 0),
    history_complete INTEGER NOT NULL DEFAULT 0 CHECK (history_complete IN (0, 1)),
    captured_at      TEXT NOT NULL,
    UNIQUE(app_id, snapshot_date)
) STRICT;

CREATE TABLE IF NOT EXISTS sync_state (
    app_id            TEXT NOT NULL,
    kind              TEXT NOT NULL,
    app_name          TEXT,
    bundle_id         TEXT,
    last_synced_at    TEXT,
    last_full_sync_at TEXT,
    newest_created_at TEXT,
    covered_since     TEXT,
    history_complete  INTEGER NOT NULL DEFAULT 0 CHECK (history_complete IN (0, 1)),
    sync_generation   INTEGER NOT NULL DEFAULT 0 CHECK (sync_generation >= 0),
    total_synced      INTEGER NOT NULL DEFAULT 0 CHECK (total_synced >= 0),
    last_error        TEXT,
    PRIMARY KEY (app_id, kind)
) STRICT;

-- Active-row indexes (all exclude removed_at IS NOT NULL)
CREATE INDEX IF NOT EXISTS idx_customer_reviews_unacked_created
    ON customer_reviews (created_at DESC, review_id)
    WHERE removed_at IS NULL AND acknowledged_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_customer_reviews_app_unacked
    ON customer_reviews (app_id, created_at DESC, review_id)
    WHERE removed_at IS NULL AND acknowledged_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_customer_reviews_app_unanswered
    ON customer_reviews (app_id, created_at DESC, review_id)
    WHERE removed_at IS NULL AND response_id IS NULL;
CREATE INDEX IF NOT EXISTS idx_customer_reviews_app_created
    ON customer_reviews (app_id, created_at DESC, review_id)
    WHERE removed_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_customer_reviews_app_rating_created
    ON customer_reviews (app_id, rating, created_at DESC)
    WHERE removed_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_customer_reviews_created
    ON customer_reviews (created_at DESC, review_id)
    WHERE removed_at IS NULL;

-- Revision & snapshot indexes
CREATE INDEX IF NOT EXISTS idx_revisions_review
    ON customer_review_revisions (review_id, detected_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_revisions_app_detected
    ON customer_review_revisions (app_id, detected_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_revisions_rating_change
    ON customer_review_revisions (detected_at DESC, id DESC)
    WHERE prev_rating != new_rating;
CREATE INDEX IF NOT EXISTS idx_rating_snapshots_app_date
    ON rating_snapshots (app_id, snapshot_date DESC);
"#;
