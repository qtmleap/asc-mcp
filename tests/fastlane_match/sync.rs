//! Sync, status and process behaviour against the mock executable.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

const ARGV: &str = "match appstore --platform ios --storage_mode git --readonly true --force false \
    --force_for_new_devices false --force_for_new_certificates false --renew_expired_certs false";
const SECRETS: [&str; 4] = [
    "sentinel-password-7f3a",
    "eyJhbGciOiJub25lIn0.c2VudGluZWw.c2ln",
    "https://user:sentinel-pass@git.example/repo.git",
    "-----BEGIN PRIVATE KEY-----",
];

fn log(fixture: &Fixture, name: &str) -> String {
    fs::read_to_string(fixture.path("log").join(name)).unwrap()
}
fn status(session: &mut Session) -> Value {
    session.call(STATUS, json!({}))["result"]["structuredContent"].clone()
}
fn wait_for(mut done: impl FnMut() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("condition not reached");
}

#[test]
fn status_and_sync_are_isolated_and_exact() {
    let fixture = Fixture::new();
    let forbidden = [
        "MATCH_FORCE",
        "MATCH_READONLY",
        "FASTLANE_ENV",
        "ASC_MCP_AUTH_TOKENS",
    ];
    let mut settings: Vec<_> = forbidden.map(|key| (key, "sentinel-forbidden")).into();
    settings.push(("MATCH_PASSWORD", SECRETS[0]));
    let mut session = fixture.serve(true, &settings);
    let mut before = status(&mut session);
    // The design fixes the members of these lists, not their order.
    for key in ["allowed_types", "allowed_platforms"] {
        let list = before[key].as_array_mut().expect(key);
        list.sort_by_key(|v| v.as_str().map(str::to_owned));
    }
    for (key, expected) in [
        ("enabled", json!(true)),
        ("mode", json!("readonly_only")),
        ("supported_platform", json!(true)),
        ("fastlane_available", json!(true)),
        ("fastlane_version", json!("2.237.0")),
        ("fastlane_version_supported", json!(true)),
        ("allowed_types", json!(["adhoc", "appstore", "development"])),
        ("allowed_platforms", json!(["catalyst", "ios", "macos"])),
        ("appfile_configured", json!(false)),
        ("config_drift_detected", json!(false)),
        ("in_progress", json!(false)),
        ("last_run", Value::Null),
        ("ready", json!(true)),
        ("blocking_reasons", json!([])),
    ] {
        assert_eq!(before[key], expected, "{key}: {before}");
    }
    let hash = hex::encode(Sha256::digest(b"# synthetic\n"));
    assert_eq!(before["matchfile_sha256"], hash);
    assert_eq!(before["auth_configured"]["match_password"], true);

    let preview = json!({"type":"appstore","platform":"ios","dry_run":true});
    let response = session.call(SYNC, preview);
    let planned = &response["result"]["structuredContent"];
    assert_eq!(planned["status"], "preview", "{response}");
    let argv: Vec<&str> = ARGV.split_whitespace().collect();
    let planned = planned["planned_argv"].as_array().unwrap();
    let tail = &planned[planned.len() - argv.len()..];
    assert_eq!(json!(tail), json!(argv));
    assert!(!fixture.ran(), "a preview ran Fastlane");

    let response = session.call(SYNC, appstore());
    let done = &response["result"]["structuredContent"];
    assert_eq!(done["status"], "completed", "{response}");
    assert_eq!(log(&fixture, "argv").lines().collect::<Vec<_>>(), argv);
    assert_eq!(log(&fixture, "cwd").trim(), "fastlane");
    assert_eq!(log(&fixture, "staged").trim(), "Matchfile");
    assert_eq!(log(&fixture, "matchfile"), "# synthetic\n");
    let env = log(&fixture, "env");
    let env: HashMap<&str, &str> = env.lines().filter_map(|l| l.split_once('=')).collect();
    for key in forbidden {
        assert!(!env.contains_key(key), "{key} reached Fastlane");
    }
    assert!(
        !env.keys()
            .any(|k| k.starts_with("ASC_") || *k == "HTTPS_PROXY")
    );
    assert_eq!(env["MATCH_PASSWORD"], SECRETS[0]);
    assert_eq!((env["CI"], env["GIT_TERMINAL_PROMPT"]), ("true", "0"));
    for path in [env["TMPDIR"], log(&fixture, "pwd").trim()] {
        assert!(
            !std::path::Path::new(path).exists(),
            "{path} was not removed"
        );
    }
    let after = status(&mut session);
    assert_eq!(after["last_run"]["status"], "completed", "{after}");
    assert_eq!(after["last_run"]["type"], "appstore");
    assert!(!session.transcript.contains(SECRETS[0]));
}

