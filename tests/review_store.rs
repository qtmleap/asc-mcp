//! Tests of the local customer review history against real SQLite files. Every
//! test has its own directory; nothing reads the operator's state or environment.
use asc_mcp::{client::ApiClient, review_store::*};
use rusqlite::{Connection, ErrorCode, OpenFlags, params};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tempfile::TempDir;

const APP: &str = "111";
const OTHER_APP: &str = "222";
const DAY_1: &str = "2026-12-01T00:00:00.000Z";
const DAY_2: &str = "2026-12-02T00:00:00.000Z";
const DAY_3: &str = "2026-12-03T00:00:00.000Z";
const NOTHING: &[&str] = &[];
const FAR_FUTURE: &str = "2099-01-01T00:00:00.000Z";

fn fingerprint(digit: char) -> String {
    digit.to_string().repeat(64)
}

/// The guard creates the `state` directory, so its mode never depends on umask.
struct Fixture {
    dir: TempDir,
    store: ReviewHistoryStore,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(&dir.path().join("state/reviews.sqlite3"));
        Self { dir, store }
    }

    fn path(&self) -> &Path {
        self.store.path()
    }

    /// A second connection of the test itself. Closed before the file is read
    /// in any other way, as that would drop SQLite's locks.
    fn sql(&self) -> Connection {
        Connection::open_with_flags(self.path(), OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap()
    }

    fn scalar<T: rusqlite::types::FromSql>(&self, sql: &str) -> T {
        self.sql().query_row(sql, [], |row| row.get(0)).unwrap()
    }

    async fn sync(&self, reviews: Vec<IncomingReview>, synced_at: &str) -> AppSyncStats {
        self.sync_with(APP, reviews, synced_at, |_| ()).await
    }

    /// A full scan of every review of the app.
    async fn full_sync(&self, reviews: Vec<IncomingReview>, synced_at: &str) -> AppSyncStats {
        self.sync_with(APP, reviews, synced_at, |commit| {
            commit.full_scan_completed = true;
        })
        .await
    }

    async fn sync_with(
        &self,
        app_id: &str,
        reviews: Vec<IncomingReview>,
        synced_at: &str,
        adjust: impl FnOnce(&mut AppSyncCommit),
    ) -> AppSyncStats {
        let lease = self.store.begin_app_sync(app_id, None, None).await.unwrap();
        let mut commit = commit(app_id, lease.generation, reviews, synced_at);
        adjust(&mut commit);
        match self.store.commit_app_sync(commit).await.unwrap() {
            CommitOutcome::Committed(stats) => stats,
            CommitOutcome::Superseded => panic!("superseded"),
        }
    }

    async fn state(&self) -> SyncStateRow {
        let mut states = self.store.get_sync_states(&[APP.into()]).await.unwrap();
        states.remove(APP).unwrap()
    }

    async fn history(&self, query: HistoryQuery) -> HistoryResult {
        self.store.query_history(query).await.unwrap()
    }

    /// The stored review with its revisions.
    async fn review(&self, review_id: &str) -> StoredReview {
        let query = HistoryQuery {
            include_revisions: true,
            ..HistoryQuery::default()
        };
        let reviews = self.history(query).await.reviews;
        reviews
            .into_iter()
            .find(|review| review.review_id == review_id)
            .unwrap()
    }

    async fn search(&self, text: &str) -> Vec<String> {
        let query = HistoryQuery {
            search: Some(text.into()),
            ..HistoryQuery::default()
        };
        let mut ids = ids(&self.history(query).await.reviews);
        ids.sort();
        ids
    }

    async fn ack(&self, review_ids: &[&str], as_of: Option<&str>) -> AcknowledgeResult {
        let target = AcknowledgeTarget::ByIds {
            app_id: None,
            authorized_app_ids: None,
            review_ids: strings(review_ids),
            as_of: as_of.map(str::to_owned),
        };
        self.store.acknowledge(target, DAY_3.into()).await.unwrap()
    }
}

fn open_store(path: &Path) -> ReviewHistoryStore {
    ReviewHistoryStore::from_path(path.to_owned(), fingerprint('a'))
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn ids(reviews: &[StoredReview]) -> Vec<String> {
    reviews.iter().map(|r| r.review_id.clone()).collect()
}

fn review(id: &str, rating: i64, created_at: &str) -> IncomingReview {
    IncomingReview {
        review_id: id.into(),
        rating,
        title: Some(format!("title {id}")),
        body: Some("body".into()),
        reviewer_nickname: Some("nick".into()),
        territory: Some("JPN".into()),
        created_at: created_at.into(),
        created_at_is_fallback: false,
        response: ResponseUpdate::Cleared,
    }
}

fn with_body(id: &str, body: &str) -> IncomingReview {
    IncomingReview {
        body: Some(body.into()),
        ..review(id, 3, DAY_1)
    }
}

fn response(id: &str, body: &str, state: &str) -> ResponseUpdate {
    ResponseUpdate::Present {
        id: id.into(),
        body: Some(body.into()),
        state: Some(state.into()),
        last_modified: Some(DAY_1.into()),
    }
}

fn commit(
    app_id: &str,
    generation: i64,
    reviews: Vec<IncomingReview>,
    synced_at: &str,
) -> AppSyncCommit {
    AppSyncCommit {
        app_id: app_id.into(),
        claimed_generation: generation,
        app_name: Some(format!("App {app_id}")),
        bundle_id: Some(format!("com.example.{app_id}")),
        reviews,
        explicitly_removed_ids: Vec::new(),
        synced_at: synced_at.into(),
        full_scan_completed: false,
        hit_page_limit: false,
        hit_deadline: false,
    }
}

fn assert_code<T: std::fmt::Debug>(result: anyhow::Result<T>, code: &str) {
    let error = result.unwrap_err().to_string();
    assert!(error.starts_with(&format!("{code}: ")), "{error}");
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

// SQLite build

#[test]
fn bundled_sqlite_has_the_wal_fix_and_required_features() {
    check_sqlite_version(rusqlite::version_number()).unwrap();
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE VIRTUAL TABLE words USING fts5(word);
         INSERT INTO words VALUES ('hello world');
         CREATE TABLE typed (value INTEGER NOT NULL) STRICT;",
    )
    .unwrap();
    let found: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM words WHERE words MATCH 'hel*'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(found, 1);
    assert!(
        conn.execute("INSERT INTO typed VALUES ('text')", [])
            .is_err()
    );

    let deadline = Instant::now() + Duration::from_millis(20);
    conn.progress_handler(1_000, Some(move || Instant::now() >= deadline))
        .unwrap();
    let endless = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n)
                   SELECT COUNT(*) FROM n";
    let error = conn
        .query_row(endless, [], |row| row.get::<_, i64>(0))
        .unwrap_err();
    assert_eq!(
        error.sqlite_error_code(),
        Some(ErrorCode::OperationInterrupted)
    );
}

#[test]
fn sqlite_without_the_wal_fix_is_refused() {
    assert_eq!(MIN_SQLITE_VERSION, 3_051_003);
    check_sqlite_version(3_051_003).unwrap();
    check_sqlite_version(3_053_002).unwrap();
    for version in [3_051_002, 3_050_007, 0] {
        assert_code(check_sqlite_version(version), UNSUPPORTED_SQLITE_VERSION);
    }
    let error = check_sqlite_version(3_051_002).unwrap_err().to_string();
    assert!(error.contains("3.51.2 is linked"), "{error}");
}

// Timestamps and paths

#[test]
fn timestamps_are_normalized_to_sortable_utc_milliseconds() {
    let normalized = |raw| normalize_timestamp(raw).unwrap();
    assert_eq!(normalized("2026-12-01T09:00:00+09:00"), DAY_1);
    assert_eq!(normalized("2026-12-01T00:00:00Z"), DAY_1);
    assert_eq!(
        normalized("2026-12-01T00:00:00.123999Z"),
        "2026-12-01T00:00:00.123Z"
    );
    for raw in ["", "2026-12-01", "yesterday", "9999-12-31T23:59:59-12:00"] {
        assert!(normalize_timestamp(raw).is_err(), "{raw}");
    }
    let bound = |raw, end| normalize_date_bound(raw, end).unwrap();
    assert_eq!(bound("2026-12-01", false), DAY_1);
    assert_eq!(bound("2026-12-01", true), "2026-12-01T23:59:59.999Z");
    assert_eq!(bound("2026-12-01T09:00:00+09:00", true), DAY_1);
    for raw in ["2026-13-01", "2026-02-30", "2026-1-1", "+2026-1-01"] {
        assert!(normalize_date_bound(raw, false).is_err(), "{raw}");
    }
}

