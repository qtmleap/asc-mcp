use super::*;
use crate::notify::{
    model::{DestinationKind, EventFilter, EventKind, Locale, NotifyEvent},
    rules::StatusRules,
    state::OutboxItem,
};
use httpmock::prelude::*;
use std::collections::BTreeMap;

const NOW: i64 = 1_800_000_000;

fn config(destinations: Vec<Destination>) -> NotifyConfig {
    NotifyConfig {
        destinations,
        app_ids: Vec::new(),
        locale: Locale::En,
        events: EventFilter::important(),
        status_rules: StatusRules::default(),
        include_message_body: false,
        poll_interval: Duration::from_secs(300),
    }
}

fn slack(server: &MockServer) -> Destination {
    Destination::for_test(DestinationKind::Slack, &server.url("/slack"))
}

fn message(excerpt: Option<&str>) -> NotifyEvent {
    NotifyEvent::ReviewerMessage {
        message_id: "m1".into(),
        thread_id: "t1".into(),
        submission_id: "s1".into(),
        created_date: None,
        rejection_codes: Vec::new(),
        body_excerpt: excerpt.map(str::to_owned),
    }
}

fn item(id: &str, destination: &Destination) -> OutboxItem {
    OutboxItem {
        delivery_id: id.into(),
        dest_hash: destination.hash.clone(),
        dest_kind: destination.kind,
        app_id: Some("1".into()),
        app_name: Some("Example".into()),
        bundle_id: None,
        events: vec![message(None)],
        created_at: NOW,
        attempts: 0,
        next_attempt_at: NOW,
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    store: NotifyStore,
    lock: NotifyLock,
    state: NotifyState,
}

impl Fixture {
    fn new(outbox: Vec<OutboxItem>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = NotifyStore::new(dir.path().join("state"));
        let lock = store.try_lock().unwrap().expect("unused lock");
        let state = NotifyState {
            outbox,
            ..NotifyState::default()
        };
        Self {
            _dir: dir,
            store,
            lock,
            state,
        }
    }

    async fn drain(&mut self, config: &NotifyConfig, now: i64) -> DrainStats {
        WebhookSender::new()
            .unwrap()
            .drain_outbox(&self.store, &self.lock, &mut self.state, config, now)
            .await
            .unwrap()
    }

    fn persisted(&self) -> NotifyState {
        self.store.load(&self.lock).unwrap()
    }

    fn ids(&self) -> Vec<&str> {
        self.state
            .outbox
            .iter()
            .map(|i| i.delivery_id.as_str())
            .collect()
    }
}

fn stats(sent: usize, retried: usize, dropped: usize) -> DrainStats {
    DrainStats {
        sent,
        retried,
        dropped,
    }
}

#[tokio::test]
async fn sends_due_items_and_keeps_later_ones() {
    let server = MockServer::start_async().await;
    let mock = server
        .mock_async(|when, then| {
            when.method(POST).path("/slack");
            then.status(200).body("ok");
        })
        .await;
    let destination = slack(&server);
    let mut later = item("later", &destination);
    later.next_attempt_at = NOW + 1;
    let mut fixture = Fixture::new(vec![item("due", &destination), later]);

    let result = fixture.drain(&config(vec![destination]), NOW).await;

    assert_eq!(result, stats(1, 0, 0));
    assert_eq!(fixture.ids(), ["later"]);
    assert_eq!(fixture.persisted().outbox.len(), 1);
    mock.assert_calls_async(1).await;
}

#[tokio::test]
async fn each_delivery_is_saved_before_the_next_one() {
    let server = MockServer::start_async().await;
    server
        .mock_async(|when, then| {
            when.method(POST).path("/slack");
            then.status(200);
        })
        .await;
    server
        .mock_async(|when, then| {
            when.method(POST).path("/discord");
            then.status(204).delay(Duration::from_secs(5));
        })
        .await;
    let first = slack(&server);
    let second = Destination::for_test(DestinationKind::Discord, &server.url("/discord"));
    let mut fixture = Fixture::new(vec![item("first", &first), item("second", &second)]);
    let config = config(vec![first, second]);

    let cancelled = tokio::time::timeout(Duration::from_secs(2), fixture.drain(&config, NOW)).await;

    assert!(cancelled.is_err());
    let persisted = fixture.persisted();
    assert_eq!(persisted.outbox.len(), 1);
    assert_eq!(persisted.outbox[0].delivery_id, "second");
}

#[tokio::test]
async fn rate_limit_holds_new_items_across_a_restart_until_the_deadline() {
    let server = MockServer::start_async().await;
    let limited = server
        .mock_async(|when, then| {
            when.method(POST);
            then.status(429).header("Retry-After", "7");
        })
        .await;
    let destination = slack(&server);
    let mut fixture = Fixture::new(vec![item("a", &destination), item("b", &destination)]);
    let deadline = BTreeMap::from([(destination.hash.clone(), NOW + 7)]);
    let new_item = item("new", &destination);
    let config = config(vec![destination]);

    assert_eq!(fixture.drain(&config, NOW).await, stats(0, 1, 0));
    limited.assert_calls_async(1).await;
    limited.delete_async().await;
    let sent = server
        .mock_async(|when, then| {
            when.method(POST);
            then.status(200);
        })
        .await;

    fixture.state = fixture.persisted();
    assert_eq!(fixture.state.rate_limited_until, deadline);
    fixture.state.outbox.push(new_item);
    assert_eq!(fixture.drain(&config, NOW + 6).await, stats(0, 0, 0));
    sent.assert_calls_async(0).await;
    assert_eq!(fixture.ids(), ["a", "b", "new"]);

    assert_eq!(fixture.drain(&config, NOW + 7).await, stats(3, 0, 0));
    assert!(fixture.persisted().rate_limited_until.is_empty());
}

#[tokio::test]
async fn expired_rate_limits_are_pruned_and_saved() {
    let mut fixture = Fixture::new(Vec::new());
    fixture.state.rate_limited_until =
        BTreeMap::from([("expired".into(), NOW), ("active".into(), NOW + 1)]);

    fixture.drain(&config(Vec::new()), NOW).await;

    let persisted = fixture.persisted().rate_limited_until;
    assert_eq!(persisted, BTreeMap::from([("active".into(), NOW + 1)]));
}

#[tokio::test]
async fn server_errors_back_off_exponentially_until_the_attempt_limit() {
    let server = MockServer::start_async().await;
    server
        .mock_async(|when, then| {
            when.method(POST);
            then.status(503);
        })
        .await;
    let destination = slack(&server);
    let mut fixture = Fixture::new(vec![item("a", &destination)]);
    let config = config(vec![destination]);

    assert_eq!(fixture.drain(&config, NOW).await, stats(0, 1, 0));
    assert_eq!(fixture.state.outbox[0].next_attempt_at, NOW + 30);
    assert_eq!(fixture.drain(&config, NOW + 30).await, stats(0, 1, 0));
    assert_eq!(fixture.persisted().outbox[0].next_attempt_at, NOW + 90);

    fixture.state.outbox[0].attempts = MAX_ATTEMPTS - 1;
    assert_eq!(fixture.drain(&config, NOW + 90).await, stats(0, 0, 1));
    assert!(fixture.persisted().outbox.is_empty());
}

#[tokio::test]
async fn request_timeout_status_and_transport_errors_are_retried() {
    let server = MockServer::start_async().await;
    server
        .mock_async(|when, then| {
            when.method(POST);
            then.status(408);
        })
        .await;
    let timeout = slack(&server);
    // Nothing listens on port 1.
    let refused = Destination::for_test(DestinationKind::Discord, "http://127.0.0.1:1/discord");
    let mut fixture = Fixture::new(vec![item("a", &timeout), item("b", &refused)]);

    let result = fixture.drain(&config(vec![timeout, refused]), NOW).await;

    assert_eq!(result, stats(0, 2, 0));
    assert!(fixture.state.outbox.iter().all(|i| i.attempts == 1));
}

#[tokio::test]
async fn permanent_failures_and_redirects_are_dropped_without_following() {
    let server = MockServer::start_async().await;
    let target = server
        .mock_async(|when, then| {
            when.path("/elsewhere");
            then.status(200);
        })
        .await;
    server
        .mock_async(|when, then| {
            when.path("/slack");
            then.status(404);
        })
        .await;
    server
        .mock_async(|when, then| {
            when.path("/discord");
            then.status(307).header("Location", "/elsewhere");
        })
        .await;
    let missing = slack(&server);
    let moved = Destination::for_test(DestinationKind::Discord, &server.url("/discord"));
    let mut fixture = Fixture::new(vec![item("a", &missing), item("b", &moved)]);

    let result = fixture.drain(&config(vec![missing, moved]), NOW).await;

    assert_eq!(result, stats(0, 0, 2));
    assert!(fixture.persisted().outbox.is_empty());
    target.assert_calls_async(0).await;
}

#[tokio::test]
async fn stale_destinations_apps_events_and_old_items_are_pruned() {
    let server = MockServer::start_async().await;
    let destination = slack(&server);
    let removed = Destination::for_test(DestinationKind::Slack, &server.url("/old"));
    let later = |id: &str, destination: &Destination| {
        let mut item = item(id, destination);
        item.next_attempt_at = NOW + 60;
        item
    };
    let mut other_app = later("other-app", &destination);
    other_app.app_id = Some("2".into());
    let mut disabled_event = later("disabled-event", &destination);
    disabled_event.events = vec![NotifyEvent::AppStoreVersion {
        kind: EventKind::AppStoreVersionMinor,
        version_id: "v".into(),
        platform: None,
        version_string: None,
        from_state: None,
        to_state: "PREPARE_FOR_SUBMISSION".into(),
    }];
    let mut expired = later("expired", &destination);
    expired.created_at = NOW - MAX_OUTBOX_TTL_SECS;
    let mut global = later("global", &destination);
    global.app_id = None;
    global.events = vec![NotifyEvent::ReviewerAuthRequired { reason: None }];
    let mut fixture = Fixture::new(vec![
        later("removed", &removed),
        other_app,
        disabled_event,
        expired,
        global,
        later("kept", &destination),
    ]);
    let mut config = config(vec![destination]);
    config.app_ids = vec!["1".into()];

    let result = fixture.drain(&config, NOW).await;

    assert_eq!(result, stats(0, 0, 4));
    assert_eq!(fixture.ids(), ["global", "kept"]);
    assert_eq!(fixture.persisted().outbox.len(), 2);
}

#[tokio::test]
async fn queued_statuses_are_pruned_by_the_current_rules_before_any_post() {
    let server = MockServer::start_async().await;
    server.mock_async(|_, then| drop(then.status(200))).await;
    let legacy_expiry = r#"{"type":"build_processing","kind":"build_activity","build_id":"b",
        "build_version":"1","to_state":"VALID","expired":true}"#;
    for (baseline, stored, ruled, statuses, sent) in [
        (None, None, "a.b", "['*']", 0),
        (Some("a.b"), None, "a.b", "['*']", 1),
        (Some("a.b"), None, "a.b", "[VALID]", 0),
        (None, Some("a.b"), "a.b", "[EXPIRED]", 1),
        (Some("a.b"), Some("old"), "old", "['*']", 0),
    ] {
        let mut fixture = Fixture::new(vec![item("queued", &slack(&server))]);
        fixture.state.outbox[0].bundle_id = stored.map(str::to_owned);
        fixture.state.outbox[0].events = vec![serde_json::from_str(legacy_expiry).unwrap()];
        let app = fixture.state.apps.entry("1".into()).or_default();
        app.bundle_id = baseline.map(str::to_owned);
        let mut config = config(vec![slack(&server)]);
        let yaml = format!("apps: {{{ruled}: {{testflight: {{statuses: {statuses}}}}}}}");
        config.status_rules = StatusRules::parse_yaml(yaml.as_bytes()).unwrap();
        assert_eq!(fixture.drain(&config, NOW).await, stats(sent, 0, 1 - sent));
        assert!(fixture.persisted().outbox.is_empty());
    }
}

