//! `xcrun stapler` / `spctl` orchestration. Once `stapler staple` succeeds the
//! artifact has been modified, so later failures (including subprocess spawn
//! errors and timeouts) are reported as structured partial success.
//!
//! Every subprocess runs with its working directory set to the pinned parent
//! (whose `(dev, ino)` must match the pinned descriptor right before spawning)
//! and receives `./<leaf>`. Parent and leaf identities are re-checked before
//! and after each step. Residual race: the kernel resolves the directory path
//! and `./<leaf>` by name during `posix_spawn`/`execve`, so a swap inside that
//! window is detected afterwards (reported as partial failure), not prevented.
use super::{
    args::ArtifactKind,
    files::{Denylist, check_raw_path, pin_parent},
    policy::LocalFilePolicy,
    staple_target::Binding,
};
use anyhow::{Result, anyhow, bail};
use serde::Serialize;
use std::{future::Future, path::Path};

pub const XCRUN: &str = "/usr/bin/xcrun";
pub const SPCTL: &str = "/usr/sbin/spctl";
pub const OUTPUT_CAP: usize = 64 * 1024;

#[derive(Debug, Default)]
pub struct CommandOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    fn combined(&self) -> String {
        let mut text = self.stdout.trim().to_string();
        let err = self.stderr.trim();
        if !err.is_empty() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(err);
        }
        text
    }
}

/// The validated parent directory a subprocess must run in.
#[derive(Clone, Copy, Debug)]
pub struct WorkDir<'a> {
    /// Canonical absolute path of the pinned directory.
    pub path: &'a Path,
    /// Descriptor of the pinned directory (identity reference for `path`).
    #[cfg(unix)]
    pub fd: std::os::fd::BorrowedFd<'a>,
}

impl<'a> WorkDir<'a> {
    pub fn new(path: &'a Path, #[cfg(unix)] fd: std::os::fd::BorrowedFd<'a>) -> Self {
        Self {
            path,
            #[cfg(unix)]
            fd,
        }
    }
}

/// Runs an absolute program path with arguments (no shell) inside `dir`.
pub trait CommandRunner: Send + Sync {
    fn run(
        &self,
        program: &'static str,
        args: Vec<String>,
        dir: WorkDir<'_>,
    ) -> impl Future<Output = Result<CommandOutput>> + Send;
}

#[derive(Debug, Serialize)]
pub struct StapleOutcome {
    pub status: &'static str,
    pub file_path: String,
    pub artifact_kind: &'static str,
    pub stapled: bool,
    pub validated: bool,
    pub gatekeeper_assessed: bool,
    pub gatekeeper_passed: Option<bool>,
    pub stapler_output: String,
    pub gatekeeper_output: Option<String>,
    pub error: Option<String>,
}

pub fn spctl_args(kind: ArtifactKind, path: &str) -> Vec<String> {
    let flags: &[&str] = match kind {
        ArtifactKind::App => &["--assess", "--type", "execute", "-vv"],
        ArtifactKind::Pkg => &["--assess", "--type", "install", "-vv"],
        ArtifactKind::Dmg => &[
            "--assess",
            "--type",
            "open",
            "--context",
            "context:primary-signature",
            "-vv",
        ],
    };
    flags
        .iter()
        .map(|s| s.to_string())
        .chain([path.to_string()])
        .collect()
}

const VALIDATION_FAILED: &str = "stapled_validation_failed";
const GATEKEEPER_FAILED: &str = "stapled_gatekeeper_failed";

