use super::*;

const PINNED_ARGS: [&str; 16] = [
    "match",
    "appstore",
    "--platform",
    "ios",
    "--storage_mode",
    "git",
    "--readonly",
    "true",
    "--force",
    "false",
    "--force_for_new_devices",
    "false",
    "--force_for_new_certificates",
    "false",
    "--renew_expired_certs",
    "false",
];

#[tokio::test]
async fn only_an_enabled_stdio_server_lists_and_dispatches() {
    let fixture = Fixture::new();
    let cfg = fixture.config().unwrap();
    assert!(tools_for(&cfg, false).is_empty());
    let tools = tools_for(&cfg, true);
    assert_eq!(tools.len(), 2);
    for tool in &tools {
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }
    assert_eq!(tools[0]["annotations"]["readOnlyHint"], true);
    assert_eq!(tools[1]["annotations"]["readOnlyHint"], false);
    assert_eq!(tools[1]["annotations"]["destructiveHint"], true);

    let runner = Arc::new(FakeRunner::default());
    for name in [STATUS, SYNC] {
        let result = dispatch(&cfg, false, runner.clone(), name, &sync_request()).await;
        assert_eq!(code(result.map(Option::unwrap)), ErrorCode::StdioOnly);
        let off = handle_with(&Config::default(), true, name, &sync_request()).await;
        assert!(off.unwrap().is_none());
        assert!(handle(name, &sync_request()).await.unwrap().is_none());
    }
    let other = handle_with(&cfg, true, "list_apps", &json!({})).await;
    assert!(other.unwrap().is_none());
    assert_eq!(runner.count(), 0);
}

#[tokio::test]
async fn runs_the_exact_command_on_pinned_bytes_only() {
    let mut fixture = Fixture::new();
    write(&fixture.path("project/Appfile"), "team_id(\"T\")");
    for name in ["Fastfile", ".env", ".env.default", "Pluginfile"] {
        write(&fixture.path(&format!("project/{name}")), "raise 'hijack'");
    }
    fs::create_dir(fixture.path("project/actions")).unwrap();
    write(&fixture.path("project/actions/x.rb"), "raise 'hijack'");
    let appfile = fixture.text("project/Appfile");
    fixture
        .set("ASC_FASTLANE_MATCH_APPFILE", &appfile)
        .set("USER", "operator")
        .set("MATCH_PASSWORD", "sentinel-password")
        .set("MATCH_KEYCHAIN_NAME", "")
        .set("MATCH_FORCE", "true")
        .set("MATCH_READONLY", "false")
        .set("MATCH_RENEW_EXPIRED_CERTS", "true")
        .set("MATCH_SKIP_CONFIRMATION", "true")
        .set("FASTLANE_ENV", "x")
        .set("ASC_MCP_AUTH_TOKENS", "sentinel-token");
    let cfg = fixture.config().unwrap();
    let runner = FakeRunner::new("2.237.0", &[exited(true, "done")]);
    let value = call(&cfg, &runner, SYNC, sync_request()).await.unwrap();
    assert!(value["duration_ms"].is_u64());
    let expected = json!({"status":"completed","readonly":true,"local_write":true,"type":"appstore","platform":"ios","duration_ms":value["duration_ms"]});
    assert_eq!(value, expected);

    let calls = runner.calls.lock().unwrap();
    let [probe, sync] = &calls[..] else {
        panic!("{} commands", calls.len())
    };
    assert_eq!(probe.args, ["--version"]);
    assert!(probe.files.is_empty());
    assert!(!probe.env.contains_key("MATCH_PASSWORD"));
    assert_eq!(sync.args, PINNED_ARGS);
    assert_eq!(
        sync.program,
        fs::canonicalize(fixture.path("bin/fastlane")).unwrap()
    );
    let files: Vec<_> = sync.files.keys().map(String::as_str).collect();
    assert_eq!(files, ["work/fastlane/Appfile", "work/fastlane/Matchfile"]);
    assert_eq!(sync.files["work/fastlane/Matchfile"], MATCHFILE.as_bytes());
    for (name, mode) in &sync.modes {
        let private = if sync.files.contains_key(name) {
            0o600
        } else {
            0o700
        };
        assert_eq!(*mode, private, "{name}");
    }
    let names: Vec<_> = sync.env.keys().copied().collect();
    assert_eq!(
        names,
        [
            "CI",
            "FASTLANE_DISABLE_COLORS",
            "FASTLANE_HIDE_CHANGELOG",
            "FASTLANE_HIDE_TIMESTAMP",
            "FASTLANE_OPT_OUT_USAGE",
            "FASTLANE_SKIP_UPDATE_CHECK",
            "GIT_SSH_COMMAND",
            "GIT_TERMINAL_PROMPT",
            "HOME",
            "LANG",
            "LC_ALL",
            "MATCH_PASSWORD",
            "PATH",
            "SPACESHIP_SKIP_2FA_UPGRADE",
            "TMPDIR",
            "USER",
        ]
    );
    let root = sync.cwd.parent().unwrap();
    assert_eq!(sync.env["TMPDIR"], root.join("tmp"));
    assert_eq!(fixture.leftovers(), 0);
}

