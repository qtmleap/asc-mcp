use super::*;
use crate::client::ApiClient;
use config::Destination;
use httpmock::{
    Method::{GET, POST},
    Mock, MockServer,
};
use serde_json::{Value, json};

fn server(api: Option<ApiClient>) -> Server {
    Server {
        api,
        reviewer: None,
        developer: None,
    }
}
fn config(webhook: &str) -> NotifyConfig {
    NotifyConfig {
        destinations: vec![Destination::for_test(DestinationKind::Slack, webhook)],
        app_ids: Vec::new(),
        locale: Locale::En,
        events: EventFilter::important(),
        status_rules: rules::StatusRules::default(),
        include_message_body: false,
        poll_interval: Duration::from_secs(300),
    }
}
fn app(id: &str) -> AppMeta {
    AppMeta {
        id: id.into(),
        name: None,
        bundle_id: None,
    }
}
fn ids(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn reviewer_poll_is_limited_to_apps_the_api_key_can_see() {
    let visible = [app("1"), app("2")];
    assert_eq!(
        reviewer_targets(&[], Some(&visible)),
        Some(ids(&["1", "2"]))
    );
    assert_eq!(
        reviewer_targets(&ids(&["2", "3"]), Some(&visible)),
        Some(ids(&["2"]))
    );
}

#[test]
fn no_visible_app_skips_the_reviewer_instead_of_polling_every_app() {
    assert_eq!(reviewer_targets(&[], Some(&[])), None);
    assert_eq!(reviewer_targets(&ids(&["3"]), Some(&[app("1")])), None);
}

#[test]
fn without_an_api_key_the_reviewer_gets_the_configured_apps() {
    assert_eq!(reviewer_targets(&[], None), Some(Vec::new()));
    assert_eq!(reviewer_targets(&ids(&["3"]), None), Some(ids(&["3"])));
}

#[tokio::test]
async fn enabled_notifications_without_a_source_fail_before_listening() {
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        crate::http::serve_with_notifications(
            Arc::new(server(None)),
            "127.0.0.1:0",
            crate::http::Options::default(),
            Some(config("http://127.0.0.1:9/hook")),
        ),
    )
    .await
    .expect("must not start listening");
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("notifications require")
    );
}

#[tokio::test]
async fn background_task_ends_when_the_listener_fails_or_stops() {
    let spawn = |ready: std::pin::Pin<Box<dyn Future<Output = bool> + Send>>| {
        Background::spawn(
            Arc::new(server(None)),
            config("http://127.0.0.1:9/hook"),
            ready,
        )
    };
    let failed = spawn(Box::pin(std::future::ready(false)));
    tokio::time::timeout(Duration::from_secs(2), failed.task)
        .await
        .expect("a failed listener ends the task")
        .unwrap();

    let waiting = spawn(Box::pin(std::future::pending()));
    tokio::time::timeout(Duration::from_secs(2), waiting.stop())
        .await
        .expect("stop does not wait for the listener");

    let Background { stop, task } = spawn(Box::pin(std::future::pending()));
    drop(stop);
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("a dropped sender ends the task")
        .unwrap();
}

async fn mock_json<'a>(apple: &'a MockServer, path: &str, body: Value) -> Mock<'a> {
    apple
        .mock_async(|when, then| {
            when.method(GET).path(path);
            then.status(200).json_body(body);
        })
        .await
}
async fn mock_version<'a>(apple: &'a MockServer, state: &str) -> Mock<'a> {
    let version = json!({"type":"appStoreVersions","id":"v1","attributes":{
        "platform":"IOS","versionString":"1.0","appVersionState":state}});
    mock_json(
        apple,
        "/v1/apps/1/appStoreVersions",
        json!({"data":[version]}),
    )
    .await
}

#[tokio::test]
async fn first_tick_is_silent_and_a_change_is_sent_once() {
    let apple = MockServer::start_async().await;
    let slack = MockServer::start_async().await;
    let hook = slack
        .mock_async(|when, then| {
            when.method(POST).path("/hook");
            then.status(200).body("ok");
        })
        .await;
    let listed = json!({"type":"apps","id":"1","attributes":{
        "name":"Example","bundleId":"test.example"}});
    mock_json(&apple, "/v1/apps", json!({"data":[listed]})).await;
    mock_json(&apple, "/v1/apps/1/reviewSubmissions", json!({"data":[]})).await;
    mock_json(&apple, "/v1/apps/1/customerReviews", json!({"data":[]})).await;
    mock_json(&apple, "/v1/builds", json!({"data":[]})).await;
    let waiting = mock_version(&apple, "WAITING_FOR_REVIEW").await;

    let directory = tempfile::tempdir().unwrap();
    let store = state::NotifyStore::new(directory.path().join("state"));
    let sender = send::WebhookSender::new().unwrap();
    let server = server(Some(ApiClient::with_endpoint(&apple.base_url()).unwrap()));
    let config = config(&slack.url("/hook"));

    tick_once(&server, &config, &store, &sender, 1_000)
        .await
        .unwrap();
    assert_eq!(hook.calls_async().await, 0);

    waiting.delete_async().await;
    let rejected = mock_version(&apple, "REJECTED").await;
    {
        // While another process holds the lock, the tick does nothing.
        let _lock = store.try_lock().unwrap().unwrap();
        tick_once(&server, &config, &store, &sender, 1_100)
            .await
            .unwrap();
        assert_eq!(rejected.calls_async().await, 0);
    }
    for now in [1_300, 1_600] {
        tick_once(&server, &config, &store, &sender, now)
            .await
            .unwrap();
    }
    assert_eq!(rejected.calls_async().await, 2);
    assert_eq!(hook.calls_async().await, 1);
}

