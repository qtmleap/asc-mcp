use super::*;
use httpmock::{Method::GET, Method::POST, MockServer};

const BODY: &str = "Thanks, fixed";

struct Remote {
    developer: Option<(&'static str, &'static str)>,
    draft: Value,
}
fn mount(server: &MockServer, remote: &Remote) {
    let get = |path: &str, body: Value| {
        server.mock(|w, t| {
            w.method(GET).path(path);
            t.json_body(body);
        });
    };
    get(
        "/iris/v1/apps/123/reviewSubmissions",
        json!({"data":[{"id":"s1","attributes":{"state":"COMPLETE"}}]}),
    );
    // Closed thread: a send would be refused, reconciliation is still possible.
    get(
        "/iris/v1/resolutionCenterThreads",
        json!({"data":[{"id":"t1","attributes":{"state":"CLOSED","canDeveloperAddNote":false}}]}),
    );
    get(
        "/iris/v1/resolutionCenterThreads/t1/resolutionCenterDraftMessage",
        json!({"data":remote.draft}),
    );
    let message = |id: &str, body: &str, actor: &str| {
        json!({"id":id,"attributes":{"createdDate":"2026-01-01T00:00:00Z","messageBody":body},
        "relationships":{"fromActor":{"data":{"type":"actors","id":actor}}}})
    };
    let mut data = vec![message("m1", "Please explain", "a")];
    data.extend(remote.developer.map(|(id, body)| message(id, body, "u")));
    get(
        "/iris/v1/resolutionCenterThreads/t1/resolutionCenterMessages",
        json!({"data":data,"included":[
            {"type":"actors","id":"a","attributes":{"actorType":"APPLE"}},{"type":"actors","id":"u","attributes":{"actorType":"USER"}}]}),
    );
}
struct Fixture {
    server: MockServer,
    dir: tempfile::TempDir,
    r: Reviewer,
}
fn fixture(state: &str, age: i64, remote: Remote) -> Fixture {
    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let r = Reviewer::for_test(&server.base_url(), dir.path());
    mount(&server, &remote);
    r.save_record(&Record {
        app_id: "123".into(),
        submission_id: "s1".into(),
        thread_id: "t1".into(),
        expected_apple_message_id: "m1".into(),
        body_hash: body_hash(BODY),
        intent_at: Utc::now().timestamp() - age,
        prior_message_ids: vec!["m1".into()],
        draft_id: None,
        response_message_id: None,
        state: state.into(),
        http_status: None,
        error_kind: None,
    })
    .unwrap();
    Fixture { server, dir, r }
}
impl Fixture {
    async fn go(&self, confirm: Option<&str>) -> Result<Value> {
        self.r.reconcile_reply("123", "s1", "t1", confirm).await
    }
    fn state(&self) -> String {
        self.r.load_record("t1").unwrap().unwrap().state
    }
    fn audits(&self) -> Vec<PathBuf> {
        fs::read_dir(self.dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().contains(".audit-"))
            .collect()
    }
}
const OLD: i64 = 100_000;

#[tokio::test]
async fn delivery_needs_a_matching_message_and_confirmation() {
    let remote = Remote {
        developer: Some(("m2", BODY)),
        draft: Value::Null,
    };
    let f = fixture("send_attempted", 60, remote);
    let post = f.server.mock(|w, t| {
        w.method(POST);
        t.status(500);
    });
    let preview = f.go(None).await.unwrap();
    assert_eq!(preview["action"], "mark_delivered");
    assert_eq!(f.state(), "send_attempted");
    assert!(f.go(Some("wrong")).await.is_err());
    assert!(f.audits().is_empty());
    let done = f.go(preview["confirm_token"].as_str()).await.unwrap();
    assert_eq!(done["status"], "delivered");
    assert_eq!(done["message_id"], "m2");
    assert_eq!(f.state(), "delivered");
    let audit: Value = serde_json::from_slice(&fs::read(&f.audits()[0]).unwrap()).unwrap();
    assert_eq!(audit["previous_record"]["state"], "send_attempted");
    assert!(!audit.to_string().contains(BODY));
    post.assert_calls(0);
}

#[tokio::test]
async fn unknown_send_is_archived_as_unknown_never_delivered() {
    let remote = Remote {
        developer: Some(("m2", "<p>Something else</p>")),
        draft: Value::Null,
    };
    let f = fixture("send_attempted", OLD, remote);
    let preview = f.go(None).await.unwrap();
    assert_eq!(preview["action"], "archive_unresolved");
    assert_eq!(preview["warnings"].as_array().unwrap().len(), 2);
    assert_eq!(preview["new_developer_message_ids"], json!(["m2"]));
    f.go(preview["confirm_token"].as_str()).await.unwrap();
    assert_eq!(f.state(), ARCHIVED);
    let args = json!({"app_id":"123","review_submission_id":"s1","thread_id":"t1"});
    let status = f.r.reply_status(&args).await.unwrap();
    assert_eq!(status["status"], "archived_unresolved");
    assert_eq!(status["delivery"], "unknown");
    let again = f.go(None).await.unwrap();
    assert_eq!(again["status"], "nothing_to_reconcile");
}

#[tokio::test]
async fn recent_attempt_or_remote_draft_cannot_be_archived() {
    for (age, draft) in [
        (60, Value::Null),
        (
            OLD,
            json!({"id":"d1","type":"resolutionCenterDraftMessages"}),
        ),
    ] {
        let remote = Remote {
            developer: None,
            draft,
        };
        let f = fixture("draft_created", age, remote);
        let preview = f.go(None).await.unwrap();
        assert_eq!(preview["action"], Value::Null);
        assert_eq!(preview["confirm_token"], Value::Null);
        assert_eq!(preview["blockers"].as_array().unwrap().len(), 1);
        let error = f.go(Some(&"0".repeat(64))).await.unwrap_err().to_string();
        assert!(error.starts_with("reviewer_reconcile_refused"), "{error}");
        assert_eq!(f.state(), "draft_created");
    }
}

#[tokio::test]
async fn changed_evidence_and_wrong_targets_are_refused() {
    let quiet = || Remote {
        developer: None,
        draft: Value::Null,
    };
    let f = fixture("intent", OLD, quiet());
    let token = f.go(None).await.unwrap()["confirm_token"].clone();
    let mut record = f.r.load_record("t1").unwrap().unwrap();
    record.state = "send_attempted".into();
    f.r.save_record(&record).unwrap();
    let error = f.go(token.as_str()).await.unwrap_err().to_string();
    assert!(error.starts_with("reviewer_reconcile_stale"), "{error}");
    assert!(f.audits().is_empty());
    assert!(f.r.reconcile_reply("999", "s1", "t1", None).await.is_err());
    assert!(
        f.r.reconcile_reply("123", "s1", "../t", None)
            .await
            .is_err()
    );
    let none = f.r.reconcile_reply("123", "s1", "t9", None).await.unwrap();
    assert_eq!(none["status"], "no_record");
}
