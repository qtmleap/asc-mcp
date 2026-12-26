//! Host handling of the container's read-refusal advisory, driven through `run_with`.
use super::*;
use reqwest::{
    Url,
    header::{HeaderMap, HeaderValue, SET_COOKIE},
};
use std::cell::Cell;

struct Fixture {
    _dir: tempfile::TempDir,
    source: PathBuf,
    shared: PathBuf,
    host: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Self {
            source: dir.path().join("credentials/session.cookie"),
            shared: dir.path().join("state"),
            host: dir.path().join("host"),
            _dir: dir,
        };
        fixture.write_source("first");
        fixture
    }

    fn write_source(&self, value: &str) {
        atomic_json(
            &self.source,
            &json!({"cookies":[{"name":"session","value":value,"domain":"apple.com","path":"/"}]}),
        )
        .unwrap();
    }

    fn refuse(&self) {
        let generation = source_generation(&self.source).unwrap();
        mark_read_refused(&self.source, &self.shared, &generation).unwrap();
    }

    /// Runs the host once. The fake auth succeeds without touching the session.
    async fn run_unchanged(&self) -> (State, usize) {
        let calls = Cell::new(0);
        let state = run_with(&self.source, &self.shared, &self.host, || async {
            calls.set(calls.get() + 1);
            Ok(self.source.clone())
        })
        .await
        .unwrap();
        (state, calls.get())
    }

    async fn run_failing(&self, error: &'static str) -> (State, usize) {
        let calls = Cell::new(0);
        let state = run_with(&self.source, &self.shared, &self.host, || async {
            calls.set(calls.get() + 1);
            Err(anyhow::anyhow!(error))
        })
        .await
        .unwrap();
        (state, calls.get())
    }

    /// Runs the host once. The fake auth publishes a new source session.
    async fn run_replacing(&self, value: &str) -> (State, usize) {
        let calls = Cell::new(0);
        let state = run_with(&self.source, &self.shared, &self.host, || async {
            calls.set(calls.get() + 1);
            self.write_source(value);
            Ok(self.source.clone())
        })
        .await
        .unwrap();
        (state, calls.get())
    }

    fn host_state(&self) -> Value {
        read_value(&self.host.join(HOST_STATE))
    }

    fn published(&self) -> Value {
        read_value(&self.shared.join(STATUS))
    }

    fn retry_delay(&self) -> i64 {
        self.published()["retry_after"].as_i64().unwrap() - Utc::now().timestamp()
    }

    fn assert_delay(&self, expected: i64) {
        let delay = self.retry_delay();
        assert!(
            (expected - 5..=expected + 1).contains(&delay),
            "expected a cooldown of about {expected}s, got {delay}s"
        );
    }

    fn expire_cooldown(&self) {
        let mut state = self.host_state();
        state["retry_after"] = json!(Utc::now().timestamp() - 1);
        atomic_json(&self.host.join(HOST_STATE), &state).unwrap();
    }

    /// The record an older helper left behind: the advisory copied into the host latch.
    fn write_legacy_latch(&self, checked_at: i64) {
        self.refuse();
        let mut latch = read_value(&self.shared.join(READ_REFUSED));
        latch["checked_at"] = json!(checked_at);
        ensure_root(&self.host).unwrap();
        atomic_json(&self.shared.join(READ_REFUSED), &latch).unwrap();
        atomic_json(&self.host.join(HOST_STATE), &latch).unwrap();
    }

    /// Moves every Unix timestamp the host has persisted into the past.
    fn age_host(&self, seconds: i64) {
        for entry in fs::read_dir(&self.host).unwrap() {
            let path = entry.unwrap().path();
            if path
                .extension()
                .is_some_and(|extension| extension == "json")
            {
                let mut value = read_value(&path);
                age(&mut value, seconds);
                atomic_json(&path, &value).unwrap();
            }
        }
    }

    /// One refusal, its cooldown, then a successful renewal with a new source.
    async fn refusal_cycle(&self, round: usize, expected_delay: i64) {
        self.refuse();
        assert_eq!(self.run_unchanged().await, (State::RetryLater, 0));
        self.assert_delay(expected_delay);
        self.expire_cooldown();
        assert_eq!(
            self.run_replacing(&format!("renewed-{round}")).await,
            (State::Ready, 1)
        );
    }
}

