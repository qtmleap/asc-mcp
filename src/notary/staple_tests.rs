use super::*;
use std::{path::Path, sync::Mutex};

#[derive(Clone, Copy)]
enum Step {
    Exit(bool),
    /// Spawn failure / timeout (`Err` from the runner).
    Fail,
}

type Hook = Box<dyn Fn(usize) + Send + Sync>;

/// Records invocations and replays scripted results in order; `hook` runs
/// after each call (index) to simulate concurrent filesystem changes.
struct MockRunner {
    calls: Mutex<Vec<(String, Vec<String>)>>,
    dirs: Mutex<Vec<std::path::PathBuf>>,
    results: Mutex<Vec<Step>>,
    hook: Option<Hook>,
}

impl MockRunner {
    fn new(results: &[bool]) -> Self {
        let steps: Vec<Step> = results.iter().map(|b| Step::Exit(*b)).collect();
        Self::steps(&steps)
    }
    fn steps(steps: &[Step]) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            dirs: Mutex::new(Vec::new()),
            results: Mutex::new(steps.iter().rev().copied().collect()),
            hook: None,
        }
    }
    fn calls(&self) -> Vec<(String, Vec<String>)> {
        self.calls.lock().unwrap().clone()
    }
}

impl CommandRunner for MockRunner {
    async fn run(
        &self,
        program: &'static str,
        args: Vec<String>,
        dir: WorkDir<'_>,
    ) -> Result<CommandOutput> {
        let index = {
            let mut calls = self.calls.lock().unwrap();
            calls.push((program.into(), args));
            calls.len() - 1
        };
        self.dirs.lock().unwrap().push(dir.path.to_path_buf());
        if let Some(hook) = &self.hook {
            hook(index);
        }
        let step = self
            .results
            .lock()
            .unwrap()
            .pop()
            .unwrap_or(Step::Exit(true));
        let Step::Exit(success) = step else {
            anyhow::bail!(
                "{program} timed out after 60 seconds (https://x.test/a?X-Amz-Signature=SENTINELSECRET)"
            );
        };
        Ok(CommandOutput {
            success,
            stdout: if success { "ok".into() } else { String::new() },
            stderr: if success {
                String::new()
            } else {
                "rejected".into()
            },
        })
    }
}

async fn run(
    runner: &MockRunner,
    policy: &LocalFilePolicy,
    path: &Path,
    deny: &Denylist,
) -> Result<StapleOutcome> {
    staple_with_runner(runner, policy, path.to_str().unwrap(), true, deny).await
}

fn canonical(p: &Path) -> String {
    std::fs::canonicalize(p)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn dmg_staple_validate_and_assess() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("App.dmg");
    std::fs::write(&path, b"dmg").unwrap();
    let runner = MockRunner::new(&[true, true, true]);
    let out = staple_with_runner(
        &runner,
        &LocalFilePolicy::Unrestricted,
        path.to_str().unwrap(),
        true,
        &Denylist::default(),
    )
    .await
    .unwrap();
    assert_eq!(out.status, "stapled_and_verified");
    assert_eq!(out.artifact_kind, "dmg");
    assert_eq!(out.gatekeeper_passed, Some(true));
    assert_eq!(out.file_path, canonical(&path));
    let p = "./App.dmg".to_string();
    let calls = runner.calls();
    assert_eq!(
        calls[0],
        (
            XCRUN.into(),
            vec!["stapler".into(), "staple".into(), p.clone()]
        )
    );
    assert_eq!(
        calls[1],
        (
            XCRUN.into(),
            vec!["stapler".into(), "validate".into(), p.clone()]
        )
    );
    let parent = std::fs::canonicalize(dir.path()).unwrap();
    assert!(runner.dirs.lock().unwrap().iter().all(|d| *d == parent));
    assert_eq!(
        calls[2],
        (
            SPCTL.into(),
            [
                "--assess",
                "--type",
                "open",
                "--context",
                "context:primary-signature",
                "-vv",
                &p
            ]
            .map(String::from)
            .to_vec()
        )
    );
}

