//! What is executed: argv, environment, and the injectable runner contract.
use super::{config::Settings, error::ErrorCode, scan::Signals};
use std::{
    ffi::OsString,
    future::Future,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

/// One subprocess. `env` holds secrets, so this type has no `Debug`.
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// The complete child environment; nothing else is inherited.
    pub env: Vec<(&'static str, OsString)>,
    pub timeout: Duration,
    /// Wait between `SIGTERM` and `SIGKILL`.
    pub grace: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandOutcome {
    Exited { success: bool, signals: Signals },
    Cancelled,
    TimedOut,
}

/// Runs one command to its end. An implementation returns only after the
/// process is gone, because the caller then deletes its working directory.
pub trait CommandRunner: Send + Sync {
    fn run(
        &self,
        spec: CommandSpec,
        cancel: CancellationToken,
    ) -> impl Future<Output = Result<CommandOutcome, ErrorCode>> + Send;
}

/// Command-line values outrank the environment and the Matchfile in Fastlane,
/// so the storage and every option that could create or renew an asset are
/// pinned here.
pub fn sync_args(kind: &str, platform: &str) -> Vec<String> {
    let mut args = vec![
        "match",
        kind,
        "--platform",
        platform,
        "--storage_mode",
        "git",
        "--readonly",
        "true",
    ];
    for option in [
        "--force",
        "--force_for_new_devices",
        "--force_for_new_certificates",
        "--renew_expired_certs",
    ] {
        args.extend([option, "false"]);
    }
    args.into_iter().map(str::to_owned).collect()
}

const STATIC_ENV: &[(&str, &str)] = &[
    (
        "PATH",
        "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
    ),
    ("LANG", "en_US.UTF-8"),
    ("LC_ALL", "en_US.UTF-8"),
    ("CI", "true"),
    ("FASTLANE_DISABLE_COLORS", "1"),
    ("FASTLANE_HIDE_CHANGELOG", "1"),
    ("FASTLANE_SKIP_UPDATE_CHECK", "1"),
    ("FASTLANE_OPT_OUT_USAGE", "1"),
    ("FASTLANE_HIDE_TIMESTAMP", "1"),
    ("SPACESHIP_SKIP_2FA_UPGRADE", "1"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_SSH_COMMAND", "/usr/bin/ssh -o BatchMode=yes"),
];

/// `secrets` is false for the version probe, which needs none.
pub fn child_env(settings: &Settings, tmp: &Path, secrets: bool) -> Vec<(&'static str, OsString)> {
    let mut env: Vec<(&'static str, OsString)> = STATIC_ENV
        .iter()
        .map(|(name, value)| (*name, OsString::from(value)))
        .collect();
    env.push(("TMPDIR", tmp.into()));
    env.extend(
        settings
            .identity
            .iter()
            .map(|(name, value)| (*name, value.into())),
    );
    if secrets {
        env.extend(
            settings
                .forwarded
                .iter()
                .map(|(name, value)| (*name, value.as_str().into())),
        );
    }
    env
}