#[test]
fn monotonic_timestamps_always_advance() {
    let after = "2026-12-01T00:00:00.001Z";
    assert_eq!(next_monotonic_timestamp(DAY_1, None), DAY_1);
    assert_eq!(next_monotonic_timestamp(DAY_2, Some(DAY_1)), DAY_2);
    assert_eq!(next_monotonic_timestamp(DAY_1, Some(DAY_1)), after);
    let day_2_after = "2026-12-02T00:00:00.001Z";
    assert_eq!(next_monotonic_timestamp(DAY_1, Some(DAY_2)), day_2_after);
}

#[test]
fn default_paths_are_separate_for_each_credential() {
    let path = default_db_path(&fingerprint('a')).unwrap();
    assert!(path.is_absolute());
    assert_eq!(
        path.file_name().unwrap().to_str().unwrap(),
        "customer-reviews-aaaaaaaaaaaaaaaa.sqlite3"
    );
    assert_ne!(path, default_db_path(&fingerprint('b')).unwrap());
    for invalid in ["", "abc", "../../../../../etc/passwd"] {
        assert_code(default_db_path(invalid), error_code::UNSAFE_PATH);
    }
}

#[test]
fn offline_clients_never_fall_back_to_the_operator_database() {
    let client = ApiClient::with_endpoint("http://127.0.0.1:1").unwrap();
    assert_code(resolve_db_path(&client), error_code::TEST_DB_REQUIRED);
    let path = PathBuf::from("/nowhere/reviews.sqlite3");
    let client = client.with_review_history_db(path.clone());
    assert_eq!(resolve_db_path(&client).unwrap(), path);
}

// Child processes run one function of this same binary.

const CHILD_ROLE: &str = "ASC_TEST_REVIEW_STORE_ROLE";
const CHILD_PATH: &str = "ASC_TEST_REVIEW_STORE_PATH";

fn child(role: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "child_process", "--nocapture"])
        .env(CHILD_ROLE, role)
        .env_remove(ENV_DB_PATH)
        .stdout(Stdio::null());
    command
}

fn spawn_on(role: &str, path: &Path) -> Child {
    child(role).env(CHILD_PATH, path).spawn().unwrap()
}

/// Does nothing unless [`child`] started this process.
#[test]
fn child_process() {
    let Ok(role) = std::env::var(CHILD_ROLE) else {
        return;
    };
    let path = || PathBuf::from(std::env::var_os(CHILD_PATH).unwrap());
    match role.as_str() {
        "env-unset" => assert_eq!(validate_env_path().unwrap(), None),
        "env-valid" => assert!(validate_env_path().unwrap().unwrap().is_absolute()),
        "env-invalid" => assert_code(validate_env_path(), error_code::UNSAFE_PATH),
        "write-blocked" => assert_eq!(
            try_write_lock(&path()).unwrap_err().sqlite_error_code(),
            Some(ErrorCode::DatabaseBusy)
        ),
        "write-allowed" => try_write_lock(&path()).unwrap(),
        "claim" => tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(claim_repeatedly(&open_store(&path()))),
        role => panic!("unknown role {role}"),
    }
}

fn try_write_lock(path: &Path) -> rusqlite::Result<()> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.busy_timeout(Duration::from_millis(100))?;
    conn.execute_batch("BEGIN IMMEDIATE; ROLLBACK;")
}

const CLAIMS: i64 = 10;

async fn claim_repeatedly(store: &ReviewHistoryStore) {
    for _ in 0..CLAIMS {
        store.begin_app_sync(APP, None, None).await.unwrap();
    }
}

#[test]
fn environment_override_must_be_absolute_and_normalized() {
    let run = |role: &str, value: Option<&str>| {
        let mut command = child(role);
        if let Some(value) = value {
            command.env(ENV_DB_PATH, value);
        }
        assert!(command.status().unwrap().success(), "{role} {value:?}");
    };
    run("env-unset", None);
    run("env-unset", Some(""));
    if cfg!(unix) {
        run("env-valid", Some("/data/asc/reviews.sqlite3"));
        for value in [
            "reviews.sqlite3",
            "./reviews.sqlite3",
            "/reviews.sqlite3",
            "/data/../reviews.sqlite3",
            "/data/./reviews.sqlite3",
            "/data//reviews.sqlite3",
            "/data/reviews/",
            "/data/..",
            "/",
        ] {
            run("env-invalid", Some(value));
        }
    }
}

/// Closing any descriptor of a database file would release the locks that this
/// process holds, and let another process write into the open transaction.
#[tokio::test]
async fn path_checks_keep_the_locks_of_other_connections() {
    let fixture = Fixture::new();
    fixture.sync(vec![review("r1", 1, DAY_1)], DAY_1).await;
    let writer = fixture.sql();
    writer
        .execute_batch("BEGIN IMMEDIATE; UPDATE customer_reviews SET title = 'pending';")
        .unwrap();
    assert!(
        spawn_on("write-blocked", fixture.path())
            .wait()
            .unwrap()
            .success()
    );
    // Both open sequences run while the lock is held. The write gives up.
    assert_eq!(fixture.review("r1").await.title.unwrap(), "title r1");
    let blocked = fixture.store.begin_app_sync(APP, None, None).await;
    assert!(
        blocked
            .unwrap_err()
            .to_string()
            .starts_with("review_history_db_error: ")
    );
    assert!(
        spawn_on("write-blocked", fixture.path())
            .wait()
            .unwrap()
            .success()
    );
    writer.execute_batch("COMMIT").unwrap();
    assert!(
        spawn_on("write-allowed", fixture.path())
            .wait()
            .unwrap()
            .success()
    );
    assert_eq!(fixture.review("r1").await.title.unwrap(), "pending");
}

#[tokio::test]
async fn processes_can_create_and_write_one_database_together() {
    let fixture = Fixture::new();
    let mut children: Vec<Child> = (0..3).map(|_| spawn_on("claim", fixture.path())).collect();
    claim_repeatedly(&fixture.store).await;
    for child in &mut children {
        assert!(child.wait().unwrap().success());
    }
    assert_eq!(fixture.state().await.sync_generation, 4 * CLAIMS);
    let integrity: String = fixture.scalar("PRAGMA integrity_check");
    assert_eq!(integrity, "ok");
}

// Migration and identity

#[tokio::test]
async fn migration_runs_once_and_keeps_data() {
    let fixture = Fixture::new();
    fixture.sync(vec![review("r1", 5, DAY_1)], DAY_1).await;
    let schema = "SELECT group_concat(name || sql, ';') FROM
                  (SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name)";
    let before: String = fixture.scalar(schema);
    // A new handle opens and inspects the database again.
    let reopened = open_store(fixture.path());
    let lease = reopened.begin_app_sync(APP, None, None).await.unwrap();
    assert_eq!(lease.generation, 2);
    assert_eq!(fixture.scalar::<String>(schema), before);
    assert_eq!(fixture.scalar::<i64>("PRAGMA user_version"), 1);
    assert_eq!(fixture.scalar::<String>("PRAGMA journal_mode"), "wal");
    assert_eq!(
        ids(&fixture.history(HistoryQuery::default()).await.reviews),
        ["r1"]
    );
    let meta =
        |key| fixture.scalar::<String>(&format!("SELECT value FROM db_meta WHERE key = '{key}'"));
    assert_eq!(meta("schema_app"), SCHEMA_APP_ID);
    assert_eq!(meta("credential_fingerprint"), fingerprint('a'));
    assert_eq!(meta("profile_key"), "a".repeat(16));
}