#[test]
fn bad_input_never_reaches_fastlane() {
    let fixture = Fixture::new();
    let appfile = fixture.text("project/fastlane/Appfile");
    let mut session = fixture.serve(
        true,
        &[
            ("ASC_FASTLANE_MATCH_ALLOWED_PLATFORMS", "ios"),
            ("ASC_FASTLANE_MATCH_APPFILE", appfile.as_str()),
        ],
    );
    for key in [
        "git_url",
        "project_dir",
        "mode",
        "nuke",
        "force",
        "readonly",
        "app_identifier",
        "extra_args",
    ] {
        let mut args = appstore();
        args[key] = json!("x");
        refused(&session.call(SYNC, args), key);
    }
    for (args, reason) in [
        (json!({"platform":"ios"}), "type"),
        (json!({"type":"appstore"}), "platform"),
        (
            json!({"type":"enterprise","platform":"ios"}),
            "type_not_allowed",
        ),
        (
            json!({"type":"appstore","platform":"macos"}),
            "platform_not_allowed",
        ),
    ] {
        refused(&session.call(SYNC, args), reason);
    }
    assert!(!fixture.ran());
    session.call(SYNC, appstore());
    assert_eq!(log(&fixture, "staged"), "Appfile\nMatchfile\n");
}

#[test]
fn output_is_classified_and_never_returned() {
    for (code, message, expected) in [
        ("0", "Security::Error", "keychain_import_failed"),
        ("0", "Unable to import", "keychain_import_failed"),
        ("1", "boom", "fastlane_failed"),
        ("0", "done", "completed"),
    ] {
        let fixture = Fixture::new();
        let output = format!("{message}\n{}\n", SECRETS.join("\n"));
        for (name, text) in [
            ("code", code),
            ("stdout", output.as_str()),
            ("stderr", output.as_str()),
        ] {
            fixture.write(&format!("log/{name}"), text, 0o600);
        }
        let mut session = fixture.serve(true, &[("MATCH_PASSWORD", SECRETS[0])]);
        let response = session.call(SYNC, appstore());
        assert!(fixture.ran());
        assert_eq!(
            response["result"]["isError"],
            expected != "completed",
            "{response}"
        );
        assert!(
            response["result"].to_string().contains(expected),
            "{response}"
        );
        let last = status(&mut session)["last_run"].clone();
        let ok = expected == "completed";
        assert_eq!(last["status"], if ok { "completed" } else { "failed" });
        assert_eq!(
            last["error_code"],
            if ok { Value::Null } else { json!(expected) }
        );
        let seen = format!("{}{}", session.transcript, log(&fixture, "server"));
        for secret in SECRETS {
            assert!(!seen.contains(secret), "{secret} leaked");
        }
    }
}

#[test]
fn changes_after_startup_are_refused() {
    for (change, reason) in [
        ("matchfile", "config_drift"),
        ("binary", "fastlane_binary_changed"),
        ("version", "fastlane_version_unsupported"),
    ] {
        let fixture = Fixture::new();
        let mut session = fixture.serve(true, &[]);
        assert_eq!(status(&mut session)["ready"], true);
        match change {
            "matchfile" => fixture.write("project/fastlane/Matchfile", "# edited\n", 0o600),
            "binary" => {
                fixture.mock("bin/next");
                fs::rename(fixture.path("bin/next"), fixture.path("bin/fastlane")).unwrap();
            }
            _ => fixture.write("log/version", "2.236.0", 0o600),
        }
        refused(&session.call(SYNC, appstore()), reason);
        assert!(!fixture.ran(), "{change}");
    }
}

#[test]
fn cancellation_stops_the_process_group_and_unlocks() {
    let fixture = Fixture::new();
    fixture.write("log/hang", "", 0o600);
    let mut session = fixture.serve(true, &[]);
    let params = json!({"name":SYNC,"arguments":appstore()});
    let id = session.send("tools/call", params);
    let pids = fixture.path("log/pids");
    wait_for(|| fs::read_to_string(&pids).is_ok_and(|p| p.ends_with('\n')));
    refused(&session.call(SYNC, appstore()), "match_busy");
    session.line(
        json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}}),
    );
    wait_for(|| {
        let now = status(&mut session);
        now["in_progress"] == false && now["last_run"]["status"] == "cancelled"
    });
    for pid in log(&fixture, "pids").split_whitespace() {
        wait_for(|| {
            let probe = Command::new("/bin/kill").args(["-0", pid]).output();
            !probe.unwrap().status.success()
        });
    }
    let staged = log(&fixture, "pwd");
    assert!(!std::path::Path::new(staged.trim()).exists());
}