fn read_value(path: &Path) -> Value {
    serde_json::from_slice(&private_read(path, MAX_STATE).unwrap()).unwrap()
}

fn age(value: &mut Value, seconds: i64) {
    match value {
        Value::Number(number) => {
            if let Some(timestamp) = number.as_i64().filter(|n| *n > 1_000_000_000) {
                *value = json!(timestamp - seconds);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| age(item, seconds)),
        Value::Object(fields) => fields.values_mut().for_each(|item| age(item, seconds)),
        _ => (),
    }
}

#[tokio::test]
async fn terminal_stop_precedes_the_refusal_advisory() {
    let fixture = Fixture::new();
    assert_eq!(
        fixture
            .run_failing("apple_login_credentials_rejected")
            .await,
        (State::NeedsUser, 1)
    );
    fixture.refuse();
    assert_eq!(fixture.run_unchanged().await, (State::NeedsUser, 0));
    assert_eq!(fixture.published()["reason"], "credentials_rejected");
}

#[tokio::test]
async fn active_cooldown_precedes_the_refusal_advisory() {
    let fixture = Fixture::new();
    assert_eq!(
        fixture.run_failing("temporary failure").await,
        (State::RetryLater, 1)
    );
    let deadline = fixture.published()["retry_after"].clone();
    fixture.refuse();
    assert_eq!(fixture.run_unchanged().await, (State::RetryLater, 0));
    assert_eq!(fixture.published()["reason"], "network");
    assert_eq!(fixture.published()["retry_after"], deadline);
}

#[tokio::test]
async fn legacy_refusal_latch_migrates_to_a_cooldown_then_authenticates() {
    let fixture = Fixture::new();
    let checked_at = Utc::now().timestamp() - 100;
    fixture.write_legacy_latch(checked_at);
    assert_eq!(fixture.run_unchanged().await, (State::RetryLater, 0));
    assert_eq!(fixture.published()["retry_after"], checked_at + 300);
    fixture.expire_cooldown();
    assert_eq!(
        fixture.run_replacing("replacement").await,
        (State::Ready, 1)
    );
}

#[tokio::test]
async fn expired_legacy_refusal_latch_authenticates_immediately() {
    let fixture = Fixture::new();
    fixture.write_legacy_latch(Utc::now().timestamp() - 301);
    assert_eq!(
        fixture.run_replacing("replacement").await,
        (State::Ready, 1)
    );
}

#[tokio::test]
async fn legacy_refusal_latch_from_the_future_is_clamped() {
    let fixture = Fixture::new();
    fixture.write_legacy_latch(Utc::now().timestamp() + 86_400);
    assert_eq!(fixture.run_unchanged().await, (State::RetryLater, 0));
    fixture.assert_delay(300);
}

#[tokio::test]
async fn unchanged_refused_session_is_not_reported_ready() {
    let fixture = Fixture::new();
    fixture.refuse();
    assert_eq!(fixture.run_unchanged().await, (State::RetryLater, 0));
    fixture.expire_cooldown();
    assert_eq!(fixture.run_unchanged().await, (State::RetryLater, 1));
    fixture.assert_delay(600);
    for delay in [1200, 2400, 3600, 3600] {
        assert_eq!(fixture.run_unchanged().await, (State::RetryLater, 0));
        fixture.expire_cooldown();
        assert_eq!(fixture.run_unchanged().await, (State::RetryLater, 1));
        fixture.assert_delay(delay);
    }
}

#[tokio::test]
async fn refused_session_replaced_by_authentication_is_ready() {
    let fixture = Fixture::new();
    fixture.refuse();
    assert_eq!(fixture.run_unchanged().await, (State::RetryLater, 0));
    fixture.expire_cooldown();
    assert_eq!(
        fixture.run_replacing("replacement").await,
        (State::Ready, 1)
    );
}

#[tokio::test]
async fn refused_session_with_a_rotated_overlay_is_ready() {
    let fixture = Fixture::new();
    fixture.refuse();
    assert_eq!(fixture.run_unchanged().await, (State::RetryLater, 0));
    fixture.expire_cooldown();
    let generation = source_generation(&fixture.source).unwrap();
    let state = run_with(&fixture.source, &fixture.shared, &fixture.host, || async {
        let session =
            crate::reviewer::Reusable::from_paths(fixture.source.clone(), fixture.shared.clone())
                .await?
                .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            SET_COOKIE,
            HeaderValue::from_static("session=rotated; Domain=apple.com; Path=/; Secure"),
        );
        session
            .save_rotation(&headers, &Url::parse("https://appstoreconnect.apple.com/")?)
            .await?;
        Ok(fixture.source.clone())
    })
    .await
    .unwrap();
    assert!(fixture.shared.join("session.state.json").exists());
    assert_eq!(source_generation(&fixture.source).unwrap(), generation);
    assert_eq!(state, State::Ready);
}