/// Both open sequences must refuse the file and leave it, and its directory, alone.
async fn assert_refused_untouched(fixture: &Fixture, code: &str) {
    let directory = fixture.path().parent().unwrap();
    let listing = || {
        let mut names: Vec<_> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    let (bytes, names) = (std::fs::read(fixture.path()).unwrap(), listing());
    let write = fixture.store.begin_app_sync(APP, None, None).await;
    assert_code(write, code);
    let read = fixture.store.query_inbox(InboxQuery::default()).await;
    assert_code(read, code);
    assert!(std::fs::read(fixture.path()).unwrap() == bytes, "modified");
    assert_eq!(listing(), names);
}

/// A database in rollback-journal mode, as another application would leave it.
fn foreign_database(sql: &str) -> Fixture {
    let fixture = Fixture::new();
    private_directory(fixture.path().parent().unwrap());
    private_file(fixture.path(), b"");
    fixture.sql().execute_batch(sql).unwrap();
    fixture
}

#[tokio::test]
async fn foreign_and_unsupported_databases_are_refused_untouched() {
    let unrecognized = error_code::DB_UNRECOGNIZED_SCHEMA;
    let unsupported = error_code::DB_VERSION_UNSUPPORTED;
    for (sql, code) in [
        ("CREATE TABLE notes (text TEXT);", unrecognized),
        ("PRAGMA user_version = 2;", unsupported),
        ("PRAGMA user_version = -1;", unsupported),
        (
            "CREATE TABLE notes (text TEXT); PRAGMA user_version = 1;",
            unrecognized,
        ),
        (
            "CREATE TABLE db_meta (other TEXT); PRAGMA user_version = 1;",
            unrecognized,
        ),
        (
            "CREATE TABLE db_meta (key TEXT, value TEXT); PRAGMA user_version = 1;
             INSERT INTO db_meta VALUES ('schema_app', 'something-else');",
            unrecognized,
        ),
        (
            "CREATE TABLE db_meta (key TEXT, value TEXT); PRAGMA user_version = 1;
             INSERT INTO db_meta VALUES ('schema_app', 'asc-mcp-customer-reviews');",
            unrecognized,
        ),
        (
            "CREATE TABLE db_meta (key TEXT, value TEXT); PRAGMA user_version = 1;
             INSERT INTO db_meta VALUES ('schema_app', 'asc-mcp-customer-reviews'),
                                        ('credential_fingerprint', 'someone else');",
            error_code::DB_PROFILE_MISMATCH,
        ),
    ] {
        assert_refused_untouched(&foreign_database(sql), code).await;
    }
}

#[tokio::test]
async fn damaged_files_are_reported_without_their_contents() {
    let fixture = foreign_database("");
    std::fs::write(fixture.path(), "secret text, not a database. ".repeat(100)).unwrap();
    assert_refused_untouched(&fixture, error_code::DB_CORRUPT).await;
    let error = fixture.store.begin_app_sync(APP, None, None).await;
    assert!(!error.unwrap_err().to_string().contains("secret"));
}

#[tokio::test]
async fn another_credential_cannot_open_the_history() {
    let fixture = Fixture::new();
    fixture.sync(vec![review("r1", 5, DAY_1)], DAY_1).await;
    let bytes = std::fs::read(fixture.path()).unwrap();
    let other = ReviewHistoryStore::from_path(fixture.path().to_owned(), fingerprint('b'));
    let mismatch = error_code::DB_PROFILE_MISMATCH;
    assert_code(other.begin_app_sync(APP, None, None).await, mismatch);
    assert_code(other.query_history(HistoryQuery::default()).await, mismatch);
    assert_code(other.get_summary(SummaryQuery::default()).await, mismatch);
    let target = AcknowledgeTarget::ByIds {
        app_id: None,
        authorized_app_ids: None,
        review_ids: strings(&["r1"]),
        as_of: None,
    };
    assert_code(other.acknowledge(target, DAY_1.into()).await, mismatch);
    assert!(std::fs::read(fixture.path()).unwrap() == bytes, "modified");
    assert_eq!(fixture.review("r1").await.acknowledged_at, None);
}

#[tokio::test]
async fn reads_never_create_a_database() {
    let fixture = Fixture::new();
    let store = &fixture.store;
    let inbox = store.query_inbox(InboxQuery::default()).await.unwrap();
    assert_eq!((inbox.total_matching, inbox.has_more), (0, false));
    let history = fixture.history(HistoryQuery::default()).await;
    assert_eq!((history.total, history.limit), (0, 50));
    let summary = store.get_summary(SummaryQuery::default()).await.unwrap();
    assert_eq!(summary, SummaryResult::default());
    assert!(
        store
            .get_sync_states(&[APP.into()])
            .await
            .unwrap()
            .is_empty()
    );
    let page = [review("r1", 1, DAY_1)];
    assert!(!store.has_unchanged_page(APP, &page).await.unwrap());
    let none = HashSet::new();
    let stale = store.find_stale_unanswered_review_ids(APP, &none, &none, 5);
    assert_eq!(stale.await.unwrap(), (Vec::new(), false));
    assert_eq!(std::fs::read_dir(fixture.dir.path()).unwrap().count(), 0);

    // An empty file is a database whose creator has not finished.
    let unfinished = foreign_database("");
    let history = unfinished.history(HistoryQuery::default()).await;
    assert_eq!(history.total, 0);
    unfinished.sync(vec![review("r1", 1, DAY_1)], DAY_1).await;
}

#[cfg(not(unix))]
fn private_directory(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
}
#[cfg(not(unix))]
fn private_file(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap();
}
#[cfg(unix)]
use unix::{private_directory, private_file};

#[cfg(unix)]
mod unix {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
    }

    fn chmod(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    pub fn private_directory(path: &Path) {
        fs::create_dir_all(path).unwrap();
        chmod(path, 0o700);
    }

    pub fn private_file(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).unwrap();
        chmod(path, 0o600);
    }

    async fn assert_both_refuse(store: &ReviewHistoryStore, code: &str) {
        assert_code(store.begin_app_sync(APP, None, None).await, code);
        assert_code(store.query_inbox(InboxQuery::default()).await, code);
    }

    #[tokio::test]
    async fn new_directories_and_files_are_private() {
        let fixture = Fixture::new();
        let path = fixture.dir.path().join("a/b/reviews.sqlite3");
        let store = open_store(&path);
        store.begin_app_sync(APP, None, None).await.unwrap();
        assert_eq!(mode(&fixture.dir.path().join("a")), 0o700);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(mode(&path), 0o600);

        // The companions exist while a connection is open.
        let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
        conn.execute_batch("UPDATE sync_state SET last_error = 'x'")
            .unwrap();
        assert_eq!(mode(&sidecar(&path, "-wal")), 0o600);
        assert_eq!(mode(&sidecar(&path, "-shm")), 0o600);
        drop(conn);
        // No temporary file of the creation is left.
        let names = fs::read_dir(path.parent().unwrap()).unwrap();
        assert!(
            names
                .map(|entry| entry.unwrap().file_name())
                .all(|name| { name.to_str().unwrap().starts_with("reviews.sqlite3") })
        );
    }

    #[tokio::test]
    async fn existing_directories_keep_their_mode() {
        let fixture = Fixture::new();
        let parent = fixture.path().parent().unwrap();
        fs::create_dir(parent).unwrap();
        chmod(parent, 0o755);
        fixture.sync(Vec::new(), DAY_1).await;
        assert_eq!(mode(parent), 0o755);
        for shared in [0o775, 0o757] {
            chmod(parent, shared);
            assert_both_refuse(&fixture.store, error_code::UNSAFE_PARENT_DIR).await;
            assert_eq!(mode(parent), shared);
        }
    }

    #[tokio::test]
    async fn exposed_files_are_refused_and_not_repaired() {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let fixture = Fixture::new();
            fixture.sync(Vec::new(), DAY_1).await;
            let path = sidecar(fixture.path(), suffix);
            if !path.exists() {
                private_file(&path, b"");
            }
            chmod(&path, 0o640);
            assert_both_refuse(&fixture.store, error_code::UNSAFE_PERMISSIONS).await;
            assert_eq!(mode(&path), 0o640, "{suffix}");
        }
    }

    #[tokio::test]
    async fn symlinks_and_special_files_are_refused() {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let fixture = Fixture::new();
            fixture.sync(Vec::new(), DAY_1).await;
            let path = sidecar(fixture.path(), suffix);
            let outside = fixture.dir.path().join("outside");
            if path.exists() {
                fs::rename(&path, &outside).unwrap();
            } else {
                private_file(&outside, b"");
            }
            symlink(&outside, &path).unwrap();
            assert_both_refuse(&fixture.store, error_code::UNSAFE_PATH).await;
            fs::remove_file(&path).unwrap();
            fs::create_dir(&path).unwrap();
            assert_both_refuse(&fixture.store, error_code::UNSAFE_PATH).await;
        }
    }

    #[tokio::test]
    async fn dangling_and_directory_symlinks_are_not_followed() {
        let fixture = Fixture::new();
        let parent = fixture.path().parent().unwrap();
        private_directory(parent);
        let outside = fixture.dir.path().join("outside");
        symlink(&outside, fixture.path()).unwrap();
        assert_both_refuse(&fixture.store, error_code::UNSAFE_PATH).await;
        assert!(!outside.exists());

        let link = fixture.dir.path().join("link");
        symlink(parent, &link).unwrap();
        for path in [link.join("db.sqlite3"), link.join("deeper/db.sqlite3")] {
            assert_both_refuse(&open_store(&path), error_code::UNSAFE_PATH).await;
        }
        assert!(!parent.join("db.sqlite3").exists());
        assert!(!parent.join("deeper").exists());
    }

    #[tokio::test]
    async fn relative_and_unnormalized_paths_are_refused() {
        let fixture = Fixture::new();
        for path in [
            PathBuf::from("reviews.sqlite3"),
            fixture.dir.path().join("state/../reviews.sqlite3"),
        ] {
            assert_both_refuse(&open_store(&path), error_code::UNSAFE_PATH).await;
        }
        assert!(!Path::new("reviews.sqlite3").exists());
    }

    /// A refused database keeps the log that its owner left behind.
    #[tokio::test]
    async fn refused_databases_are_not_checkpointed() {
        let source = Fixture::new();
        source.sync(vec![review("r1", 1, DAY_1)], DAY_1).await;
        let owner = source.sql();
        owner
            .execute_batch("UPDATE customer_reviews SET title = 'only in the log'")
            .unwrap();
        // A copy of the live files is what a crash would have left. Copying
        // drops the locks of `owner`, which has no transaction open.
        let copy = Fixture::new();
        private_directory(copy.path().parent().unwrap());
        for suffix in ["", "-wal"] {
            fs::copy(sidecar(source.path(), suffix), sidecar(copy.path(), suffix)).unwrap();
        }
        drop(owner);
        let files = || ["", "-wal"].map(|s| fs::read(sidecar(copy.path(), s)).unwrap());
        let before = files();
        assert!(!before[1].is_empty());
        let other = ReviewHistoryStore::from_path(copy.path().to_owned(), fingerprint('b'));
        assert_both_refuse(&other, error_code::DB_PROFILE_MISMATCH).await;
        assert!(files() == before, "modified");
        // Its owner still recovers everything.
        let title = copy.review("r1").await.title;
        assert_eq!(title.unwrap(), "only in the log");
    }
}

