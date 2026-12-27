use super::*;
use crate::reviewer::atomic_json;
use httpmock::{Method::GET, Mock, MockServer};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

#[path = "poll_reviewer_partial_tests.rs"]
mod partial;

const THREADS: &str = "/iris/v1/resolutionCenterThreads";

struct Fixture {
    server: MockServer,
    dir: tempfile::TempDir,
    reviewer: Reviewer,
}
fn fixture() -> Fixture {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let reviewer = Reviewer::for_test(&server.base_url(), dir.path());
    Fixture {
        server,
        dir,
        reviewer,
    }
}
impl Fixture {
    fn get(&self, path: String, status: u16, body: Value) -> Mock<'_> {
        self.server.mock(|when, then| {
            when.method(GET).path(path);
            then.status(status).json_body(body);
        })
    }
    fn submissions(&self, app: &str, status: u16) -> Mock<'_> {
        let body = json!({"data":[{"id":format!("sub{app}"),
            "attributes":{"platform":"IOS","state":"UNRESOLVED_ISSUES"},
            "relationships":{"appStoreVersionForReview":{"data":{"id":"v1"}}}}]});
        self.get(
            format!("/iris/v1/apps/{app}/reviewSubmissions"),
            status,
            body,
        )
    }
    fn versions(&self, app: &str, status: u16) -> Mock<'_> {
        let body = json!({"data":[{"id":"v1","attributes":{"platform":"IOS","versionString":"1.0",
            "appVersionState":"REJECTED","appStoreState":"READY_FOR_SALE"}}]});
        self.get(
            format!("/iris/v1/apps/{app}/appStoreVersions"),
            status,
            body,
        )
    }
    fn thread(&self, app: &str, messages: Value) {
        self.server.mock(|when, then| {
            when.method(GET)
                .path(THREADS)
                .query_param("filter[reviewSubmission]", format!("sub{app}"));
            then.json_body(json!({"data":[{"id":format!("thr{app}")}]}));
        });
        self.get(
            format!("{THREADS}/thr{app}/resolutionCenterMessages"),
            200,
            messages,
        );
    }
    fn app(&self, app: &str) {
        self.submissions(app, 200);
        self.thread(app, conversation(app));
    }
    fn files(&self) -> BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(self.dir.path())
            .unwrap()
            .map(|entry| entry.unwrap())
            .map(|entry| {
                let name = entry.file_name().into_string().unwrap();
                (name, std::fs::read(entry.path()).unwrap())
            })
            .collect()
    }
    async fn poll(&self, ids: &[&str], include_status: bool) -> ReviewerPollResult {
        let next = AtomicUsize::new(0);
        self.poll_from(ids, include_status, BUDGET, &next).await
    }
    async fn poll_from(
        &self,
        ids: &[&str],
        include_status: bool,
        budget: Budget,
        next: &AtomicUsize,
    ) -> ReviewerPollResult {
        let ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
        poll_within(&self.reviewer, &ids, include_status, budget, next).await
    }
}

fn message(id: &str, actor: &str) -> Value {
    json!({"id":id,"attributes":{"createdDate":"2026-01-01T00:00:00Z","messageBody":"<p>Hi</p>"},
        "relationships":{"fromActor":{"data":{"type":"actors","id":actor}}}})
}
fn actors() -> Value {
    json!([
        {"type":"actors","id":"apple","attributes":{"actorType":"APPLE"}},
        {"type":"actors","id":"dev","attributes":{"actorType":"DEVELOPER"}},
        {"type":"actors","id":"user","attributes":{"userFirstName":"Someone"}},
        {"type":"actors","id":"new","attributes":{"actorType":"SOMETHING_NEW"}},
        {"type":"reviewRejections","id":"r1","attributes":{"reasons":[
            {"reasonCode":"5.1"},{"reasonCode":"2.1"},{"reasonCode":"5.1"}]}}
    ])
}
/// One Apple message, two from the developer side and one of an unknown sender type.
fn conversation(app: &str) -> Value {
    let mut apple = message(&format!("m{app}"), "apple");
    apple["relationships"]["rejections"] = json!({"data":[{"type":"reviewRejections","id":"r1"}]});
    json!({"data":[apple, message("d", "dev"), message("u", "user"), message("n", "new")],
        "included":actors()})
}
fn write_status(root: &Path, source: &Path, state: &str, reason: &str) -> String {
    let generation = source_generation(source).unwrap();
    let status = json!({"version":1,"state":state,"generation":generation,"checked_at":0,
        "retry_after":i64::MAX,"reason":reason});
    atomic_json(&root.join("renewal.status.json"), &status).unwrap();
    generation
}