#[tokio::test]
async fn source_replaced_during_the_refusal_cooldown_is_ready() {
    let fixture = Fixture::new();
    fixture.refuse();
    assert_eq!(fixture.run_unchanged().await, (State::RetryLater, 0));
    fixture.write_source("replacement");
    assert_eq!(fixture.run_unchanged().await, (State::Ready, 1));
}

#[tokio::test]
async fn persistent_advisory_is_consumed_once_across_transient_failures() {
    let fixture = Fixture::new();
    fixture.refuse();
    assert_eq!(fixture.run_unchanged().await, (State::RetryLater, 0));
    fixture.expire_cooldown();
    assert_eq!(
        fixture
            .run_failing("apple_login_keychain_unavailable")
            .await,
        (State::RetryLater, 1)
    );
    assert_eq!(fixture.published()["reason"], "keychain");
    fixture.assert_delay(300);
    assert!(fixture.shared.join(READ_REFUSED).exists());
    assert_eq!(fixture.run_unchanged().await, (State::RetryLater, 0));
    fixture.expire_cooldown();
    // The marker must not start another cooldown, and the session is still the refused one.
    assert_eq!(fixture.run_unchanged().await, (State::RetryLater, 1));
}

#[tokio::test]
async fn terminal_failure_after_the_refusal_cooldown_latches() {
    let fixture = Fixture::new();
    fixture.refuse();
    assert_eq!(fixture.run_unchanged().await, (State::RetryLater, 0));
    fixture.expire_cooldown();
    assert_eq!(
        fixture.run_failing("apple_login_2fa_required").await,
        (State::NeedsUser, 1)
    );
    assert_eq!(fixture.run_unchanged().await, (State::NeedsUser, 0));
    assert_eq!(fixture.published()["reason"], "two_factor");
}

#[tokio::test]
async fn repeated_refusals_across_generations_back_off_to_one_hour() {
    let fixture = Fixture::new();
    for (round, delay) in [300, 600, 1200, 2400, 3600, 3600].into_iter().enumerate() {
        fixture.refusal_cycle(round, delay).await;
    }
}

#[tokio::test]
async fn a_quiet_hour_resets_the_refusal_backoff() {
    let fixture = Fixture::new();
    fixture.refusal_cycle(0, 300).await;
    fixture.refusal_cycle(1, 600).await;
    // Half an hour is not quiet enough.
    fixture.age_host(1800);
    fixture.refusal_cycle(2, 1200).await;
    // Well past an hour from both the last refusal and the end of its cooldown.
    fixture.age_host(7300);
    fixture.refusal_cycle(3, 300).await;
}