// Sync

#[tokio::test]
async fn revisions_follow_every_change_and_edits_reset_the_acknowledgement() {
    let fixture = Fixture::new();
    let stats = fixture.sync(vec![review("r1", 1, DAY_1)], DAY_1).await;
    assert_eq!((stats.new_reviews, stats.updated_reviews), (1, 0));
    fixture.ack(&["r1"], None).await;

    // A response alone is not news from the customer.
    let mut answered = review("r1", 1, DAY_1);
    answered.response = response("p1", "Thanks", "PENDING_PUBLISH");
    let stats = fixture.sync(vec![answered.clone()], DAY_2).await;
    assert_eq!((stats.updated_reviews, stats.rating_changes), (1, 0));
    assert_eq!(
        (stats.unanswered_count, stats.pending_response_count),
        (0, 1)
    );
    let stored = fixture.review("r1").await;
    assert_eq!(stored.acknowledged_at.as_deref(), Some(DAY_3));
    assert_eq!(stored.updated_at, DAY_2);

    // Nothing changed: no revision, and `updated_at` stays.
    let stats = fixture.sync(vec![answered.clone()], DAY_3).await;
    assert_eq!(stats.updated_reviews, 0);
    let stored = fixture.review("r1").await;
    assert_eq!(
        (stored.updated_at.as_str(), stored.last_synced_at.as_str()),
        (DAY_2, DAY_3)
    );
    assert_eq!(stored.first_seen_at, DAY_1);

    let mut raised = answered.clone();
    raised.rating = 5;
    let stats = fixture.sync(vec![raised.clone()], DAY_3).await;
    assert_eq!((stats.updated_reviews, stats.rating_changes), (1, 1));
    assert_eq!(fixture.review("r1").await.acknowledged_at, None);

    let mut edited = raised.clone();
    edited.body = Some("better".into());
    fixture.sync(vec![edited.clone()], DAY_3).await;
    edited.title = None;
    edited.response = response("p1", "Thanks", "PUBLISHED");
    fixture.sync(vec![edited], DAY_3).await;

    let revisions = fixture.review("r1").await.revisions.unwrap();
    let kinds: Vec<&str> = revisions.iter().map(|r| r.change_kind.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "response_changed",
            "rating_changed",
            "review_edited",
            "review_and_response_changed"
        ]
    );
    assert_eq!((revisions[1].prev_rating, revisions[1].new_rating), (1, 5));
    assert_eq!(revisions[2].prev_body.as_deref(), Some("body"));
    assert_eq!(revisions[2].new_body.as_deref(), Some("better"));
    assert_eq!(revisions[3].new_title, None);
    assert_eq!(
        revisions[3].new_response_state.as_deref(),
        Some("PUBLISHED")
    );
    assert!(revisions.is_sorted_by(|a, b| a.detected_at < b.detected_at));
}

#[tokio::test]
async fn a_bare_response_link_keeps_the_stored_details() {
    let fixture = Fixture::new();
    let mut incoming = review("r1", 2, DAY_1);
    incoming.response = response("p1", "Thanks", "PUBLISHED");
    fixture.sync(vec![incoming.clone()], DAY_1).await;
    incoming.response = ResponseUpdate::LinkOnly { id: "p1".into() };
    let page = [incoming.clone()];
    assert!(fixture.store.has_unchanged_page(APP, &page).await.unwrap());
    let stats = fixture.sync(vec![incoming.clone()], DAY_2).await;
    assert_eq!(stats.updated_reviews, 0);
    let stored = fixture.review("r1").await;
    assert_eq!(stored.response_body.as_deref(), Some("Thanks"));
    assert_eq!(stored.revisions, Some(Vec::new()));

    // Another response is a change, and the old details are not its own.
    incoming.response = ResponseUpdate::LinkOnly { id: "p2".into() };
    fixture.sync(vec![incoming], DAY_3).await;
    let stored = fixture.review("r1").await;
    assert_eq!(stored.response_id.as_deref(), Some("p2"));
    assert_eq!((stored.response_body, stored.response_state), (None, None));
    assert_eq!(stored.revisions.unwrap().len(), 1);
}

#[tokio::test]
async fn an_older_sync_cannot_overwrite_a_newer_one() {
    let fixture = Fixture::new();
    let store = &fixture.store;
    let claim = || store.begin_app_sync(APP, Some("App".into()), None);
    let slow = claim().await.unwrap();
    assert_eq!((slow.generation, slow.prior.is_none()), (1, true));
    let fast = claim().await.unwrap();
    assert_eq!(fast.generation, 2);
    assert_eq!(fast.prior.unwrap().last_synced_at, None);

    let newer = commit(APP, 2, vec![review("r1", 5, DAY_1)], DAY_2);
    let outcome = store.commit_app_sync(newer).await.unwrap();
    assert!(matches!(outcome, CommitOutcome::Committed(_)));
    let state = fixture.state().await;

    let older = commit(
        APP,
        1,
        vec![review("r1", 1, DAY_1), review("r2", 1, DAY_1)],
        DAY_3,
    );
    let outcome = store.commit_app_sync(older).await.unwrap();
    assert_eq!(outcome, CommitOutcome::Superseded);
    let error = store.record_app_sync_error(APP, 1, Some("Old".into()), None, "late");
    assert!(!error.await.unwrap());
    assert_eq!(fixture.state().await, state);
    let history = fixture.history(HistoryQuery::default()).await;
    assert_eq!((history.total, history.reviews[0].rating), (1, 5));

    // The current claim records its error, cut to 500 characters.
    let long = "é".repeat(600);
    let error = store.record_app_sync_error(APP, 2, None, None, &long);
    assert!(error.await.unwrap());
    let failed = fixture.state().await;
    assert_eq!(failed.last_error.unwrap().chars().count(), 500);
    assert_eq!(failed.last_synced_at.as_deref(), Some(DAY_2));
    fixture.sync(Vec::new(), DAY_3).await;
    assert_eq!(fixture.state().await.last_error, None);

    // An app that was never claimed has no generation to commit.
    let unclaimed = commit(OTHER_APP, 0, Vec::new(), DAY_1);
    let outcome = store.commit_app_sync(unclaimed).await.unwrap();
    assert_eq!(outcome, CommitOutcome::Superseded);
}

#[tokio::test]
async fn failed_commits_roll_back_completely() {
    let fixture = Fixture::new();
    fixture.sync(vec![review("r1", 5, DAY_1)], DAY_1).await;
    let store = &fixture.store;
    let lease = store.begin_app_sync(OTHER_APP, None, None).await.unwrap();
    let stolen = vec![review("r2", 1, DAY_1), review("r1", 1, DAY_1)];
    let conflict = store.commit_app_sync(commit(OTHER_APP, lease.generation, stolen, DAY_2));
    assert_code(conflict.await, error_code::APP_OWNERSHIP_CONFLICT);

    let mut invalid = review("r3", 9, DAY_1);
    invalid.title = Some("private text".into());
    let reviews = vec![review("r2", 1, DAY_1), invalid];
    let failed = store.commit_app_sync(commit(OTHER_APP, lease.generation, reviews, DAY_2));
    let error = failed.await.unwrap_err().to_string();
    assert!(error.starts_with("review_history_db_error: "), "{error}");
    assert!(
        !error.contains("private") && !error.contains("CHECK"),
        "{error}"
    );

    let history = fixture.history(HistoryQuery::default()).await;
    assert_eq!(
        (ids(&history.reviews), history.reviews[0].rating),
        (strings(&["r1"]), 5)
    );
    assert_eq!(
        fixture.scalar::<i64>("SELECT COUNT(*) FROM rating_snapshots"),
        1
    );
}