#[tokio::test]
async fn returns_apple_messages_only_and_leaves_monitor_state_alone() {
    let f = fixture();
    f.app("123");
    // Files of the reviewer monitor, including one that another process has just written.
    for file in ["state.json", "messages.json", "state-123.json"] {
        atomic_json(&f.dir.path().join(file), &json!({"seen":{"old":"x"}})).unwrap();
    }
    let before = f.files();
    let read = f
        .reviewer
        .fetch_apple_messages_readonly("123")
        .await
        .unwrap();
    assert_eq!(read.skipped_unknown_actors, 1);
    let out = f.poll(&["123"], false).await;
    let messages = &out.messages["123"];
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].id, "m123");
    assert_eq!(messages[0].thread_id, "thr123");
    assert_eq!(messages[0].submission_id, "sub123");
    assert_eq!(messages[0].body_html.as_deref(), Some("<p>Hi</p>"));
    assert_eq!(messages[0].rejection_codes, ["2.1", "5.1"]);
    assert_eq!(out.auth, ReviewerAuthOutcome::VerifiedOk);
    assert!(out.app_status.is_empty());
    let mut after = f.files();
    // The session lock belongs to every cookie read, not to the monitor.
    after.remove(".session.lock");
    assert_eq!(after, before);
}

#[tokio::test]
async fn partial_or_malformed_reads_are_absent_instead_of_empty() {
    let f = fixture();
    for app in ["1", "2", "3"] {
        f.submissions(app, if app == "1" { 500 } else { 200 });
    }
    let mut unresolved = message("m", "apple");
    unresolved["relationships"]["rejections"] = json!({"data":[{"id":"gone"}]});
    f.thread("2", json!({"data":[unresolved],"included":actors()}));
    let mut malformed = message("m", "apple");
    malformed["attributes"]["messageBody"] = json!({"html":"moved"});
    f.thread("3", json!({"data":[malformed],"included":actors()}));
    f.app("4");
    let out = f.poll(&["1", "2", "3", "4"], false).await;
    assert_eq!(out.messages.keys().collect::<Vec<_>>(), ["4"]);
    assert_eq!(out.auth, ReviewerAuthOutcome::VerifiedOk);
}

#[tokio::test]
async fn reviewer_only_mode_reads_status_without_repeating_the_submission_list() {
    let f = fixture();
    let list = f.get(
        "/iris/v1/apps".into(),
        200,
        json!({"data":[{"id":"123","attributes":{"name":"Demo","bundleId":"com.example.demo"}}]}),
    );
    f.versions("123", 200);
    let submissions = f.submissions("123", 200);
    f.thread("123", conversation("123"));
    let out = f.poll(&[], true).await;
    let (versions, read) = &out.app_status["123"];
    assert_eq!(versions[0].state, "REJECTED");
    assert_eq!(read[0].state, "UNRESOLVED_ISSUES");
    assert_eq!(read[0].version_id.as_deref(), Some("v1"));
    assert_eq!(out.apps[0].name.as_deref(), Some("Demo"));
    assert_eq!(out.messages["123"].len(), 1);
    list.assert_calls(1);
    submissions.assert_calls(1);
}

#[tokio::test]
async fn unreadable_status_does_not_hide_messages() {
    let f = fixture();
    f.get("/iris/v1/apps".into(), 500, json!({}));
    f.versions("123", 500);
    f.app("123");
    let out = f.poll(&["123"], true).await;
    assert!(out.app_status.is_empty());
    assert_eq!(out.messages["123"].len(), 1);
    assert_eq!(out.auth, ReviewerAuthOutcome::VerifiedOk);
}

#[tokio::test]
async fn forbidden_and_unavailable_reads_are_never_an_authentication_alert() {
    let f = fixture();
    let forbidden = f.submissions("1", 403);
    f.submissions("2", 503);
    let out = f.poll(&["1", "2"], false).await;
    assert_eq!(out.auth, ReviewerAuthOutcome::Transient);
    assert!(out.messages.is_empty());
    forbidden.assert_calls(1);
}

