//! Offline checks of the operator reviewer commands through the real binary.
//! Matching, blockers and confirmation are covered by the library's mock-server
//! tests; here only paths that end before any request to Apple are run.
#![cfg(unix)]
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;

struct Cli {
    home: TempDir,
}
impl Cli {
    fn new() -> Self {
        let cli = Self {
            home: tempfile::tempdir().unwrap(),
        };
        fs::create_dir(cli.root()).unwrap();
        fs::set_permissions(cli.root(), fs::Permissions::from_mode(0o700)).unwrap();
        cli
    }
    fn root(&self) -> PathBuf {
        self.home.path().join("state")
    }
    /// Own HOME and state, no session, and a proxy that accepts no connection:
    /// nothing can use a real session or reach Apple.
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_asc-mcp"))
            .args(args)
            .env_clear()
            .env("HOME", self.home.path())
            .env("ASC_REVIEW_STATE_ROOT", self.root())
            .env("ASC_REVIEW_COOKIE_PATH", self.root().join("session.cookie"))
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }
    fn reconcile(&self, app: &str, submission: &str, thread: &str, more: &[&str]) -> Output {
        let mut args = vec!["reviewer-reconcile", "--app-id", app];
        args.extend(["--submission-id", submission, "--thread-id", thread]);
        args.extend(more);
        self.run(&args)
    }
    fn write(&self, name: &str, value: &Value) -> Vec<u8> {
        let path = self.root().join(name);
        let bytes = serde_json::to_vec_pretty(value).unwrap();
        fs::write(&path, &bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        bytes
    }
    fn record(&self, state: &str) -> Vec<u8> {
        self.write(
            "reply-t1.json",
            &json!({"app_id":"123","submission_id":"s1","thread_id":"t1",
                "expected_apple_message_id":"m1","body_hash":"0".repeat(64),"intent_at":1,
                "prior_message_ids":["m1"],"draft_id":null,"response_message_id":null,
                "state":state}),
        )
    }
    fn read(&self, name: &str) -> Vec<u8> {
        fs::read(self.root().join(name)).unwrap()
    }
    fn audits(&self) -> usize {
        fs::read_dir(self.root())
            .unwrap()
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_string_lossy().contains(".audit-")
            })
            .count()
    }
}
fn stdout(output: &Output) -> Value {
    assert!(output.status.success(), "{}", stderr(output));
    serde_json::from_slice(&output.stdout).unwrap()
}
fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn reconcile_reports_when_there_is_nothing_to_do() {
    let cli = Cli::new();
    let none = stdout(&cli.reconcile("123", "s1", "t1", &[]));
    assert_eq!(none["status"], "no_record");
    assert_eq!(none["changed"], false);
    for phase in ["delivered", "reset", "archived"] {
        let before = cli.record(phase);
        for more in [&[][..], &["--confirm", "token"]] {
            let done = stdout(&cli.reconcile("123", "s1", "t1", more));
            assert_eq!(done["status"], "nothing_to_reconcile");
            assert_eq!(done["phase"], phase);
        }
        assert_eq!(cli.read("reply-t1.json"), before);
    }
    assert_eq!(cli.audits(), 0);
}

#[test]
fn reconcile_passes_each_id_in_its_own_place() {
    let cli = Cli::new();
    let before = cli.record("send_attempted");
    for (app, submission) in [("999", "s1"), ("123", "s9")] {
        let refused = cli.reconcile(app, submission, "t1", &[]);
        assert_eq!(refused.status.code(), Some(1));
        assert!(refused.stdout.is_empty());
        assert!(stderr(&refused).contains("reviewer_reply_target_mismatch"));
    }
    let invalid = cli.reconcile("123", "s1", "../t1", &[]);
    assert!(stderr(&invalid).contains("invalid identifier argument"));
    assert_eq!(cli.read("reply-t1.json"), before);
}

#[test]
fn reconcile_without_a_session_changes_nothing() {
    let cli = Cli::new();
    let before = cli.record("send_attempted");
    for more in [&[][..], &["--confirm", "token"]] {
        let refused = cli.reconcile("123", "s1", "t1", more);
        assert_eq!(refused.status.code(), Some(1));
        assert!(refused.stdout.is_empty());
        assert!(
            stderr(&refused).contains("reviewer_session_required"),
            "{}",
            stderr(&refused)
        );
    }
    assert_eq!(cli.read("reply-t1.json"), before);
    assert_eq!(cli.audits(), 0);
}

#[test]
fn reconcile_requires_every_id() {
    let cli = Cli::new();
    let output = cli.run(&["reviewer-reconcile", "--app-id", "123"]);
    assert_eq!(output.status.code(), Some(2));
    let text = stderr(&output);
    assert!(text.contains("--submission-id") && text.contains("--thread-id"));
}

#[test]
fn check_uses_the_given_app_and_reports_a_block() {
    let cli = Cli::new();
    for (args, reason) in [
        (&["reviewer-check"][..], "ASC_REVIEW_APP_ID_required"),
        (
            &["reviewer-check", "--app-id", "../x"],
            "invalid app_id: digits only",
        ),
        (
            &["reviewer-check", "--app-id", "456"],
            "reviewer_session_required",
        ),
    ] {
        let output = cli.run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["status"], "blocked");
        let text = value["reason"].as_str().unwrap();
        assert!(text.contains(reason), "{text}");
    }
}

#[test]
fn acknowledgement_only_touches_the_given_app() {
    let cli = Cli::new();
    cli.write(
        "messages-456.json",
        &json!({"app_id":"456","messages":[{"id":"m1","actor_type":"APPLE"}],"checked_at":"x"}),
    );
    let token = {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(cli.read("messages-456.json")))
    };
    // Without the app, or with another one, the token matches no snapshot.
    for app in [&[][..], &["--app-id", "789"]] {
        let args = [&["reviewer-check", "--ack", &token][..], app].concat();
        assert_eq!(cli.run(&args).status.code(), Some(1));
    }
    let args = ["reviewer-check", "--app-id", "456", "--ack", &token];
    assert_eq!(stdout(&cli.run(&args))["status"], "acknowledged");
    let state: Value = serde_json::from_slice(&cli.read("state-456.json")).unwrap();
    assert!(state["seen"]["m1"].is_string());
    assert!(!cli.root().join("state.json").exists());
    assert!(!cli.root().join("state-789.json").exists());
}