/// Every read except the customer reviews, for one app with one waiting version.
async fn mock_quiet_app(apple: &MockServer) {
    let listed = json!({"type":"apps","id":"1","attributes":{
        "name":"Example","bundleId":"test.example"}});
    mock_json(apple, "/v1/apps", json!({"data":[listed]})).await;
    mock_json(apple, "/v1/apps/1/reviewSubmissions", json!({"data":[]})).await;
    mock_json(apple, "/v1/builds", json!({"data":[]})).await;
    mock_version(apple, "WAITING_FOR_REVIEW").await;
}

fn customer_review(id: &str, rating: u8, day: u8) -> Value {
    json!({"type":"customerReviews","id":id,"attributes":{
        "rating":rating,"title":"REVIEWTITLE","body":"REVIEWBODY","territory":"USA",
        "reviewerNickname":"REVIEWNICKNAME",
        "createdDate":format!("2026-12-{day:02}T00:00:00Z")}})
}

async fn mock_reviews<'a>(apple: &'a MockServer, reviews: &[Value]) -> Mock<'a> {
    let body = json!({ "data": reviews });
    mock_json(apple, "/v1/apps/1/customerReviews", body).await
}

#[tokio::test]
async fn upgrading_a_state_without_reviews_is_silent_then_reports_changes_once() {
    let apple = MockServer::start_async().await;
    let slack = MockServer::start_async().await;
    let leaked = slack
        .mock_async(|when, then| {
            when.body_includes("REVIEW");
            then.status(200);
        })
        .await;
    let hook = slack
        .mock_async(|when, then| {
            when.method(POST)
                .path("/hook")
                .body_includes("New review")
                .body_includes("★1 → ★5");
            then.status(200).body("ok");
        })
        .await;
    mock_quiet_app(&apple).await;
    let seeded = mock_reviews(&apple, &[customer_review("r1", 1, 1)]).await;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("state");
    let store = state::NotifyStore::new(root.clone());
    // Saving creates the private file; its content is then replaced by what
    // a version without customer reviews wrote.
    {
        let lock = store.try_lock().unwrap().unwrap();
        store.save(&lock, &mut Default::default()).unwrap();
    }
    let legacy = json!({"version":1,"apps":{"1":{
        "name":"Example","bundle_id":"test.example",
        "versions":{"v1":{"id":"v1","platform":"IOS","version_string":"1.0",
            "state":"WAITING_FOR_REVIEW"}},
        "submissions":{},
        "builds":{"watermark":null,"items":{}},
        "reviewer_messages":null}},
        "outbox":[]});
    std::fs::write(root.join("notify-state.json"), legacy.to_string()).unwrap();
    let sender = send::WebhookSender::new().unwrap();
    let server = server(Some(ApiClient::with_endpoint(&apple.base_url()).unwrap()));
    let config = config(&slack.url("/hook"));

    tick_once(&server, &config, &store, &sender, 1_000)
        .await
        .unwrap();
    assert_eq!(seeded.calls_async().await, 1);
    assert_eq!(hook.calls_async().await, 0);

    seeded.delete_async().await;
    let reviews = [customer_review("r2", 2, 2), customer_review("r1", 5, 1)];
    let changed = mock_reviews(&apple, &reviews).await;
    tick_once(&server, &config, &store, &sender, 1_300)
        .await
        .unwrap();
    assert_eq!(hook.calls_async().await, 1);

    tick_once(&server, &config, &store, &sender, 1_600)
        .await
        .unwrap();
    assert_eq!(changed.calls_async().await, 2);
    assert_eq!(hook.calls_async().await, 1);
    // Neither the message nor the state file holds any review text.
    leaked.assert_calls_async(0).await;
    let saved = std::fs::read_to_string(root.join("notify-state.json")).unwrap();
    for raw in ["REVIEWTITLE", "REVIEWBODY", "REVIEWNICKNAME"] {
        assert!(!saved.contains(raw), "{raw} in {saved}");
    }
}

#[tokio::test]
async fn unselected_customer_reviews_are_never_requested() {
    let apple = MockServer::start_async().await;
    mock_quiet_app(&apple).await;
    let reviews = mock_reviews(&apple, &[customer_review("r1", 1, 1)]).await;

    let directory = tempfile::tempdir().unwrap();
    let store = state::NotifyStore::new(directory.path().join("state"));
    let sender = send::WebhookSender::new().unwrap();
    let server = server(Some(ApiClient::with_endpoint(&apple.base_url()).unwrap()));
    let mut config = config("http://127.0.0.1:9/hook");
    // What `ASC_NOTIFY_EVENTS=custom` selects without `customer_review`.
    config.events = EventFilter([EventKind::AppStoreVersion].into());

    for now in [1_000, 1_300] {
        tick_once(&server, &config, &store, &sender, now)
            .await
            .unwrap();
    }
    assert_eq!(reviews.calls_async().await, 0);
}