#[tokio::test]
async fn rate_limit_stops_the_poll_and_resumes_at_the_same_app() {
    let f = fixture();
    f.app("1");
    let limited = f.submissions("2", 429);
    let later = f.submissions("3", 200);
    let next = AtomicUsize::new(0);
    let out = f.poll_from(&["1", "2", "3"], false, BUDGET, &next).await;
    assert_eq!(out.messages.len(), 1);
    assert_eq!(out.auth, ReviewerAuthOutcome::VerifiedOk);
    limited.assert_calls(1);
    later.assert_calls(0);
    assert_eq!(next.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn an_exhausted_budget_moves_on_so_later_apps_are_reached() {
    let f = fixture();
    f.server.mock(|when, then| {
        when.method(GET).path("/iris/v1/apps/1/reviewSubmissions");
        then.delay(Duration::from_secs(4))
            .json_body(json!({"data":[]}));
    });
    f.app("2");
    let short = Budget {
        app: Duration::from_millis(300),
        batch: Duration::from_millis(300),
    };
    let next = AtomicUsize::new(0);
    let out = f.poll_from(&["1", "2"], false, short, &next).await;
    assert!(out.messages.is_empty());
    assert_eq!(out.auth, ReviewerAuthOutcome::Transient);
    assert_eq!(next.load(Ordering::Relaxed), 1);
    // The next poll starts after the slow app, which then only loses its own share.
    let budget = Budget {
        app: Duration::from_secs(2),
        batch: Duration::from_secs(20),
    };
    let out = f.poll_from(&["1", "2"], false, budget, &next).await;
    assert_eq!(out.messages.keys().collect::<Vec<_>>(), ["2"]);
}

#[tokio::test]
async fn without_renewal_a_rejected_session_needs_the_user_and_stops_the_poll() {
    let f = fixture();
    f.app("1");
    f.submissions("2", 401);
    let later = f.submissions("3", 200);
    let out = f.poll(&["1", "2", "3"], false).await;
    let generation = source_generation(f.reviewer.cookie_path()).unwrap();
    assert_eq!(
        out.auth,
        ReviewerAuthOutcome::NeedsUser {
            generation,
            reason: Some("Apple rejected the saved session".into()),
        }
    );
    // What was read completely before the rejection is still reported.
    assert_eq!(out.messages.len(), 1);
    later.assert_calls(0);

    std::fs::remove_file(f.reviewer.cookie_path()).unwrap();
    let out = f.poll(&["1"], false).await;
    assert!(
        matches!(out.auth, ReviewerAuthOutcome::NeedsUser { generation, .. } if generation == "missing")
    );
}

#[tokio::test]
async fn a_source_replaced_during_the_read_is_not_an_alert() {
    let f = fixture();
    let error = anyhow!("reviewer_auth_required: HTTP 401 unauthenticated");
    assert_eq!(
        attention(&f.reviewer, "older".into(), &error),
        ReviewerAuthOutcome::Transient
    );
}

#[tokio::test]
async fn with_renewal_only_a_typed_user_action_alerts() {
    let mut f = fixture();
    f.reviewer.set_renewal_wait(Duration::from_millis(20));
    f.submissions("1", 401);
    let source = f.reviewer.cookie_path().to_owned();
    let root = f.reviewer.state_root_path().to_owned();
    // No answer from the host yet.
    assert_eq!(
        f.poll(&["1"], false).await.auth,
        ReviewerAuthOutcome::Transient
    );
    for (state, reason) in [("retry_later", "network"), ("needs_user", "read_refused")] {
        write_status(&root, &source, state, reason);
        assert_eq!(
            f.poll(&["1"], false).await.auth,
            ReviewerAuthOutcome::Transient,
            "{state}/{reason}"
        );
    }
    let generation = write_status(&root, &source, "needs_user", "two_factor");
    assert_eq!(
        f.poll(&["1"], false).await.auth,
        ReviewerAuthOutcome::NeedsUser {
            generation,
            reason: Some("Apple verification required".into()),
        }
    );
    // Reads that work prove recovery, whatever the last host status says.
    f.app("2");
    assert_eq!(
        f.poll(&["2"], false).await.auth,
        ReviewerAuthOutcome::VerifiedOk
    );
}