#[tokio::test]
async fn refuses_unknown_missing_and_disallowed_arguments() {
    let fixture = Fixture::new();
    let cfg = fixture.config().unwrap();
    let runner = Arc::new(FakeRunner::default());
    for name in [
        "git_url",
        "project_dir",
        "mode",
        "nuke",
        "force",
        "readonly",
        "app_identifier",
        "extra_args",
    ] {
        let mut args = sync_request();
        args[name] = json!(true);
        let error = call(&cfg, &runner, SYNC, args).await.unwrap_err();
        assert!(error.to_string().contains("unknown argument"), "{error}");
        let error = call(&cfg, &runner, STATUS, json!({name: 1})).await;
        assert!(error.is_err());
    }
    for args in [
        json!({"type":"appstore"}),
        json!({"platform":"ios"}),
        json!({"type":1,"platform":"ios"}),
        json!({"type":"appstore","platform":"ios","dry_run":"true"}),
        json!([]),
    ] {
        assert!(call(&cfg, &runner, SYNC, args).await.is_err());
    }
    for kind in ["enterprise", "nuke", "--force"] {
        let args = json!({"type":kind,"platform":"ios"});
        let refused = code(call(&cfg, &runner, SYNC, args).await);
        assert_eq!(refused, ErrorCode::TypeNotAllowed);
    }
    let args = json!({"type":"appstore","platform":"tvos"});
    let refused = code(call(&cfg, &runner, SYNC, args).await);
    assert_eq!(refused, ErrorCode::PlatformNotAllowed);
    assert_eq!(runner.count(), 0);
}

#[tokio::test]
async fn dry_run_checks_everything_but_does_not_run_match() {
    let fixture = Fixture::new();
    let cfg = fixture.config().unwrap();
    let runner = FakeRunner::new("2.243.0", &[]);
    let args = json!({"type":"appstore","platform":"ios","dry_run":true});
    let value = call(&cfg, &runner, SYNC, args).await.unwrap();
    assert_eq!(value["status"], "preview");
    assert_eq!(value["planned_argv"], json!(PINNED_ARGS));
    assert_eq!(runner.count(), 1);
    let status = call(&cfg, &runner, STATUS, json!({})).await.unwrap();
    assert_eq!(status["last_run"], Value::Null);
    // Status reuses the version that the dry run has just read.
    assert_eq!(runner.count(), 1);
}

#[tokio::test]
async fn drift_after_startup_stops_before_any_command() {
    for (file, expected) in [
        ("project/Matchfile", ErrorCode::ConfigDrift),
        ("project/Appfile", ErrorCode::ConfigDrift),
        ("bin/fastlane", ErrorCode::FastlaneBinaryChanged),
    ] {
        let mut fixture = Fixture::new();
        write(&fixture.path("project/Appfile"), "team_id(\"T\")");
        let appfile = fixture.text("project/Appfile");
        fixture.set("ASC_FASTLANE_MATCH_APPFILE", &appfile);
        let cfg = fixture.config().unwrap();
        // Same bytes under a new inode count as a replacement too.
        let path = fixture.path(file);
        fs::copy(&path, path.with_extension("new")).unwrap();
        fs::rename(path.with_extension("new"), &path).unwrap();
        let runner = Arc::new(FakeRunner::default());
        let refused = code(call(&cfg, &runner, SYNC, sync_request()).await);
        assert_eq!(refused, expected, "{file}");
        assert_eq!(runner.count(), 0);
    }
    let fixture = Fixture::new();
    let cfg = fixture.config().unwrap();
    write(&fixture.path("project/Matchfile"), "system('id')");
    let runner = FakeRunner::new("2.243.0", &[]);
    let refused = code(call(&cfg, &runner, SYNC, sync_request()).await);
    assert_eq!(refused, ErrorCode::ConfigDrift);
    let status = call(&cfg, &runner, STATUS, json!({})).await.unwrap();
    assert_eq!(status["config_drift_detected"], true);
    assert_eq!(status["blocking_reasons"], json!(["config_drift"]));
    assert_eq!(status["ready"], false);
}

#[tokio::test]
async fn unsupported_versions_and_platforms_are_refused() {
    for version in ["2.236.9", "1.300.0", "unknown"] {
        let fixture = Fixture::new();
        let cfg = fixture.config().unwrap();
        let runner = FakeRunner::new(version, &[]);
        let refused = code(call(&cfg, &runner, SYNC, sync_request()).await);
        assert_eq!(refused, ErrorCode::FastlaneVersionUnsupported);
        assert_eq!(runner.count(), 1);
    }
    let mut fixture = Fixture::new();
    fixture.supported = false;
    let cfg = fixture.config().unwrap();
    let runner = Arc::new(FakeRunner::default());
    let refused = code(call(&cfg, &runner, SYNC, sync_request()).await);
    assert_eq!(refused, ErrorCode::MacosOnly);
    let status = call(&cfg, &runner, STATUS, json!({})).await.unwrap();
    assert_eq!(status["blocking_reasons"], json!(["unsupported_platform"]));
    assert_eq!(runner.count(), 0);
}

