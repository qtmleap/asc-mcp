//! Tools that start local programs exist only on an opted-in stdio server.
use super::*;
use std::{os::unix::fs::PermissionsExt, sync::Arc};

const STATUS: &str = "get_fastlane_match_status";
const SYNC: &str = "sync_fastlane_match";

fn server() -> Server {
    Server {
        api: None,
        reviewer: None,
        developer: None,
    }
}
fn listed(context: &Context) -> usize {
    server()
        .tools_all_in(context)
        .iter()
        .filter(|tool| tool["name"] == STATUS || tool["name"] == SYNC)
        .count()
}

#[tokio::test]
async fn disabled_by_default_on_every_transport() {
    let contexts = [
        Context::default(),
        Context::for_transport(None),
        Context::for_transport(Some(&notary::LocalFilePolicy::Unrestricted)),
        Context {
            local_exec: true,
            ..Context::default()
        },
    ];
    for context in contexts {
        assert_eq!(listed(&context), 0);
        for name in [STATUS, SYNC] {
            let error = server().call_in(name, &json!({}), &context).await;
            assert_eq!(error.unwrap_err().to_string(), "unknown tool");
        }
    }
}

/// Runs its body in a child process, because the settings come from the
/// environment and other tests share this one.
#[tokio::test]
async fn enabled_settings_reach_stdio_but_never_http() {
    const NAME: &str = "protocol::local_exec_tests::enabled_settings_reach_stdio_but_never_http";
    const ENABLED: &str = "ASC_FASTLANE_MATCH_ENABLED";
    if std::env::var_os(ENABLED).is_none() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (matchfile, bin) = (root.join("Matchfile"), root.join("fastlane"));
        std::fs::write(&matchfile, "git_url(\"https://git.invalid/certs\")\n").unwrap();
        std::fs::write(&bin, "#!/bin/sh\nexit 1\n").unwrap();
        for (path, mode) in [(&matchfile, 0o600), (&bin, 0o700)] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME])
            .env(ENABLED, "true")
            .env("ASC_FASTLANE_MATCH_MATCHFILE", &matchfile)
            .env("ASC_FASTLANE_MATCH_BIN", &bin)
            .output()
            .unwrap();
        let output = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success(), "{output}");
        assert!(output.contains("1 passed"), "{output}");
        return;
    }
    pipeline::install(
        discovery::Config::default(),
        fastlane::Config::from_env().unwrap(),
    );
    let stdio = Context::for_stdio();
    assert_eq!(listed(&stdio), 2);

    // HTTP builds its context this way, with any file policy.
    let http = Context::for_transport(Some(&notary::LocalFilePolicy::Unrestricted));
    // A context that carries the settings still needs local execution.
    let remote = Context {
        fastlane: Arc::clone(&stdio.fastlane),
        ..Context::default()
    };
    for context in [http, remote] {
        assert_eq!(listed(&context), 0);
        let error = server().call_in(STATUS, &json!({}), &context).await;
        assert_eq!(error.unwrap_err().to_string(), "unknown tool");
    }
}