#[tokio::test]
async fn the_first_occurrence_of_a_review_wins() {
    let fixture = Fixture::new();
    let batch = vec![review("r1", 5, DAY_1), review("r1", 1, DAY_1)];
    let stats = fixture.sync(batch, DAY_1).await;
    assert_eq!(
        (stats.new_reviews, stats.updated_reviews, stats.total_stored),
        (1, 0, 1)
    );
    assert_eq!(fixture.review("r1").await.rating, 5);
}

#[tokio::test]
async fn removed_reviews_disappear_everywhere_and_can_return() {
    let fixture = Fixture::new();
    let all = || {
        vec![
            review("r1", 5, DAY_1),
            review("r2", 1, DAY_1),
            review("r3", 3, DAY_1),
        ]
    };
    fixture.full_sync(all(), DAY_1).await;
    let mut raised = review("r2", 2, DAY_1);
    raised.title = Some("unique".into());
    fixture.sync(vec![raised.clone()], DAY_1).await;

    // A partial scan proves nothing about the reviews it did not reach.
    let stats = fixture
        .sync_with(APP, vec![review("r1", 5, DAY_1)], DAY_2, |commit| {
            commit.full_scan_completed = true;
            commit.hit_page_limit = true;
        })
        .await;
    assert_eq!((stats.removed_reviews, stats.total_stored), (0, 3));

    // One is missing from a complete scan, one was answered with 404.
    let kept = vec![review("r1", 5, DAY_1)];
    let stats = fixture
        .sync_with(APP, kept, DAY_2, |commit| {
            commit.full_scan_completed = true;
            commit.explicitly_removed_ids = strings(&["r3", "unknown"]);
        })
        .await;
    assert_eq!((stats.removed_reviews, stats.total_stored), (2, 1));
    assert_eq!(stats.avg_rating, Some(5.0));

    let store = &fixture.store;
    let inbox = store.query_inbox(InboxQuery::default()).await.unwrap();
    assert_eq!(
        (
            inbox.total_matching,
            inbox.per_app_counts[0].unacknowledged_count
        ),
        (1, 1)
    );
    assert_eq!(fixture.history(HistoryQuery::default()).await.total, 1);
    assert!(fixture.search("unique").await.is_empty());
    let summary = store.get_summary(SummaryQuery::default()).await.unwrap();
    assert_eq!(summary.overall.total_reviews, 1);
    assert!(summary.recent_rating_changes.is_empty());
    assert_eq!(
        fixture.ack(&["r2"], None).await.not_found_review_ids,
        ["r2"]
    );
    assert!(
        !store
            .has_unchanged_page(APP, std::slice::from_ref(&raised))
            .await
            .unwrap()
    );
    let none = HashSet::new();
    let stale = store.find_stale_unanswered_review_ids(APP, &none, &none, 9);
    assert_eq!(stale.await.unwrap().0, ["r1"]);
    let last: i64 = fixture
        .scalar("SELECT total_reviews FROM rating_snapshots ORDER BY snapshot_date DESC LIMIT 1");
    assert_eq!(last, 1);

    let before = inbox.as_of;
    let stats = fixture.sync(vec![raised], DAY_2).await;
    assert_eq!((stats.new_reviews, stats.updated_reviews), (0, 1));
    let returned = fixture.review("r2").await;
    assert!(returned.updated_at > before);
    assert_eq!(returned.revisions.unwrap().len(), 1);
}

#[tokio::test]
async fn sync_state_tracks_completeness_and_coverage() {
    let fixture = Fixture::new();
    // The first scan stops at the page limit.
    let mut undated = review("r9", 3, DAY_3);
    undated.created_at_is_fallback = true;
    let batch = vec![undated, review("r3", 3, DAY_2), review("r2", 3, DAY_1)];
    let stats = fixture
        .sync_with(APP, batch, DAY_3, |commit| commit.hit_page_limit = true)
        .await;
    assert!(!stats.history_complete);
    let state = fixture.state().await;
    assert_eq!(state.newest_created_at.as_deref(), Some(DAY_2));
    assert_eq!(state.covered_since.as_deref(), Some(DAY_1));
    assert_eq!(state.last_full_sync_at, None);
    assert_eq!(
        (state.total_synced, state.last_synced_at.as_deref()),
        (3, Some(DAY_3))
    );

    // A clean incremental sync keeps the coverage but does not complete it.
    let stats = fixture.sync(vec![review("r3", 3, DAY_2)], DAY_3).await;
    assert!(!stats.history_complete);
    assert_eq!(fixture.state().await.covered_since.as_deref(), Some(DAY_1));

    let oldest = "2020-01-01T00:00:00.000Z";
    let batch = vec![
        review("r3", 3, DAY_2),
        review("r2", 3, DAY_1),
        review("r1", 3, oldest),
    ];
    let stats = fixture.full_sync(batch, DAY_3).await;
    assert!(stats.history_complete);
    let state = fixture.state().await;
    assert_eq!(state.covered_since.as_deref(), Some(oldest));
    assert_eq!(state.last_full_sync_at.as_deref(), Some(DAY_3));

    let later = "2026-12-10T00:00:00.000Z";
    let stats = fixture.sync(vec![review("r4", 3, DAY_3)], later).await;
    assert!(stats.history_complete);
    let state = fixture.state().await;
    assert_eq!(state.last_full_sync_at.as_deref(), Some(DAY_3));
    assert_eq!(state.newest_created_at.as_deref(), Some(DAY_3));

    // Cut off before it reached the known reviews: there may be a gap.
    let stats = fixture
        .sync_with(APP, vec![review("r5", 3, later)], later, |commit| {
            commit.hit_deadline = true;
        })
        .await;
    assert!(!stats.history_complete);
    assert_eq!(fixture.state().await.covered_since.as_deref(), Some(later));
}

#[tokio::test]
async fn unchanged_pages_and_stale_reviews_are_recognized() {
    let fixture = Fixture::new();
    let mut published = review("r3", 3, DAY_1);
    published.response = response("p3", "Hi", "PUBLISHED");
    let mut pending = review("r4", 3, DAY_1);
    pending.response = response("p4", "Hi", "PENDING_PUBLISH");
    let page = vec![
        review("r1", 1, DAY_2),
        review("r2", 2, DAY_1),
        published,
        pending,
    ];
    fixture.sync(page.clone(), DAY_2).await;
    let store = &fixture.store;
    assert!(store.has_unchanged_page(APP, &page).await.unwrap());
    assert!(!store.has_unchanged_page(OTHER_APP, &page).await.unwrap());
    let mut edited = page.clone();
    edited[3].body = None;
    assert!(!store.has_unchanged_page(APP, &edited).await.unwrap());
    edited[3] = review("new", 1, DAY_1);
    assert!(!store.has_unchanged_page(APP, &edited).await.unwrap());

    let set = |ids: &[&str]| -> HashSet<String> { strings(ids).into_iter().collect() };
    let find = async |seen: &[&str], fetched: &[&str], limit| {
        store
            .find_stale_unanswered_review_ids(APP, &set(seen), &set(fetched), limit)
            .await
            .unwrap()
    };
    assert_eq!(
        find(&[], &[], 9).await,
        (strings(&["r1", "r2", "r4"]), false)
    );
    assert_eq!(find(&["r1"], &["r4"], 1).await, (strings(&["r2"]), false));
    assert_eq!(find(&[], &[], 2).await, (strings(&["r1", "r2"]), true));
}

/// Its state is unknown, which must not pass for published.
#[tokio::test]
async fn a_response_that_was_only_linked_is_refreshed_until_published() {
    let fixture = Fixture::new();
    let mut incoming = review("r1", 2, DAY_1);
    incoming.response = ResponseUpdate::LinkOnly { id: "p1".into() };
    fixture.sync(vec![incoming.clone()], DAY_1).await;
    let stored = fixture.review("r1").await;
    assert_eq!(stored.response_id.as_deref(), Some("p1"));
    assert_eq!(stored.response_state, None);

    let none = HashSet::new();
    let find = || {
        fixture
            .store
            .find_stale_unanswered_review_ids(APP, &none, &none, 9)
    };
    assert_eq!(find().await.unwrap(), (strings(&["r1"]), false));

    incoming.response = response("p1", "Thanks", "PUBLISHED");
    let stats = fixture.sync(vec![incoming], DAY_2).await;
    assert_eq!(stats.updated_reviews, 1);
    let stored = fixture.review("r1").await;
    assert_eq!(stored.response_state.as_deref(), Some("PUBLISHED"));
    assert_eq!(stored.response_body.as_deref(), Some("Thanks"));
    assert_eq!(find().await.unwrap(), (Vec::new(), false));
}

