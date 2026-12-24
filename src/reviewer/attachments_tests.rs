use super::*;
use crate::notary::LocalFilePolicy;
use httpmock::{Method::GET, Mock, MockServer};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfixture";

struct Fixture {
    server: MockServer,
    r: Reviewer,
    _state: tempfile::TempDir,
    root: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        let server = MockServer::start();
        let state = tempfile::tempdir().unwrap();
        let r = Reviewer::for_test(&server.base_url(), state.path());
        server.mock(|w, t| {
            w.method(GET).path("/iris/v1/apps/123/reviewSubmissions");
            t.json_body(json!({"data":[{"id":"s1"}]}));
        });
        server.mock(|w, t| {
            w.method(GET)
                .path("/iris/v1/resolutionCenterThreads")
                .query_param("filter[reviewSubmission]", "s1");
            t.json_body(json!({"data":[{"id":"t1"}]}));
        });
        Self {
            server,
            r,
            _state: state,
            root: tempfile::tempdir().unwrap(),
        }
    }
    fn attachment(&self, name: &str, size: Value, url: &str) {
        let body = json!({"data":[{"id":"m1","type":"resolutionCenterMessages","attributes":{},
            "relationships":{"resolutionCenterMessageAttachments":{"data":[{"type":"resolutionCenterMessageAttachments","id":"att1"}]}}}],
            "included":[{"type":"resolutionCenterMessageAttachments","id":"att1","attributes":{"fileName":name,"fileSize":size,"downloadUrl":url}}]});
        self.server.mock(|w, t| {
            w.method(GET)
                .path("/iris/v1/resolutionCenterThreads/t1/resolutionCenterMessages");
            t.json_body(body);
        });
    }
    fn file(&self, status: u16, bytes: &[u8]) -> Mock<'_> {
        self.server.mock(|w, t| {
            // Session credentials must not travel with the signed URL.
            w.method(GET)
                .path("/signed/file")
                .header_missing("cookie")
                .header_missing("authorization");
            t.status(status)
                .header("Location", "https://evil.example/")
                .body(bytes);
        })
    }
    fn url(&self) -> String {
        format!(
            "{}/signed/file?sig=secret-signature",
            self.server.base_url()
        )
    }
    fn args(&self, output: &Path) -> Value {
        json!({"app_id":"123","review_submission_id":"s1","thread_id":"t1","attachment_id":"att1","output_dir":output})
    }
    async fn run_in(&self, args: Value, policy: &LocalFilePolicy) -> Result<Value> {
        self.r
            .session_call("download_review_attachment", &args, policy, None)
            .await
            .map(Option::unwrap)
    }
    async fn run(&self) -> Result<Value> {
        let policy = LocalFilePolicy::allowed_dirs(&[self.root.path().to_owned()]).unwrap();
        self.run_in(self.args(self.root.path()), &policy).await
    }
    fn saved(&self) -> usize {
        fs::read_dir(self.root.path()).unwrap().count()
    }
}

#[tokio::test]
async fn saves_verified_content_under_a_generated_name_once() {
    let f = Fixture::new();
    f.attachment("../../\u{202e}evil.PNG", json!(PNG.len()), &f.url());
    let file = f.file(200, PNG);
    let out = f.run().await.unwrap();
    file.assert_calls(1);
    let path = PathBuf::from(out["path"].as_str().unwrap());
    assert_eq!(fs::read(&path).unwrap(), PNG);
    assert_eq!(
        path.parent().unwrap(),
        fs::canonicalize(f.root.path()).unwrap()
    );
    let name = path.file_name().unwrap().to_str().unwrap();
    assert!(name.starts_with("review-attachment-att1-") && name.ends_with(".png"));
    assert_eq!(out["original_file_name_untrusted"], "../../evil.PNG");
    assert!(!out.to_string().contains("secret-signature"));
    #[cfg(unix)]
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let again = f.run().await.unwrap_err().to_string();
    assert!(again.starts_with("reviewer_download_exists"), "{again}");
    assert_eq!(f.saved(), 1);
}