/// Full staple flow with an injectable command runner.
pub async fn staple_with_runner<R: CommandRunner>(
    runner: &R,
    policy: &LocalFilePolicy,
    raw_path: &str,
    verify_gatekeeper: bool,
    denylist: &Denylist,
) -> Result<StapleOutcome> {
    policy.ensure_enabled()?;
    let (parent, leaf) = pin_parent(policy, check_raw_path(raw_path)?)?;
    let leaf_str = leaf
        .to_str()
        .ok_or_else(|| anyhow!("file_path file name must be valid UTF-8"))?;
    let kind = ArtifactKind::from_name(leaf_str)?;
    let binding = Binding::new(&parent, &leaf, kind, denylist)?;
    // Keep the initial descriptor open so unlink+recreate cannot reuse its inode.
    let original = binding.verify()?;
    let full = parent.path.join(&leaf);
    let path = full
        .to_str()
        .filter(|_| full.is_absolute())
        .ok_or_else(|| anyhow!("file_path must resolve to an absolute UTF-8 path"))?
        .to_string();
    // Relative to the pinned working directory; never parsed as an option.
    let target = format!("./{leaf_str}");
    let staple_args = vec!["stapler".into(), "staple".into(), target.clone()];
    let staple = runner.run(XCRUN, staple_args, binding.work_dir()).await?;
    if !staple.success {
        bail!(
            "xcrun stapler staple failed: {}",
            super::redact::redact(&staple.combined(), 2048)
        )
    }
    let mut outcome = StapleOutcome {
        status: "stapled",
        file_path: path,
        artifact_kind: kind.as_str(),
        stapled: true,
        validated: false,
        gatekeeper_assessed: false,
        gatekeeper_passed: None,
        stapler_output: super::redact::redact(&staple.combined(), OUTPUT_CAP),
        gatekeeper_output: None,
        error: None,
    };
    let pinned = match binding.verify_after_staple(&original) {
        Ok(identity) => identity,
        Err(e) => return Ok(fail(outcome, VALIDATION_FAILED, e.to_string())),
    };
    let validate_args = vec!["stapler".into(), "validate".into(), target.clone()];
    let validate = match runner.run(XCRUN, validate_args, binding.work_dir()).await {
        Ok(output) => output,
        Err(e) => return Ok(fail(outcome, VALIDATION_FAILED, step_error("validate", &e))),
    };
    let validate_text = super::redact::redact(&validate.combined(), OUTPUT_CAP);
    outcome.stapler_output = format!("{}\n{validate_text}", outcome.stapler_output)
        .trim()
        .to_string();
    if let Err(e) = binding.expect(&pinned) {
        return Ok(fail(outcome, VALIDATION_FAILED, e.to_string()));
    }
    if !validate.success {
        let msg = "xcrun stapler validate failed".into();
        return Ok(fail(outcome, VALIDATION_FAILED, msg));
    }
    outcome.validated = true;
    if !verify_gatekeeper {
        return Ok(outcome);
    }
    if let Err(e) = binding.expect(&pinned) {
        return Ok(fail(outcome, GATEKEEPER_FAILED, e.to_string()));
    }
    let assess = match runner
        .run(SPCTL, spctl_args(kind, &target), binding.work_dir())
        .await
    {
        Ok(output) => output,
        Err(e) => return Ok(fail(outcome, GATEKEEPER_FAILED, step_error("spctl", &e))),
    };
    outcome.gatekeeper_output = Some(super::redact::redact(&assess.combined(), OUTPUT_CAP));
    if let Err(e) = binding.expect(&pinned) {
        return Ok(fail(outcome, GATEKEEPER_FAILED, e.to_string()));
    }
    outcome.gatekeeper_assessed = true;
    outcome.gatekeeper_passed = Some(assess.success);
    if !assess.success {
        let msg = "spctl assessment rejected the artifact".into();
        return Ok(fail(outcome, GATEKEEPER_FAILED, msg));
    }
    outcome.status = "stapled_and_verified";
    Ok(outcome)
}

fn step_error(step: &str, error: &anyhow::Error) -> String {
    let detail = super::redact::redact(&error.to_string(), 512);
    format!("{step} did not complete after stapling: {detail}")
}

fn fail(mut outcome: StapleOutcome, status: &'static str, error: String) -> StapleOutcome {
    outcome.status = status;
    outcome.error = Some(error);
    outcome
}

/// Entry point used by the MCP tool.
pub async fn staple(
    policy: &LocalFilePolicy,
    raw_path: &str,
    verify_gatekeeper: bool,
) -> Result<StapleOutcome> {
    policy.ensure_enabled()?;
    #[cfg(target_os = "macos")]
    {
        let denylist = Denylist::from_env();
        staple_with_runner(
            &system::SystemRunner,
            policy,
            raw_path,
            verify_gatekeeper,
            &denylist,
        )
        .await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (raw_path, verify_gatekeeper);
        bail!("staple_notarization requires macOS (xcrun stapler and spctl)")
    }
}

#[cfg(target_os = "macos")]
#[path = "staple_system.rs"]
pub mod system;

#[cfg(all(test, unix))]
#[path = "staple_tests.rs"]
mod tests;