// Search

#[tokio::test]
async fn search_uses_words_or_substrings_by_script() {
    let fixture = Fixture::new();
    fixture
        .sync(
            vec![
                with_body("ascii", "The app crashes on launch, 100% of the time"),
                with_body("latin", "Très bon café"),
                with_body("cyrillic", "Отличное приложение"),
                with_body("greek", "Πολύ καλή εφαρμογή"),
                with_body("arabic", "تطبيق رائع جدا"),
                with_body("japanese", "このアプリは最高です"),
                with_body("chinese", "这个应用程序很好用"),
                with_body("korean", "앱이자주종료됩니다"),
                with_body("thai", "แอปนี้ดีมาก"),
                with_body("emoji", "love it 🎉🎉 ★1 ???"),
                with_body("escapes", r"path C:\temp snake_case"),
            ],
            DAY_1,
        )
        .await;
    for (text, expected) in [
        // Words and prefixes, in any order and case.
        ("CRASH", "ascii"),
        ("launch crashes", "ascii"),
        ("cafe", "latin"),
        ("прилож", "cyrillic"),
        ("καλή", "greek"),
        ("رائع", "arabic"),
        // Substrings, where a word index would find nothing.
        ("最高", "japanese"),
        ("アプリ 最高", "japanese"),
        ("应用", "chinese"),
        ("자주", "korean"),
        ("ดีมาก", "thai"),
        ("🎉", "emoji"),
        ("???", "emoji"),
        ("★1", "emoji"),
        // LIKE wildcards are literal.
        ("🎉 %", ""),
        ("最_", ""),
        ("%", "ascii"),
        ("_", "escapes"),
        ("\\", "escapes"),
        ("snake_case", "escapes"),
        // A word index has no substrings, and every token must match.
        ("rashes", ""),
        ("launch missing", ""),
        ("最高 missing", ""),
    ] {
        let expected: Vec<&str> = Some(expected)
            .into_iter()
            .filter(|e| !e.is_empty())
            .collect();
        assert_eq!(fixture.search(text).await, expected, "{text}");
    }
    // Every searched column, and text without any token.
    assert_eq!(fixture.search("nick").await.len(), 11);
    assert_eq!(fixture.search("title").await.len(), 11);
    assert_eq!(fixture.search("  ").await.len(), 11);
}

#[tokio::test]
async fn search_text_is_never_an_operator() {
    let fixture = Fixture::new();
    fixture
        .sync(
            vec![with_body("a", "alpha"), with_body("b", "beta or gamma")],
            DAY_1,
        )
        .await;
    for (text, expected) in [
        ("alpha OR beta", NOTHING),
        ("beta OR gamma", &["b"]),
        ("alpha NOT beta", &[]),
        ("NOT", &[]),
        ("alpha AND", &[]),
        ("NEAR(alpha beta)", &[]),
        ("body:alpha", &[]),
        ("^alpha", &["a"]),
        ("alph*", &[]),
        ("\"alpha", &["a"]),
        ("\"alpha\" OR \"beta\"", &[]),
        ("(alpha)", &["a"]),
        ("-alpha", &["a"]),
        ("alpha\0", &["a"]),
        ("') OR 1=1 --", &[]),
        ("{title body}: alpha", &[]),
        ("\"", &[]),
        ("'; DROP TABLE customer_reviews; --", &[]),
    ] {
        assert_eq!(fixture.search(text).await, expected, "{text:?}");
    }
    assert_eq!(fixture.history(HistoryQuery::default()).await.total, 2);
}

#[tokio::test]
async fn the_search_index_follows_changes_and_survives_vacuum() {
    let fixture = Fixture::new();
    let batch = vec![
        with_body("r1", "first"),
        with_body("r2", "second"),
        with_body("r3", "third"),
    ];
    fixture.sync(batch, DAY_1).await;
    // A sync without changes must not rewrite the index.
    let index = "SELECT group_concat(hex(block)) FROM customer_reviews_fts_data";
    let before: String = fixture.scalar(index);
    fixture.sync(vec![with_body("r2", "second")], DAY_2).await;
    assert_eq!(fixture.scalar::<String>(index), before);

    let mut edited = with_body("r2", "changed");
    edited.response = response("p", "answer", "PUBLISHED");
    fixture.sync(vec![edited], DAY_2).await;
    let conn = fixture.sql();
    conn.execute("DELETE FROM customer_reviews WHERE review_id = 'r1'", [])
        .unwrap();
    conn.execute_batch(
        "VACUUM;
         INSERT INTO customer_reviews_fts(customer_reviews_fts, rank) VALUES ('integrity-check', 1);",
    )
    .unwrap();
    drop(conn);
    for (text, expected) in [
        ("first", NOTHING),
        ("second", &[]),
        ("changed", &["r2"]),
        ("answer", &["r2"]),
        ("third", &["r3"]),
    ] {
        assert_eq!(fixture.search(text).await, expected, "{text}");
    }
}

#[tokio::test]
async fn long_queries_are_interrupted() {
    let fixture = Fixture::new();
    fixture.sync(Vec::new(), DAY_1).await;
    fixture
        .sql()
        .execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000)
             INSERT INTO customer_reviews
                 (review_id, app_id, rating, body, created_at, first_seen_at, last_synced_at, updated_at)
             SELECT 'r' || i, ?1, 3, '本文', ?2, ?2, ?2, ?2 FROM n",
            params![APP, DAY_1],
        )
        .unwrap();
    let query = HistoryQuery {
        search: Some("最高".into()),
        ..HistoryQuery::default()
    };
    assert_eq!(fixture.history(query.clone()).await.total, 0);
    let impatient = fixture.store.clone().with_search_timeout(Duration::ZERO);
    assert_code(
        impatient.query_history(query).await,
        error_code::QUERY_TIMEOUT,
    );
}

// Reads

#[tokio::test]
async fn filters_pages_and_app_scopes_apply_together() {
    let fixture = Fixture::new();
    let mut answered = review("a2", 2, DAY_2);
    answered.response = response("p", "Hi", "PUBLISHED");
    answered.territory = Some("USA".into());
    let own = vec![review("a3", 5, DAY_3), answered, review("a1", 1, DAY_1)];
    fixture.sync(own, DAY_3).await;
    fixture
        .sync_with(OTHER_APP, vec![review("b1", 1, DAY_2)], DAY_3, |_| ())
        .await;
    fixture.ack(&["a3"], None).await;

    let base = HistoryQuery::default;
    let text = |value: &str| Some(value.to_owned());
    let apps = |ids: &[&str]| Some(strings(ids));
    for (query, expected) in [
        (base(), &["a3", "a2", "b1", "a1"][..]),
        (
            HistoryQuery {
                app_id: text(APP),
                ..base()
            },
            &["a3", "a2", "a1"],
        ),
        (
            HistoryQuery {
                authorized_app_ids: apps(&[OTHER_APP]),
                ..base()
            },
            &["b1"],
        ),
        (
            HistoryQuery {
                authorized_app_ids: apps(&[APP, OTHER_APP]),
                min_rating: Some(2),
                ..base()
            },
            &["a3", "a2"],
        ),
        (
            HistoryQuery {
                authorized_app_ids: apps(&[]),
                ..base()
            },
            &[],
        ),
        (
            HistoryQuery {
                app_id: text(APP),
                authorized_app_ids: apps(&[OTHER_APP]),
                ..base()
            },
            &[],
        ),
        (
            HistoryQuery {
                authorized_app_ids: apps(&[OTHER_APP]),
                search: text("title"),
                ..base()
            },
            &["b1"],
        ),
        (
            HistoryQuery {
                max_rating: Some(1),
                ..base()
            },
            &["b1", "a1"],
        ),
        (
            HistoryQuery {
                territory: text("USA"),
                ..base()
            },
            &["a2"],
        ),
        (
            HistoryQuery {
                since: text(DAY_2),
                until: text(DAY_2),
                ..base()
            },
            &["a2", "b1"],
        ),
        (
            HistoryQuery {
                only_unacknowledged: true,
                ..base()
            },
            &["a2", "b1", "a1"],
        ),
        (
            HistoryQuery {
                only_unanswered: true,
                ..base()
            },
            &["a3", "b1", "a1"],
        ),
    ] {
        let result = fixture.history(query.clone()).await;
        assert_eq!(ids(&result.reviews), expected, "{query:?}");
        assert_eq!(result.total, expected.len());
        assert!(!result.has_more);
    }
    let page = fixture
        .history(HistoryQuery {
            limit: 2,
            offset: 1,
            ..base()
        })
        .await;
    assert_eq!(ids(&page.reviews), ["a2", "b1"]);
    assert_eq!(
        (page.total, page.returned_count, page.has_more),
        (4, 2, true)
    );
    assert!(page.reviews[0].revisions.is_none());
    let past = fixture
        .history(HistoryQuery {
            offset: 9,
            ..base()
        })
        .await;
    assert_eq!(
        (past.total, past.returned_count, past.has_more),
        (4, 0, false)
    );
}