#[tokio::test]
async fn app_bundle_and_pkg_use_kind_specific_flags() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("My.app");
    std::fs::create_dir_all(app.join("Contents")).unwrap();
    std::fs::write(app.join("Contents/Info.plist"), b"<plist/>").unwrap();
    let pkg = dir.path().join("Installer.pkg");
    std::fs::write(&pkg, b"xar!").unwrap();
    let policy = LocalFilePolicy::allowed_dirs(&[dir.path().to_path_buf()]).unwrap();
    for (path, kind_flag) in [(&app, "execute"), (&pkg, "install")] {
        let runner = MockRunner::new(&[]);
        let out = staple_with_runner(
            &runner,
            &policy,
            path.to_str().unwrap(),
            true,
            &Denylist::default(),
        )
        .await
        .unwrap();
        assert_eq!(out.status, "stapled_and_verified");
        let p = format!("./{}", path.file_name().unwrap().to_str().unwrap());
        assert_eq!(
            runner.calls()[2].1,
            ["--assess", "--type", kind_flag, "-vv", &p]
                .map(String::from)
                .to_vec()
        );
    }
    let bare = dir.path().join("Bare.app");
    std::fs::create_dir(&bare).unwrap();
    let runner = MockRunner::new(&[]);
    let err = staple_with_runner(
        &runner,
        &policy,
        bare.to_str().unwrap(),
        true,
        &Denylist::default(),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("Info.plist"));
    assert!(runner.calls().is_empty());
}

#[tokio::test]
async fn skip_gatekeeper_and_partial_failures() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("App.dmg");
    std::fs::write(&path, b"dmg").unwrap();
    let raw = path.to_str().unwrap();
    let p = LocalFilePolicy::Unrestricted;
    let d = Denylist::default();

    let runner = MockRunner::new(&[true, true]);
    let out = staple_with_runner(&runner, &p, raw, false, &d)
        .await
        .unwrap();
    assert_eq!(out.status, "stapled");
    assert!(!out.gatekeeper_assessed);
    assert_eq!(out.gatekeeper_passed, None);
    assert_eq!(runner.calls().len(), 2);

    let runner = MockRunner::new(&[false]);
    let err = staple_with_runner(&runner, &p, raw, true, &d)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("stapler staple failed"));

    let runner = MockRunner::new(&[true, false]);
    let out = staple_with_runner(&runner, &p, raw, true, &d)
        .await
        .unwrap();
    assert_eq!(out.status, "stapled_validation_failed");
    assert!(out.stapled && !out.validated && out.error.is_some());

    let runner = MockRunner::new(&[true, true, false]);
    let out = staple_with_runner(&runner, &p, raw, true, &d)
        .await
        .unwrap();
    assert_eq!(out.status, "stapled_gatekeeper_failed");
    assert_eq!(out.gatekeeper_passed, Some(false));
    assert_eq!(out.gatekeeper_output.as_deref(), Some("rejected"));
}

#[tokio::test]
async fn rejects_policy_symlinks_zip_and_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real.dmg");
    std::fs::write(&real, b"dmg").unwrap();
    let link = dir.path().join("link.dmg");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let zip = dir.path().join("App.zip");
    std::fs::write(&zip, b"zip").unwrap();
    let runner = MockRunner::new(&[]);
    let d = Denylist::default();
    let u = LocalFilePolicy::Unrestricted;
    let err = run(&runner, &LocalFilePolicy::Disabled, &real, &d)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("ASC_NOTARY_ALLOWED_DIRS"));
    assert!(
        run(&runner, &u, &link, &d)
            .await
            .unwrap_err()
            .to_string()
            .contains("symlink")
    );
    assert!(
        run(&runner, &u, &zip, &d)
            .await
            .unwrap_err()
            .to_string()
            .contains(".app")
    );
    let deny = Denylist::from_paths(std::slice::from_ref(&real));
    assert!(
        run(&runner, &u, &real, &deny)
            .await
            .unwrap_err()
            .to_string()
            .contains("credential")
    );
    assert!(runner.calls().is_empty());
}