#[tokio::test]
async fn disabled_disclosure_strips_queued_excerpts_before_sending_and_saving() {
    let server = MockServer::start_async().await;
    let leaked = server
        .mock_async(|when, then| {
            when.body_includes("QUEUEDEXCERPT");
            then.status(200);
        })
        .await;
    let sent = server
        .mock_async(|when, then| {
            when.method(POST);
            then.status(200);
        })
        .await;
    let destination = slack(&server);
    let mut due = item("due", &destination);
    due.events = vec![message(Some("QUEUEDEXCERPT"))];
    let mut later = item("later", &destination);
    later.events = vec![message(Some("QUEUEDEXCERPT"))];
    later.next_attempt_at = NOW + 60;
    let mut fixture = Fixture::new(vec![due, later]);

    let result = fixture.drain(&config(vec![destination]), NOW).await;

    assert_eq!(result, stats(1, 0, 0));
    leaked.assert_calls_async(0).await;
    sent.assert_calls_async(1).await;
    assert_eq!(fixture.persisted().outbox[0].events, [message(None)]);
}

#[tokio::test]
async fn disabled_disclosure_strips_queued_review_text_before_sending_and_saving() {
    let review = |title: Option<&str>, body: Option<&str>| NotifyEvent::CustomerReview {
        review_id: "r1".into(),
        rating: 1,
        previous_rating: None,
        territory: None,
        created_date: None,
        fingerprint: "fingerprint".into(),
        title_excerpt: title.map(str::to_owned),
        body_excerpt: body.map(str::to_owned),
    };
    let server = MockServer::start_async().await;
    let leaked_title = server
        .mock_async(|when, then| {
            when.body_includes("QUEUEDTITLE");
            then.status(200);
        })
        .await;
    let leaked_body = server
        .mock_async(|when, then| {
            when.body_includes("QUEUEDBODY");
            then.status(200);
        })
        .await;
    let sent = server
        .mock_async(|when, then| {
            when.method(POST);
            then.status(200);
        })
        .await;
    let destination = slack(&server);
    let mut due = item("due", &destination);
    due.events = vec![review(Some("QUEUEDTITLE"), Some("QUEUEDBODY"))];
    let mut later = due.clone();
    later.delivery_id = "later".into();
    later.next_attempt_at = NOW + 60;
    let mut fixture = Fixture::new(vec![due, later]);

    let result = fixture.drain(&config(vec![destination]), NOW).await;

    assert_eq!(result, stats(1, 0, 0));
    leaked_title.assert_calls_async(0).await;
    leaked_body.assert_calls_async(0).await;
    sent.assert_calls_async(1).await;
    assert_eq!(fixture.persisted().outbox[0].events, [review(None, None)]);
}

#[test]
fn backoff_doubles_from_thirty_seconds_up_to_the_cap() {
    let delays: Vec<i64> = (1..=7).map(backoff).collect();
    assert_eq!(delays, [30, 60, 120, 240, 480, 900, 900]);
    assert_eq!(backoff(u32::MAX), 900);
}

#[test]
fn retry_after_is_parsed_and_clamped() {
    assert_eq!(parse_retry_after("7", NOW), Some(7));
    assert_eq!(parse_retry_after("1.2", NOW), Some(2));
    assert_eq!(parse_retry_after("0", NOW), Some(1));
    assert_eq!(parse_retry_after("999999", NOW), Some(3600));
    let date = chrono::DateTime::from_timestamp(NOW + 90, 0)
        .unwrap()
        .to_rfc2822();
    assert_eq!(parse_retry_after(&date, NOW), Some(90));
    assert_eq!(parse_retry_after("soon", NOW), None);
    assert_eq!(parse_retry_after("NaN", NOW), None);
}