#[tokio::test]
async fn refuses_unsafe_metadata_before_downloading() {
    let evil = "https://evil.example/file?sig=secret-signature";
    let lookalike = "https://notapple.com/file?sig=secret-signature";
    let plain = "http://a.apple.com/file?sig=secret-signature";
    let user = "https://u:p@a.apple.com/file?sig=secret-signature";
    let ok = "valid";
    for (name, size, url, code) in [
        ("a.zip", json!(8), ok, "reviewer_attachment_type_refused"),
        ("a.html", json!(8), ok, "reviewer_attachment_type_refused"),
        ("noext", json!(8), ok, "reviewer_attachment_type_refused"),
        (
            "a.png",
            json!(64 * 1024 * 1024 + 1),
            ok,
            "reviewer_attachment_too_large",
        ),
        (
            "a.txt",
            json!(8 * 1024 * 1024 + 1),
            ok,
            "reviewer_attachment_too_large",
        ),
        ("a.png", json!(0), ok, "reviewer_attachment_unavailable"),
        ("a.png", Value::Null, ok, "reviewer_attachment_unavailable"),
        ("a.png", json!(8), evil, "reviewer_attachment_url_refused"),
        (
            "a.png",
            json!(8),
            lookalike,
            "reviewer_attachment_url_refused",
        ),
        ("a.png", json!(8), plain, "reviewer_attachment_url_refused"),
        ("a.png", json!(8), user, "reviewer_attachment_url_refused"),
    ] {
        let f = Fixture::new();
        let url = if url == ok { f.url() } else { url.to_owned() };
        f.attachment(name, size, &url);
        let file = f.file(200, PNG);
        let error = f.run().await.unwrap_err().to_string();
        assert!(error.starts_with(code), "{name}: {error}");
        assert!(!error.contains("secret-signature"));
        file.assert_calls(0);
        assert_eq!(f.saved(), 0);
    }
}

#[tokio::test]
async fn refuses_content_that_differs_from_its_metadata() {
    for (name, size, status, body, code) in [
        (
            "a.png",
            8,
            200,
            &b"MZ\x90\0\x03\0\0\0"[..],
            "reviewer_attachment_type_refused",
        ),
        (
            "a.jpg",
            PNG.len(),
            200,
            PNG,
            "reviewer_attachment_type_refused",
        ),
        (
            "a.png",
            PNG.len() - 1,
            200,
            PNG,
            "reviewer_attachment_size_mismatch",
        ),
        (
            "a.png",
            PNG.len() + 1,
            200,
            PNG,
            "reviewer_attachment_size_mismatch",
        ),
        (
            "a.png",
            PNG.len(),
            302,
            PNG,
            "reviewer_attachment_download_failed: HTTP 302",
        ),
        (
            "a.png",
            PNG.len(),
            403,
            PNG,
            "reviewer_attachment_download_failed: HTTP 403",
        ),
    ] {
        let f = Fixture::new();
        f.attachment(name, json!(size), &f.url());
        f.file(status, body);
        let error = f.run().await.unwrap_err().to_string();
        assert!(error.starts_with(code), "{error}");
        assert_eq!(f.saved(), 0);
    }
}

#[tokio::test]
async fn ownership_and_link_are_verified_first() {
    let f = Fixture::new();
    f.attachment("a.png", json!(PNG.len()), &f.url());
    let file = f.file(200, PNG);
    let policy = LocalFilePolicy::allowed_dirs(&[f.root.path().to_owned()]).unwrap();
    for (key, value, code) in [
        (
            "review_submission_id",
            "s2",
            "reviewer_attachment_target_mismatch",
        ),
        ("thread_id", "t2", "reviewer_attachment_target_mismatch"),
        ("attachment_id", "att2", "reviewer_attachment_not_found"),
        ("attachment_id", "../x", "invalid identifier"),
    ] {
        let mut args = f.args(f.root.path());
        args[key] = json!(value);
        let error = f.run_in(args, &policy).await.unwrap_err().to_string();
        assert!(error.starts_with(code), "{error}");
    }
    file.assert_calls(0);
}

#[tokio::test]
async fn destination_must_be_an_explicitly_allowed_directory() {
    let f = Fixture::new();
    let outside = tempfile::tempdir().unwrap();
    let allowed = LocalFilePolicy::allowed_dirs(&[f.root.path().to_owned()]).unwrap();
    for policy in [LocalFilePolicy::Disabled, LocalFilePolicy::Unrestricted] {
        let error = f
            .run_in(f.args(f.root.path()), &policy)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("reviewer_download_disabled"), "{error}");
    }
    let mut refused = vec![
        outside.path().to_owned(),
        f.root.path().join("missing"),
        f.root.path().join(".."),
        PathBuf::from("relative"),
    ];
    #[cfg(unix)]
    {
        let link = f.root.path().join("link");
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        refused.push(link);
    }
    for path in refused {
        let error = f
            .run_in(f.args(&path), &allowed)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("reviewer_download_directory_refused"),
            "{error}"
        );
    }
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
}