#[tokio::test]
async fn runner_errors_after_stapling_are_partial_success() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("App.dmg");
    std::fs::write(&path, b"dmg").unwrap();
    let raw = path.to_str().unwrap();
    let (p, d) = (LocalFilePolicy::Unrestricted, Denylist::default());

    let runner = MockRunner::steps(&[Step::Exit(true), Step::Fail]);
    let out = staple_with_runner(&runner, &p, raw, true, &d)
        .await
        .unwrap();
    assert_eq!(out.status, "stapled_validation_failed");
    assert!(out.stapled && !out.validated && !out.gatekeeper_assessed);
    let err = out.error.unwrap();
    assert!(
        err.contains("validate") && err.contains("timed out"),
        "{err}"
    );
    assert!(!err.contains("SENTINELSECRET"), "{err}");
    assert_eq!(runner.calls().len(), 2);

    let runner = MockRunner::steps(&[Step::Exit(true), Step::Exit(true), Step::Fail]);
    let out = staple_with_runner(&runner, &p, raw, true, &d)
        .await
        .unwrap();
    assert_eq!(out.status, "stapled_gatekeeper_failed");
    assert!(out.stapled && out.validated && !out.gatekeeper_assessed);
    assert_eq!(out.gatekeeper_passed, None);
    assert!(out.error.unwrap().contains("spctl"));

    let runner = MockRunner::steps(&[Step::Fail]);
    assert!(
        staple_with_runner(&runner, &p, raw, true, &d)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn directory_replacement_between_steps_is_detected() {
    let dir = tempfile::tempdir().unwrap();
    let work = std::fs::canonicalize(dir.path()).unwrap().join("work");
    std::fs::create_dir(&work).unwrap();
    let path = work.join("App.dmg");
    std::fs::write(&path, b"dmg").unwrap();
    let policy = LocalFilePolicy::allowed_dirs(&[dir.path().to_path_buf()]).unwrap();
    for (replace_after, status) in [
        (0, "stapled_validation_failed"),
        (1, "stapled_validation_failed"),
        (2, "stapled_gatekeeper_failed"),
    ] {
        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(work.with_extension("old"));
        std::fs::create_dir(&work).unwrap();
        std::fs::write(&path, b"dmg").unwrap();
        let mut runner = MockRunner::new(&[]);
        let w = work.clone();
        runner.hook = Some(Box::new(move |index| {
            if index == replace_after {
                // Same leaf name, different directory object.
                std::fs::rename(&w, w.with_extension("old")).unwrap();
                std::fs::create_dir(&w).unwrap();
                std::fs::write(w.join("App.dmg"), b"swapped").unwrap();
            }
        }));
        let out = staple_with_runner(
            &runner,
            &policy,
            path.to_str().unwrap(),
            true,
            &Denylist::default(),
        )
        .await
        .unwrap();
        assert_eq!(out.status, status, "replace after call {replace_after}");
        assert!(out.stapled);
        let err = out.error.unwrap();
        assert!(err.contains("replaced"), "{err}");
        assert_eq!(runner.calls().len(), replace_after + 1);
    }
}

#[tokio::test]
async fn leaf_swap_between_steps_is_detected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("App.dmg");
    let replacement = dir.path().join("Replacement.dmg");
    std::fs::write(&path, b"dmg").unwrap();
    std::fs::write(&replacement, b"other").unwrap();
    let mut runner = MockRunner::new(&[]);
    let (p, r) = (path.clone(), replacement.clone());
    runner.hook = Some(Box::new(move |index| {
        if index == 1 {
            // Atomic rename from a pre-created file guarantees a distinct inode.
            std::fs::rename(&r, &p).unwrap();
        }
    }));
    let raw = path.to_str().unwrap();
    let out = staple_with_runner(
        &runner,
        &LocalFilePolicy::Unrestricted,
        raw,
        true,
        &Denylist::default(),
    )
    .await
    .unwrap();
    assert_eq!(out.status, "stapled_validation_failed");
    assert!(out.error.unwrap().contains("replaced"));
    assert_eq!(runner.calls().len(), 2);
}
