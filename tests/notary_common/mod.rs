//! Shared fixtures for the Notary API v2 integration suites.
#![allow(dead_code)]
use asc_mcp::{
    client::ApiClient,
    notary::{LocalFilePolicy, SubmitConfig},
    protocol::{Server, Session},
};
use httpmock::{Method::GET, Mock, MockServer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::PathBuf, time::Duration};

pub const ID: &str = "0f9b8a7c-1234-4abc-8def-0123456789ab";
pub const BUCKET: &str = "notary-submissions-test";
pub const OBJECT: &str = "submissions/team/id/App.dmg";
pub const SIG_RE: &str = r"^AWS4-HMAC-SHA256 Credential=AKIDTEST/\d{8}/[a-z0-9-]+/s3/aws4_request, SignedHeaders=[a-z0-9;-]+, Signature=[0-9a-f]{64}$";

/// Canonical temp dir (macOS `/var` is a symlink) plus an allow-list policy.
pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub root: PathBuf,
    pub policy: LocalFilePolicy,
}

impl Fixture {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let policy = LocalFilePolicy::allowed_dirs(std::slice::from_ref(&root)).unwrap();
        Self { dir, root, policy }
    }
    pub fn write(&self, name: &str, bytes: &[u8]) -> String {
        let path = self.root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path.to_str().unwrap().to_string()
    }
    pub fn client(&self, notary: &MockServer, s3: &MockServer) -> ApiClient {
        ApiClient::with_endpoint(&notary.base_url())
            .unwrap()
            .with_s3_endpoint(&s3.base_url())
            .unwrap()
            .with_notary_file_policy(self.policy.clone())
    }
    pub fn server(&self, notary: &MockServer, s3: &MockServer) -> Server {
        server(self.client(notary, s3))
    }
}

pub fn server(client: ApiClient) -> Server {
    Server {
        api: Some(client),
        reviewer: None,
        developer: None,
    }
}

pub fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Millisecond polling for deterministic wait tests.
pub fn fast() -> SubmitConfig {
    SubmitConfig {
        poll_interval: Some(Duration::from_millis(40)),
        poll_timeout: Some(Duration::from_secs(10)),
        ..SubmitConfig::default()
    }
}

pub fn create_body(object: &str) -> Value {
    json!({"data": {"id": ID, "type": "newSubmissions", "attributes": {
        "awsAccessKeyId": "AKIDTEST",
        "awsSecretAccessKey": "secret-key-material",
        "awsSessionToken": "SESSIONTOKEN",
        "bucket": BUCKET,
        "object": object
    }}})
}

pub fn status_body(status: &str) -> Value {
    json!({"data": {"id": ID, "type": "submissions", "attributes": {
        "status": status, "name": "App.dmg", "createdDate": "2026-01-02T03:04:05.000Z"
    }}})
}

/// `POST /notary/v2/submissions` returning S3 credentials for `object`.
pub async fn create_mock<'a>(
    notary: &'a MockServer,
    name: &str,
    sha256: &str,
    object: &str,
) -> Mock<'a> {
    let body = json!({"submissionName": name, "sha256": sha256});
    notary
        .mock_async(|when, then| {
            when.method(httpmock::Method::POST)
                .path("/notary/v2/submissions")
                .header("authorization", "Bearer offline-test-token")
                .json_body(body);
            then.status(200).json_body(create_body(object));
        })
        .await
}

pub async fn status_mock<'a>(notary: &'a MockServer, code: u16, status: &str) -> Mock<'a> {
    notary
        .mock_async(|when, then| {
            when.method(GET)
                .path(format!("/notary/v2/submissions/{ID}"))
                .header("authorization", "Bearer offline-test-token");
            then.status(code).json_body(status_body(status));
        })
        .await
}

/// Serves `GET /notary/v2/submissions/{ID}` steps in order; the last persists.
/// The next mock is registered before the previous one is deleted, so there is
/// never a gap (earlier mocks win while both exist).
pub struct Sequence<'a> {
    server: &'a MockServer,
    current: Mock<'a>,
    rest: Vec<(u16, Value)>,
}