#[tokio::test]
async fn the_inbox_counts_every_matching_app() {
    let fixture = Fixture::new();
    let mut long = review("a1", 1, DAY_1);
    long.body = Some("長".repeat(300));
    let mut answered = review("a2", 4, DAY_2);
    answered.response = response("p", "Hi", "PENDING_PUBLISH");
    fixture.sync(vec![answered, long], DAY_2).await;
    fixture
        .sync_with(OTHER_APP, vec![review("b1", 5, DAY_3)], DAY_3, |_| ())
        .await;
    let store = &fixture.store;

    let all = store.query_inbox(InboxQuery::default()).await.unwrap();
    assert_eq!((all.total_matching, all.returned_count), (3, 3));
    assert_eq!(all.reviews[0]["review_id"], "b1");
    assert_eq!(all.reviews[1]["response_body"], "Hi");
    assert!(all.reviews[0].get("revisions").is_none());

    let query = InboxQuery {
        max_rating: Some(4),
        limit: 1,
        offset: 1,
        output_mode: OutputMode::Compact,
        ..InboxQuery::default()
    };
    let page = store.query_inbox(query.clone()).await.unwrap();
    assert_eq!(
        (page.total_matching, page.returned_count, page.has_more),
        (2, 1, false)
    );
    let compact = &page.reviews[0];
    assert_eq!(
        compact["body_preview"].as_str().unwrap().chars().count(),
        200
    );
    assert_eq!(compact["unanswered"], true);
    assert_eq!(compact["acknowledged"], false);
    assert!(compact.get("body").is_none());
    assert_eq!(page.per_app_counts.len(), 1);
    let app = &page.per_app_counts[0];
    assert_eq!(
        (app.app_id.as_str(), app.app_name.as_deref()),
        (APP, Some("App 111"))
    );
    assert_eq!(
        (
            app.matching_count,
            app.unacknowledged_count,
            app.unanswered_count
        ),
        (2, 2, 1)
    );

    let foreign = InboxQuery {
        app_ids: Some(strings(&[APP, OTHER_APP])),
        authorized_app_ids: Some(strings(&[OTHER_APP])),
        ..InboxQuery::default()
    };
    let foreign = store.query_inbox(foreign).await.unwrap();
    assert_eq!(
        (foreign.total_matching, foreign.per_app_counts.len()),
        (1, 1)
    );

    fixture.ack(&["a1", "a2", "b1"], None).await;
    let empty = store.query_inbox(InboxQuery::default()).await.unwrap();
    assert_eq!((empty.total_matching, empty.has_more), (0, false));
    let read = InboxQuery {
        only_unacknowledged: false,
        only_unanswered: true,
        ..InboxQuery::default()
    };
    assert_eq!(store.query_inbox(read).await.unwrap().total_matching, 2);
}

#[tokio::test]
async fn summaries_compare_only_complete_snapshots() {
    let fixture = Fixture::new();
    let day = |ago: u64| {
        let date = chrono::Utc::now().date_naive() - chrono::Days::new(ago);
        format!("{date}T00:00:00.000Z")
    };
    let rated = |ratings: &[i64]| -> Vec<IncomingReview> {
        let reviews = ratings.iter().enumerate();
        reviews
            .map(|(i, rating)| review(&format!("r{i}"), *rating, DAY_1))
            .collect()
    };
    let summary = async |days| {
        let query = SummaryQuery {
            days,
            ..SummaryQuery::default()
        };
        fixture.store.get_summary(query).await.unwrap()
    };
    fixture.full_sync(rated(&[1]), &day(60)).await;
    // One complete snapshot in the window is not a trend.
    fixture.full_sync(rated(&[1, 2]), &day(20)).await;
    assert_eq!(summary(30).await.apps[0].rating_delta, None);
    // The later sync of a day replaces its snapshot.
    fixture.full_sync(rated(&[1, 2, 2]), &day(20)).await;
    fixture.full_sync(rated(&[5, 2, 3]), &day(10)).await;
    fixture
        .sync_with(APP, vec![review("r9", 5, DAY_1)], &day(5), |commit| {
            commit.hit_page_limit = true;
        })
        .await;

    let result = summary(30).await;
    let app = &result.apps[0];
    let points: Vec<_> = app
        .snapshots
        .iter()
        .map(|p| (p.total_reviews, p.avg_rating, p.history_complete))
        .collect();
    assert_eq!(
        points,
        [
            (3, Some(1.6667), true),
            (3, Some(3.3333), true),
            (4, Some(3.75), false)
        ]
    );
    assert_eq!(app.rating_delta, Some(1.6667));
    assert_eq!(summary(90).await.apps[0].rating_delta, Some(2.3333));
    assert_eq!((app.avg_rating, app.history_complete), (Some(3.75), false));
    let expected = RatingDistribution {
        one: 0,
        two: 1,
        three: 1,
        four: 0,
        five: 2,
    };
    assert_eq!(
        (&app.distribution, &result.overall.distribution),
        (&expected, &expected)
    );
    let changes: Vec<_> = result
        .recent_rating_changes
        .iter()
        .map(|c| (c.review_id.as_str(), c.prev_rating, c.new_rating))
        .collect();
    assert_eq!(changes, [("r2", 2, 3), ("r0", 1, 5)]);
}

#[tokio::test]
async fn summaries_respect_scopes_and_include_failed_apps() {
    let fixture = Fixture::new();
    fixture.sync(vec![review("a1", 1, DAY_1)], DAY_1).await;
    fixture.sync(vec![review("a1", 4, DAY_1)], DAY_2).await;
    let store = &fixture.store;
    let lease = store
        .begin_app_sync(OTHER_APP, Some("Other".into()), None)
        .await
        .unwrap();
    let failed = store.record_app_sync_error(OTHER_APP, lease.generation, None, None, "HTTP 404");
    assert!(failed.await.unwrap());

    let summary = store.get_summary(SummaryQuery::default()).await.unwrap();
    assert_eq!(
        (summary.overall.app_count, summary.overall.total_reviews),
        (2, 1)
    );
    assert_eq!(
        summary.apps[0].bundle_id.as_deref(),
        Some("com.example.111")
    );
    let other = &summary.apps[1];
    assert_eq!(
        (other.app_name.as_deref(), other.last_error.as_deref()),
        (Some("Other"), Some("HTTP 404"))
    );
    assert_eq!(
        (other.avg_rating, other.last_synced_at.as_deref()),
        (None, None)
    );
    assert_eq!(summary.recent_rating_changes.len(), 1);

    let scoped = SummaryQuery {
        app_ids: Some(strings(&[APP, OTHER_APP])),
        authorized_app_ids: Some(strings(&[OTHER_APP])),
        ..SummaryQuery::default()
    };
    let scoped = store.get_summary(scoped).await.unwrap();
    assert_eq!((scoped.apps.len(), scoped.overall.total_reviews), (1, 0));
    assert!(scoped.recent_rating_changes.is_empty());
    let none = SummaryQuery {
        recent_changes_limit: 0,
        ..SummaryQuery::default()
    };
    let none = store.get_summary(none).await.unwrap();
    assert!(none.recent_rating_changes.is_empty());
}

// Acknowledgement

#[tokio::test]
async fn acknowledging_by_id_reports_every_outcome() {
    let fixture = Fixture::new();
    fixture
        .sync(vec![review("a1", 1, DAY_1), review("a2", 1, DAY_1)], DAY_1)
        .await;
    fixture
        .sync_with(OTHER_APP, vec![review("b1", 1, DAY_1)], DAY_1, |_| ())
        .await;
    let as_of = fixture.history(HistoryQuery::default()).await.as_of;
    fixture.sync(vec![review("a2", 5, DAY_1)], DAY_1).await;

    let result = fixture
        .ack(&["zz", "a1", "a2", "a1", "zz"], Some(&as_of))
        .await;
    assert_eq!(
        (result.acknowledged_count, result.already_acknowledged_count),
        (1, 0)
    );
    assert_eq!(result.not_found_review_ids, ["zz"]);
    assert_eq!(result.changed_since_read, ["a2"]);
    assert_eq!(
        (result.acknowledged_at.as_str(), result.app_id),
        (DAY_3, None)
    );
    assert_eq!(fixture.review("a2").await.acknowledged_at, None);

    // Without `as_of` the caller accepts the current text.
    let result = fixture.ack(&["a1", "a2"], None).await;
    assert_eq!(
        (result.acknowledged_count, result.already_acknowledged_count),
        (1, 1)
    );

    // A review outside the scope looks like one that does not exist.
    for (app_id, authorized) in [(Some(APP), None), (None, Some(vec![APP.to_owned()]))] {
        let target = AcknowledgeTarget::ByIds {
            app_id: app_id.map(str::to_owned),
            authorized_app_ids: authorized,
            review_ids: strings(&["b1"]),
            as_of: None,
        };
        let result = fixture
            .store
            .acknowledge(target, DAY_3.into())
            .await
            .unwrap();
        assert_eq!(result.not_found_review_ids, ["b1"]);
    }
    assert_eq!(fixture.review("b1").await.acknowledged_at, None);
}

