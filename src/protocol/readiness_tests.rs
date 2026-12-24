//! App Privacy in the readiness report, merged from the reviewer session.
use super::*;
use crate::reviewer::Reviewer;
use httpmock::{Method::GET, MockServer};

const TIMESTAMP: &str = "2026-01-02T03:04:05Z";

struct Fixture {
    apple: MockServer,
    iris: MockServer,
    dir: tempfile::TempDir,
}

/// The version is readable; every other public read is absent, so those
/// checks stay unknown and only App Privacy varies.
fn fixture(publish_state: Option<Value>) -> Fixture {
    let fixture = Fixture {
        apple: MockServer::start(),
        iris: MockServer::start(),
        dir: tempfile::tempdir().unwrap(),
    };
    fixture.apple.mock(|when, then| {
        when.method(GET).path("/v1/appStoreVersions/v1");
        then.json_body(json!({"data":{"type":"appStoreVersions","id":"v1",
            "attributes":{"platform":"IOS","versionString":"1.0"},
            "relationships":{"app":{"data":{"type":"apps","id":"123"}}}}}));
    });
    if let Some(attributes) = publish_state {
        for (path, body) in [
            (
                "/iris/v1/apps/123",
                json!({"data":{"type":"apps","id":"123"}}),
            ),
            (
                "/iris/v1/apps/123/dataUsages",
                json!({"data":[{"type":"appDataUsages","id":"usage1","relationships":{
                "app":{"data":{"type":"apps","id":"123"}},
                "dataProtection":{"data":{"type":"appDataUsageDataProtections","id":"DATA_NOT_COLLECTED"}}}}]}),
            ),
            (
                "/iris/v1/apps/123/dataUsagePublishState",
                json!({"data":{"type":"appDataUsagesPublishState","id":"pub1","attributes":attributes}}),
            ),
        ] {
            fixture.iris.mock(|when, then| {
                when.method(GET).path(path);
                then.header("content-type", "application/json")
                    .json_body(body);
            });
        }
    }
    fixture
}

impl Fixture {
    fn server(&self, session: bool) -> Server {
        Server {
            api: Some(ApiClient::with_endpoint(&self.apple.base_url()).unwrap()),
            reviewer: session.then(|| Reviewer::for_test(&self.iris.base_url(), self.dir.path())),
            developer: None,
        }
    }
}

async fn report(server: &Server, context: &Context) -> Value {
    let session = Session::default();
    session.initialized.store(true, Ordering::Release);
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
        "name":"check_submission_readiness","arguments":{"app_id":"123","version_id":"v1"}}});
    let response = server
        .dispatch_in(&request, &session, context)
        .await
        .unwrap();
    assert_eq!(response["result"]["isError"], false, "{response}");
    assert!(!response.to_string().contains("secret-sentinel"));
    response["result"]["structuredContent"].clone()
}

fn privacy(report: &Value) -> &Value {
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["id"] == "app_privacy")
        .unwrap()
}

#[tokio::test]
async fn session_read_resolves_app_privacy() {
    for (attributes, status) in [
        (json!({"published":true,"lastPublished":TIMESTAMP}), "pass"),
        (json!({"published":false,"lastPublished":null}), "fail"),
    ] {
        let fixture = fixture(Some(attributes));
        let report = report(&fixture.server(true), &Context::default()).await;
        assert_eq!(privacy(&report)["status"], status, "{report}");
    }
}

#[tokio::test]
async fn app_privacy_stays_unknown_without_a_session_or_after_an_error() {
    let published = fixture(Some(json!({"published":true,"lastPublished":TIMESTAMP})));
    let without = report(&published.server(false), &Context::default()).await;
    assert_eq!(privacy(&without)["status"], "unknown");

    let failing = fixture(None);
    let failed = report(&failing.server(true), &Context::default()).await;
    assert_eq!(privacy(&failed)["status"], "unknown");
    // The two reports match, so a session failure is not described anywhere.
    assert_eq!(privacy(&failed), privacy(&without));
}

/// Runs its body in a child process, because the policy comes from the
/// environment and other tests share this one.
#[tokio::test]
async fn refused_privacy_read_sends_nothing_and_stays_unknown() {
    const NAME: &str =
        "protocol::readiness_tests::refused_privacy_read_sends_nothing_and_stays_unknown";
    if std::env::var_os("ASC_TOOLS_DENY").is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME])
            .env("ASC_TOOLS_DENY", "get_app_privacy_details")
            .output()
            .unwrap();
        let output = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success(), "{output}");
        assert!(output.contains("1 passed"), "{output}");
        return;
    }
    let fixture = fixture(None);
    let session_requests = fixture.iris.mock(|when, then| {
        when.any_request();
        then.status(200);
    });
    let context = Context {
        discovery: std::sync::Arc::new(discovery::Config::from_env().unwrap()),
        ..Context::default()
    };
    let report = report(&fixture.server(true), &context).await;
    assert_eq!(privacy(&report)["status"], "unknown");
    session_requests.assert_calls(0);
}