impl<'a> Sequence<'a> {
    pub async fn start(server: &'a MockServer, mut steps: Vec<(u16, Value)>) -> Sequence<'a> {
        let first = steps.remove(0);
        steps.reverse();
        Sequence {
            server,
            current: Self::register(server, first).await,
            rest: steps,
        }
    }
    async fn register(server: &'a MockServer, (code, body): (u16, Value)) -> Mock<'a> {
        server
            .mock_async(|when, then| {
                when.method(GET)
                    .path(format!("/notary/v2/submissions/{ID}"));
                then.status(code).json_body(body);
            })
            .await
    }
    /// Advances through the remaining steps; resolves once the last is live.
    pub async fn drive(mut self) -> Mock<'a> {
        while let Some(step) = self.rest.pop() {
            let remaining = self.rest.len();
            let next = Self::register(self.server, step).await;
            let current = &self.current;
            wait_until(
                &format!("sequence step ({remaining} left) to be polled"),
                || async { current.calls_async().await >= 1 },
            )
            .await;
            self.current.delete_async().await;
            self.current = next;
        }
        self.current
    }
}

/// Bound for test coordination loops so regressions fail fast.
pub const COORDINATION_TIMEOUT: Duration = Duration::from_secs(5);

/// Polls `ready` every 2 ms; panics with `what` after [`COORDINATION_TIMEOUT`].
pub async fn wait_until<F, Fut>(what: &str, mut ready: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let wait = async {
        while !ready().await {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    if tokio::time::timeout(COORDINATION_TIMEOUT, wait)
        .await
        .is_err()
    {
        panic!("timed out after {COORDINATION_TIMEOUT:?} waiting for {what}");
    }
}

pub async fn dispatch_tool(server: &Server, name: &str, args: Value) -> Value {
    let session = Session::default();
    session
        .initialized
        .store(true, std::sync::atomic::Ordering::Release);
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":name,"arguments":args}});
    server.dispatch(&request, &session).await.unwrap()["result"].clone()
}

/// Fails the test when a catch-all mock saw any request.
pub async fn no_calls(server: &MockServer) -> Mock<'_> {
    server
        .mock_async(|when, then| {
            when.path_prefix("/");
            then.status(500);
        })
        .await
}

/// Writes `App.dmg`, mocks submission creation and a successful S3 `PutObject`.
pub async fn upload_ok(fx: &Fixture, notary: &MockServer, s3: &MockServer) -> String {
    let body = b"notarization-payload";
    let path = fx.write("App.dmg", body);
    create_mock(notary, "App.dmg", &sha(body), OBJECT).await;
    s3.mock_async(|when, then| {
        when.method(httpmock::Method::PUT)
            .path("/notary-submissions-test/submissions/team/id/App.dmg");
        then.status(200);
    })
    .await;
    path
}

/// `GET /logs` answering with a presigned URL on `log_host` (`log_path` carries
/// a query token that must never reach clients).
pub async fn logs_mock<'a>(notary: &'a MockServer, url: &str) -> Mock<'a> {
    let body =
        json!({"data":{"id":ID,"type":"submissionsLog","attributes":{"developerLogUrl":url}}});
    notary
        .mock_async(|when, then| {
            when.method(GET)
                .path(format!("/notary/v2/submissions/{ID}/logs"))
                .header("authorization", "Bearer offline-test-token");
            then.status(200).json_body(body);
        })
        .await
}

pub const TOKEN: &str = "SECRETSIG";

pub fn invalid_log() -> Value {
    json!({"logFormatVersion":1,"jobId":ID,"status":"Invalid","statusSummary":"The archive contains critical validation errors","statusCode":4000,
        "issues":[{"severity":"error","code":null,"path":"App.app/Contents/MacOS/App","message":"The binary is not signed with a valid Developer ID certificate."}],
        "ticketContents":null})
}

/// Log file served without credentials from `server`; returns its presigned URL.
pub async fn log_file<'a>(server: &'a MockServer, body: Value) -> (String, Mock<'a>) {
    let mock = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/dev-log.json")
                .query_param("X-Amz-Signature", TOKEN)
                .header_missing("authorization")
                .header_missing("cookie");
            then.status(200).json_body(body);
        })
        .await;
    (
        server.url(format!("/dev-log.json?X-Amz-Signature={TOKEN}")),
        mock,
    )
}