#[tokio::test]
async fn status_reports_booleans_and_a_missing_executable() {
    let mut fixture = Fixture::new();
    fixture
        .set("MATCH_PASSWORD", "sentinel-password")
        .set("MATCH_GIT_BASIC_AUTHORIZATION", "sentinel-basic");
    let cfg = fixture.config().unwrap();
    let runner = FakeRunner::new("2.243.0", &[]);
    let status = call(&cfg, &runner, STATUS, json!({})).await.unwrap();
    assert_eq!(status["ready"], true, "{status}");
    assert_eq!(status["fastlane_version"], "2.243.0");
    assert_eq!(
        status["auth_configured"],
        json!({"match_password":true,"ssh_auth_sock":false,"git_auth":true,"keychain_name":false})
    );
    assert!(!status.to_string().contains("sentinel"));

    fixture.env.remove("ASC_FASTLANE_MATCH_BIN");
    let cfg = fixture.config().unwrap();
    let runner = Arc::new(FakeRunner::default());
    let status = call(&cfg, &runner, STATUS, json!({})).await.unwrap();
    assert_eq!(status["fastlane_available"], false);
    assert_eq!(
        status["blocking_reasons"],
        json!(["fastlane_binary_missing"])
    );
    let refused = code(call(&cfg, &runner, SYNC, sync_request()).await);
    assert_eq!(refused, ErrorCode::FastlaneLaunchFailed);
}

#[tokio::test]
async fn records_every_outcome_and_releases_the_lock() {
    for (outcome, expected, status) in [
        (
            exited(true, "Unable to import"),
            ErrorCode::KeychainImportFailed,
            "failed",
        ),
        (exited(false, ""), ErrorCode::FastlaneFailed, "failed"),
        (CommandOutcome::Cancelled, ErrorCode::Cancelled, "cancelled"),
        (CommandOutcome::TimedOut, ErrorCode::Timeout, "timed_out"),
    ] {
        let fixture = Fixture::new();
        let cfg = fixture.config().unwrap();
        let runner = FakeRunner::new("2.243.0", &[outcome, exited(true, "")]);
        let failed = code(call(&cfg, &runner, SYNC, sync_request()).await);
        assert_eq!(failed, expected);
        let last = call(&cfg, &runner, STATUS, json!({})).await.unwrap()["last_run"].clone();
        assert_eq!(last["status"], status);
        assert_eq!(last["error_code"], expected.as_str());
        assert_eq!(last["type"], "appstore");
        assert!(last["finished_at"].as_u64().unwrap() > 1_700_000_000);
        // The next run is accepted, and its success replaces the record.
        call(&cfg, &runner, SYNC, sync_request()).await.unwrap();
        let last = call(&cfg, &runner, STATUS, json!({})).await.unwrap()["last_run"].clone();
        assert_eq!(last["status"], "completed");
        assert_eq!(last["error_code"], Value::Null);
        assert_eq!(fixture.leftovers(), 0);
    }
}

#[tokio::test]
async fn a_downgrade_behind_an_unchanged_wrapper_is_refused() {
    let fixture = Fixture::new();
    let cfg = fixture.config().unwrap();
    let runner = FakeRunner::new("2.243.0", &[]);
    let status = call(&cfg, &runner, STATUS, json!({})).await.unwrap();
    assert_eq!(status["ready"], true);
    runner.set_version("2.236.0");
    let refused = code(call(&cfg, &runner, SYNC, sync_request()).await);
    assert_eq!(refused, ErrorCode::FastlaneVersionUnsupported);
    // The status tool now reports what the refused run found.
    let status = call(&cfg, &runner, STATUS, json!({})).await.unwrap();
    assert_eq!(status["fastlane_version"], "2.236.0");
    assert_eq!(
        status["blocking_reasons"],
        json!(["fastlane_version_unsupported"])
    );
    assert_eq!(runner.count(), 2);
}

#[tokio::test]
async fn an_executable_replaced_during_the_probe_never_gets_the_credentials() {
    for dry_run in [false, true] {
        let mut fixture = Fixture::new();
        fixture.set("MATCH_PASSWORD", "sentinel-password");
        let cfg = fixture.config().unwrap();
        let runner = FakeRunner::new("2.243.0", &[]);
        let binary = fixture.path("bin/fastlane");
        *runner.on_probe.lock().unwrap() = Some(Box::new(move || {
            let next = binary.with_extension("next");
            fs::copy(&binary, &next).unwrap();
            fs::rename(&next, &binary).unwrap();
        }));
        let mut args = sync_request();
        args["dry_run"] = json!(dry_run);
        let refused = code(call(&cfg, &runner, SYNC, args).await);
        assert_eq!(refused, ErrorCode::FastlaneBinaryChanged);
        assert_eq!(runner.count(), 1);
        assert_eq!(fixture.leftovers(), 0);
    }
}