#[tokio::test]
async fn acknowledging_an_app_covers_only_what_was_read() {
    let fixture = Fixture::new();
    fixture
        .sync(vec![review("a2", 1, DAY_2), review("a1", 1, DAY_1)], DAY_2)
        .await;
    let inbox = fixture
        .store
        .query_inbox(InboxQuery::default())
        .await
        .unwrap();
    // Arrives after the read, from a sync that started long before it.
    fixture.sync(vec![review("late", 1, DAY_1)], DAY_1).await;
    let by_app = |authorized: Option<&[&str]>, before: &str| AcknowledgeTarget::ByApp {
        app_id: APP.into(),
        authorized_app_ids: authorized.map(strings),
        before: before.into(),
        as_of: inbox.as_of.clone(),
    };
    let ack = |target| fixture.store.acknowledge(target, DAY_3.into());

    let denied = ack(by_app(Some(&[OTHER_APP]), FAR_FUTURE)).await.unwrap();
    assert_eq!(
        (denied.acknowledged_count, denied.changed_since_read.len()),
        (0, 0)
    );
    let first = ack(by_app(None, DAY_1)).await.unwrap();
    assert_eq!(
        (first.acknowledged_count, first.app_id.as_deref()),
        (1, Some(APP))
    );
    assert_eq!(first.changed_since_read, ["late"]);
    let rest = ack(by_app(Some(&[APP]), FAR_FUTURE)).await.unwrap();
    assert_eq!(
        (rest.acknowledged_count, rest.already_acknowledged_count),
        (1, 1)
    );
    assert_eq!(fixture.review("late").await.acknowledged_at, None);
}

/// Such a change is no revision and keeps an acknowledgement, but the caller has
/// not seen it yet.
#[tokio::test]
async fn acknowledging_never_covers_a_later_metadata_change() {
    let answered = |last_modified: &str| {
        let mut response = response("p1", "Thanks", "PUBLISHED");
        if let ResponseUpdate::Present {
            last_modified: modified,
            ..
        } = &mut response
        {
            *modified = Some(last_modified.into());
        }
        response
    };
    // Apple sent no date at first, so the stored one is the time of the sync.
    let original = IncomingReview {
        created_at_is_fallback: true,
        response: answered(DAY_1),
        ..review("r1", 3, DAY_2)
    };
    let changes = [
        (
            "reviewer_nickname",
            IncomingReview {
                reviewer_nickname: Some("renamed".into()),
                ..original.clone()
            },
        ),
        (
            "territory",
            IncomingReview {
                territory: Some("USA".into()),
                ..original.clone()
            },
        ),
        (
            "created_at",
            IncomingReview {
                created_at: DAY_1.into(),
                created_at_is_fallback: false,
                ..original.clone()
            },
        ),
        (
            "response_last_modified",
            IncomingReview {
                response: answered(DAY_2),
                ..original.clone()
            },
        ),
    ];
    for (field, changed) in changes {
        let fixture = Fixture::new();
        let batch = vec![original.clone(), review("r2", 3, DAY_2)];
        fixture.sync(batch, DAY_2).await;
        let read = fixture.history(HistoryQuery::default()).await.as_of;

        // Another fallback date is no change.
        let undated = IncomingReview {
            created_at: DAY_3.into(),
            ..original.clone()
        };
        let stats = fixture.sync(vec![undated], DAY_3).await;
        assert_eq!(stats.updated_reviews, 0, "{field}");
        let unchanged = fixture.history(HistoryQuery::default()).await.as_of;
        assert_eq!(unchanged, read, "{field}");

        let stats = fixture.sync(vec![changed.clone()], DAY_2).await;
        assert_eq!(stats.updated_reviews, 1, "{field}");
        let stored = fixture.review("r1").await;
        assert!(stored.updated_at > read, "{field}");
        assert_eq!(stored.revisions, Some(Vec::new()), "{field}");
        let current = fixture.history(HistoryQuery::default()).await.as_of;
        assert_eq!(current, stored.updated_at, "{field}");

        let by_id = fixture.ack(&["r1"], Some(&read)).await;
        assert_eq!(by_id.acknowledged_count, 0, "{field}");
        assert_eq!(by_id.changed_since_read, ["r1"], "{field}");
        let target = AcknowledgeTarget::ByApp {
            app_id: APP.into(),
            authorized_app_ids: None,
            before: FAR_FUTURE.into(),
            as_of: read,
        };
        let by_app = fixture.store.acknowledge(target, DAY_3.into());
        let by_app = by_app.await.unwrap();
        assert_eq!(by_app.acknowledged_count, 1, "{field}");
        assert_eq!(by_app.changed_since_read, ["r1"], "{field}");
        assert_eq!(fixture.review("r1").await.acknowledged_at, None, "{field}");

        // Read again, it can be acknowledged, and metadata does not undo that.
        let result = fixture.ack(&["r1"], Some(&current)).await;
        assert_eq!(result.acknowledged_count, 1, "{field}");
        let mut again = changed;
        again.reviewer_nickname = None;
        fixture.sync(vec![again], DAY_3).await;
        let stored = fixture.review("r1").await;
        assert!(stored.updated_at > current, "{field}");
        assert_eq!(stored.acknowledged_at.as_deref(), Some(DAY_3), "{field}");
    }
}

/// `as_of` must order commits, not clocks: syncs of several apps take their time
/// before they commit, and some of them share one timestamp.
#[tokio::test]
async fn as_of_never_covers_a_later_commit() {
    let fixture = Fixture::new();
    let mut previous = String::new();
    for (index, synced_at) in [DAY_3, DAY_3, DAY_1, DAY_2].iter().enumerate() {
        let app_id = if index % 2 == 0 { APP } else { OTHER_APP };
        let id = format!("r{index}");
        fixture
            .sync_with(app_id, vec![review(&id, 1, DAY_1)], synced_at, |_| ())
            .await;
        assert!(fixture.review(&id).await.updated_at > previous);
        previous = fixture.history(HistoryQuery::default()).await.as_of;
        assert_eq!(fixture.review(&id).await.updated_at, previous);
    }
    // Neither an unchanged sync nor an acknowledgement moves the clock.
    fixture.sync(vec![review("r0", 1, DAY_1)], FAR_FUTURE).await;
    fixture.ack(&["r0"], None).await;
    assert_eq!(
        fixture.history(HistoryQuery::default()).await.as_of,
        previous
    );
}

// Concurrency

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn readers_see_whole_commits_while_writers_run() {
    const ROUNDS: usize = 15;
    let fixture = Fixture::new();
    fixture.sync(Vec::new(), DAY_1).await;
    let mut tasks = tokio::task::JoinSet::new();
    for app_id in [APP, OTHER_APP] {
        let store = fixture.store.clone();
        tasks.spawn(async move {
            for round in 0..ROUNDS {
                let lease = store.begin_app_sync(app_id, None, None).await.unwrap();
                let pair =
                    ["x", "y"].map(|half| review(&format!("{app_id}-{round}-{half}"), 3, DAY_1));
                let commit = commit(app_id, lease.generation, pair.to_vec(), DAY_1);
                let outcome = store.commit_app_sync(commit).await.unwrap();
                assert!(matches!(outcome, CommitOutcome::Committed(_)));
            }
        });
    }
    for _ in 0..4 {
        let store = fixture.store.clone();
        tasks.spawn(async move {
            for _ in 0..ROUNDS {
                let query = InboxQuery {
                    limit: 200,
                    ..InboxQuery::default()
                };
                let inbox = store.query_inbox(query).await.unwrap();
                assert_eq!(inbox.total_matching % 2, 0);
                assert_eq!(inbox.returned_count, inbox.total_matching);
                let newest = inbox
                    .reviews
                    .iter()
                    .filter_map(|r| r["updated_at"].as_str())
                    .max();
                assert!(newest.is_none_or(|newest| newest == inbox.as_of));
            }
        });
    }
    while let Some(task) = tasks.join_next().await {
        task.unwrap();
    }
    let history = fixture.history(HistoryQuery::default()).await;
    assert_eq!(history.total, 4 * ROUNDS);
}
