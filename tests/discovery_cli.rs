//! Offline checks of the discovery settings through the real binary: the CLI
//! and the server must agree, and a bad setting must stop startup.
use p256::pkcs8::{EncodePrivateKey, LineEnding};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io::Write,
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;

/// Public API and reviewer surfaces with a throwaway key. The proxy address
/// accepts no connections, so nothing can reach Apple.
fn command(home: &TempDir, arg: &str, settings: &[(&str, &str)]) -> Command {
    let path = home.path().join("key.p8");
    let key = p256::SecretKey::random(&mut rand_core::OsRng);
    std::fs::write(&path, key.to_pkcs8_pem(LineEnding::LF).unwrap()).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_asc-mcp"));
    command
        .arg(arg)
        .env_clear()
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("HTTPS_PROXY", "http://127.0.0.1:9")
        .env("ASC_ISSUER_ID", "00000000-0000-0000-0000-000000000000")
        .env("ASC_KEY_ID", "TESTKEY000")
        .env("ASC_PRIVATE_KEY_PATH", path)
        .env("ASC_REVIEWER_ONLY", "1")
        .envs(settings.iter().copied())
        .stdin(Stdio::null());
    command
}
fn run(arg: &str, settings: &[(&str, &str)]) -> Output {
    let home = tempfile::tempdir().unwrap();
    command(&home, arg, settings).output().unwrap()
}
/// Runs one stdio session and returns the responses after `initialize`.
fn session(settings: &[(&str, &str)], requests: &[(&str, Value)]) -> Vec<Value> {
    let home = tempfile::tempdir().unwrap();
    let mut child = command(&home, "serve", settings)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let first = json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"1"}});
    let all = std::iter::once(("initialize", first)).chain(requests.iter().cloned());
    for (id, (method, params)) in all.enumerate() {
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
    }
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut responses: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    responses.sort_by_key(|response| response["id"].as_u64());
    responses
}
fn names(tools: &Value) -> BTreeSet<String> {
    tools
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn cli_and_server_list_the_same_tools_for_the_same_settings() {
    for settings in [
        &[][..],
        &[("ASC_READ_ONLY", "true")],
        &[("ASC_TOOLSETS", "default")],
        &[
            ("ASC_TOOLSETS", "core,signing"),
            ("ASC_TOOLS_DENY", "delete_profile"),
        ],
    ] {
        let output = run("tools", settings);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let printed = names(&serde_json::from_slice(&output.stdout).unwrap());
        let served = session(settings, &[("tools/list", json!({}))]);
        assert!(served[1]["result"]["nextCursor"].is_null());
        assert_eq!(
            printed,
            names(&served[1]["result"]["tools"]),
            "{settings:?}"
        );
        assert_eq!(printed.contains("search_tools"), !settings.is_empty());
    }
}

#[test]
fn cli_lists_the_tools_that_used_to_be_missing() {
    let output = run("tools", &[]);
    let printed = names(&serde_json::from_slice(&output.stdout).unwrap());
    let mut expected = vec![
        "create_bundle_id",
        "create_profile",
        "get_profile",
        "delete_profile",
        "upload_build",
        "submit_notarization",
    ];
    if cfg!(unix) {
        expected.push("release_app_store_version");
        expected.push("cancel_app_store_version_release");
    }
    for name in expected {
        assert!(printed.contains(name), "{name}");
    }
}

#[test]
fn a_malformed_setting_stops_every_command_that_uses_it() {
    for (key, value) in [
        ("ASC_READ_ONLY", "yes"),
        ("ASC_READ_ONLY", ""),
        ("ASC_TOOLSETS", "relese"),
        ("ASC_TOOLS_ALLOW", "no_such_tool"),
        ("ASC_TOOLS_DENY", "no_such_tool"),
        ("ASC_APP_ALLOWLIST", "com.example.app"),
    ] {
        for arg in ["serve", "tools", "validate", "serve-http"] {
            let output = run(arg, &[(key, value)]);
            assert!(!output.status.success(), "{arg} accepted {key}={value}");
            assert!(output.stdout.is_empty(), "{arg}");
            assert!(
                String::from_utf8_lossy(&output.stderr).contains(key),
                "{arg}"
            );
        }
    }
}

#[test]
fn disabled_tools_explain_themselves_and_search_finds_them() {
    let responses = session(
        &[("ASC_TOOLSETS", "core")],
        &[
            (
                "tools/call",
                json!({"name":"list_beta_groups","arguments":{}}),
            ),
            (
                "tools/call",
                json!({"name":"search_tools","arguments":{"query":"list beta groups"}}),
            ),
        ],
    );
    let instructions = responses[0]["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("search_tools"));
    let refused = &responses[1]["result"];
    assert_eq!(refused["isError"], true);
    let text = refused["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("testflight"), "{text}");
    let found = &responses[2]["result"]["structuredContent"]["tools"][0];
    assert_eq!(found["name"], "list_beta_groups");
    assert_eq!(found["enabled"], false);
}

#[test]
fn incomplete_api_settings_still_list_but_other_errors_do_not() {
    let home = tempfile::tempdir().unwrap();
    let tools = |settings: &[(&str, &str)]| {
        command(&home, "tools", settings)
            .env_remove("ASC_ISSUER_ID")
            .output()
            .unwrap()
    };
    let output = tools(&[("ASC_READ_ONLY", "true")]);
    assert!(output.status.success());
    let printed = names(&serde_json::from_slice(&output.stdout).unwrap());
    assert!(printed.contains("list_review_apps"));
    assert!(!printed.contains("reply_app_review_message"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("does not start"));
    assert!(!tools(&[("ASC_READ_ONLY", "maybe")]).status.success());
}

#[test]
fn version_is_the_version_the_server_reports() {
    let output = run("version", &[]);
    let printed = String::from_utf8(output.stdout).unwrap();
    let served = session(&[], &[]);
    let version = served[0]["result"]["serverInfo"]["version"]
        .as_str()
        .unwrap();
    assert_eq!(printed.trim(), format!("asc-mcp {version} (Rust)"));
}
