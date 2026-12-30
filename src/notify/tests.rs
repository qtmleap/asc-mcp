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
