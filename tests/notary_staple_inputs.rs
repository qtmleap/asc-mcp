//! Local-file and argument hardening (zero network calls) plus `staple_notarization`.
mod notary_common;
use asc_mcp::notary::{
    Denylist, LocalFilePolicy,
    staple::{CommandOutput, CommandRunner, SPCTL, WorkDir, XCRUN, staple_with_runner},
};
use httpmock::MockServer;
use notary_common::*;
use serde_json::{Value, json};
use std::{path::Path, sync::Mutex};

async fn rejected(fx: &Fixture, tool: &str, args: Value) -> String {
    let (notary, s3) = (
        MockServer::start_async().await,
        MockServer::start_async().await,
    );
    let (n, s) = (no_calls(&notary).await, no_calls(&s3).await);
    let out = dispatch_tool(&fx.server(&notary, &s3), tool, args.clone()).await;
    assert_eq!(out["isError"], true, "{args}: {out}");
    n.assert_calls_async(0).await;
    s.assert_calls_async(0).await;
    out["content"][0]["text"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn submit_rejects_bad_arguments_and_files_before_any_network_call() {
    let fx = Fixture::new();
    let good = fx.write("Good.dmg", b"payload");
    fx.write("empty.dmg", b"");
    let txt = fx.write("notes.txt", b"x");
    std::fs::create_dir_all(fx.root.join("Some.app/Contents")).unwrap();
    let app = fx.root.join("Some.app").to_str().unwrap().to_string();
    let missing = fx.root.join("missing.dmg").to_str().unwrap().to_string();
    let empty = fx.root.join("empty.dmg").to_str().unwrap().to_string();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("Out.dmg"), b"x").unwrap();
    let outside = outside.path().join("Out.dmg").to_str().unwrap().to_string();
    let cases = [
        json!({"file_path": good, "bogus": 1}),
        json!({"file_path": good, "timeout_seconds": 5}),
        json!({"file_path": good, "timeout_seconds": 3601}),
        json!({"file_path": good, "poll_interval_seconds": 1}),
        json!({"file_path": good, "poll_interval_seconds": 301}),
        json!({"file_path": good, "submission_name": "../evil.dmg"}),
        json!({"file_path": missing}),
        json!({"file_path": empty}),
        json!({"file_path": txt}),
        json!({"file_path": app}),
        json!({"file_path": format!("{}/../../Out.dmg", fx.root.display())}),
        json!({"file_path": outside}),
    ];
    for args in cases {
        rejected(&fx, "submit_notarization", args).await;
    }
}

#[tokio::test]
async fn submission_id_arguments_are_validated_before_network() {
    let fx = Fixture::new();
    for id in [
        "../../etc/passwd",
        "..%2f..",
        ID.trim_end_matches('b'),
        "not-a-uuid",
        &format!("{ID}/logs"),
    ] {
        for tool in ["get_notarization_status", "get_notarization_log"] {
            rejected(&fx, tool, json!({"submission_id": id})).await;
        }
    }
    rejected(
        &fx,
        "get_notarization_status",
        json!({"submission_id": ID, "extra": true}),
    )
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn symlinks_and_fifos_are_refused() {
    let fx = Fixture::new();
    let secret = fx.write("secret.p8", b"-----BEGIN PRIVATE KEY-----");
    let link = fx.root.join("evil.dmg");
    std::os::unix::fs::symlink(&secret, &link).unwrap();
    let msg = rejected(&fx, "submit_notarization", json!({"file_path": link})).await;
    assert!(msg.contains("symlink"), "{msg}");
    let fifo = fx.root.join("pipe.dmg");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    let msg = rejected(&fx, "submit_notarization", json!({"file_path": fifo})).await;
    assert!(msg.contains("regular file"), "{msg}");
}

#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn staple_tool_reports_macos_only_elsewhere() {
    let fx = Fixture::new();
    let path = fx.write("App.dmg", b"dmg");
    let msg = rejected(&fx, "staple_notarization", json!({"file_path": path})).await;
    assert!(msg.contains("requires macOS"), "{msg}");
}

#[cfg(unix)]
mod staple {
    use super::*;

    type Hook = Box<dyn Fn(usize) + Send + Sync>;

    struct Mock {
        calls: Mutex<Vec<(String, Vec<String>)>>,
        script: Mutex<Vec<bool>>,
        stderr: String,
        hook: Option<Hook>,
    }
    impl Mock {
        fn new(script: &[bool]) -> Self {
            Self {
                calls: Mutex::default(),
                script: Mutex::new(script.iter().rev().copied().collect()),
                stderr: "denied".into(),
                hook: None,
            }
        }
        fn calls(&self) -> Vec<(String, Vec<String>)> {
            self.calls.lock().unwrap().clone()
        }
    }
    impl CommandRunner for Mock {
        async fn run(
            &self,
            program: &'static str,
            args: Vec<String>,
            _dir: WorkDir<'_>,
        ) -> anyhow::Result<CommandOutput> {
            let index = {
                let mut calls = self.calls.lock().unwrap();
                calls.push((program.into(), args));
                calls.len() - 1
            };
            if let Some(hook) = &self.hook {
                hook(index);
            }
            let success = self.script.lock().unwrap().pop().unwrap_or(true);
            Ok(CommandOutput {
                success,
                stdout: if success { "ok".into() } else { String::new() },
                stderr: if success {
                    String::new()
                } else {
                    self.stderr.clone()
                },
            })
        }
    }

    async fn run(
        fx: &Fixture,
        mock: &Mock,
        path: &Path,
        gatekeeper: bool,
    ) -> anyhow::Result<asc_mcp::notary::staple::StapleOutcome> {
        staple_with_runner(
            mock,
            &fx.policy,
            path.to_str().unwrap(),
            gatekeeper,
            &Denylist::default(),
        )
        .await
    }

    #[tokio::test]
    async fn dmg_app_and_pkg_run_expected_commands() {
        let fx = Fixture::new();
        fx.write("My.app/Contents/Info.plist", b"<plist/>");
        fx.write("A.dmg", b"dmg");
        fx.write("B.pkg", b"xar!");
        for (name, kind, flags) in [
            ("A.dmg", "dmg", ["open", "--context"].as_slice()),
            ("My.app", "app", ["execute"].as_slice()),
            ("B.pkg", "pkg", ["install"].as_slice()),
        ] {
            let mock = Mock::new(&[]);
            let out = run(&fx, &mock, &fx.root.join(name), true).await.unwrap();
            assert_eq!(
                (out.status, out.artifact_kind, out.gatekeeper_passed),
                ("stapled_and_verified", kind, Some(true))
            );
            let calls = mock.calls();
            assert_eq!(calls.len(), 3);
            assert_eq!(
                (calls[0].0.as_str(), calls[0].1[..2].to_vec()),
                (XCRUN, vec!["stapler".to_string(), "staple".into()])
            );
            assert_eq!(calls[1].1[1], "validate");
            assert_eq!(calls[2].0, SPCTL);
            for flag in flags {
                assert!(
                    calls[2].1.iter().any(|a| a == flag),
                    "{name}: {:?}",
                    calls[2].1
                );
            }
            assert_eq!(calls[2].1.last().unwrap(), &format!("./{name}"));
        }
    }

    #[tokio::test]
    async fn verify_gatekeeper_false_skips_spctl() {
        let fx = Fixture::new();
        fx.write("A.dmg", b"dmg");
        let mock = Mock::new(&[]);
        let out = run(&fx, &mock, &fx.root.join("A.dmg"), false)
            .await
            .unwrap();
        assert_eq!(
            (out.status, out.gatekeeper_assessed, out.validated),
            ("stapled", false, true)
        );
        assert_eq!(mock.calls().len(), 2);
    }

    #[tokio::test]
    async fn spctl_failure_is_partial_success() {
        let fx = Fixture::new();
        fx.write("A.dmg", b"dmg");
        let mock = Mock::new(&[true, true, false]);
        let out = run(&fx, &mock, &fx.root.join("A.dmg"), true).await.unwrap();
        assert_eq!(out.status, "stapled_gatekeeper_failed");
        assert!(out.stapled && out.validated && out.gatekeeper_assessed);
        assert_eq!(out.gatekeeper_passed, Some(false));
        assert!(out.error.is_some());
    }

    #[tokio::test]
    async fn rejects_zip_bare_app_and_outside_paths_without_running_tools() {
        let fx = Fixture::new();
        fx.write("A.zip", b"zip");
        std::fs::create_dir(fx.root.join("Bare.app")).unwrap();
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("O.dmg"), b"x").unwrap();
        for path in [
            fx.root.join("A.zip"),
            fx.root.join("Bare.app"),
            fx.root.join("missing.dmg"),
            other.path().join("O.dmg"),
        ] {
            let mock = Mock::new(&[]);
            assert!(run(&fx, &mock, &path, true).await.is_err(), "{path:?}");
            assert!(mock.calls().is_empty());
        }
        let mock = Mock::new(&[]);
        let disabled = staple_with_runner(
            &mock,
            &LocalFilePolicy::Disabled,
            "/x/A.dmg",
            true,
            &Denylist::default(),
        )
        .await;
        assert!(disabled.is_err() && mock.calls().is_empty());
    }

    #[tokio::test]
    async fn first_invocation_dmg_replacement_is_rejected() {
        let fx = Fixture::new();
        let target = fx.write("A.dmg", b"original");
        let replacement = fx.write("Replacement.dmg", b"swapped");
        let mut mock = Mock::new(&[true, true, true]);
        let (t, r) = (target.clone(), replacement.clone());
        mock.hook = Some(Box::new(move |idx| {
            if idx == 0 {
                std::fs::rename(&r, &t).unwrap();
            }
        }));
        let out = run(&fx, &mock, Path::new(&target), true).await.unwrap();
        assert_eq!(out.status, "stapled_validation_failed");
        assert!(out.stapled && !out.validated && !out.gatekeeper_assessed);
        assert!(out.error.unwrap().contains("replaced"));
        assert_eq!(mock.calls().len(), 1);
    }

    #[tokio::test]
    async fn pkg_replacement_during_staple_is_allowed_but_later_swap_is_rejected() {
        let fx = Fixture::new();
        let target = fx.write("B.pkg", b"xar-orig");
        let rewritten = fx.write("B.pkg.tmp", b"xar-stapled");
        let mut mock = Mock::new(&[true, true, true]);
        let (t, r) = (target.clone(), rewritten.clone());
        mock.hook = Some(Box::new(move |idx| {
            if idx == 0 {
                std::fs::rename(&r, &t).unwrap();
            }
        }));
        let out = run(&fx, &mock, Path::new(&target), true).await.unwrap();
        assert_eq!(out.status, "stapled_and_verified");
        assert_eq!(mock.calls().len(), 3);

        // A swap during validate (after staple re-pinned) must still fail.
        let swap2 = fx.write("B.pkg.evil", b"xar-evil");
        let mut mock2 = Mock::new(&[true, true, true]);
        let (t2, r2) = (target.clone(), swap2.clone());
        mock2.hook = Some(Box::new(move |idx| {
            if idx == 1 {
                std::fs::rename(&r2, &t2).unwrap();
            }
        }));
        let out2 = run(&fx, &mock2, Path::new(&target), true).await.unwrap();
        assert_eq!(out2.status, "stapled_validation_failed");
        assert!(out2.error.unwrap().contains("replaced"));
        assert_eq!(mock2.calls().len(), 2);
    }

    #[tokio::test]
    async fn unsuccessful_subprocess_stderr_is_redacted() {
        let fx = Fixture::new();
        let target = fx.write("A.dmg", b"dmg");
        let secret = "https://x.test/log?X-Amz-Signature=SENTINELSIG Bearer SENTINELTOK.aaa.bbb";
        let mut v_mock = Mock::new(&[true, false]);
        v_mock.stderr = format!("validate failed: {secret}");
        let v_out = run(&fx, &v_mock, Path::new(&target), true).await.unwrap();
        assert_eq!(v_out.status, "stapled_validation_failed");
        assert!(!v_out.stapler_output.contains("SENTINELSIG"));
        assert!(!v_out.stapler_output.contains("SENTINELTOK"));

        let mut g_mock = Mock::new(&[true, true, false]);
        g_mock.stderr = format!("spctl failed: {secret}");
        let g_out = run(&fx, &g_mock, Path::new(&target), true).await.unwrap();
        assert_eq!(g_out.status, "stapled_gatekeeper_failed");
        let gk = g_out.gatekeeper_output.unwrap();
        assert!(!gk.contains("SENTINELSIG") && !gk.contains("SENTINELTOK"));
    }
}
