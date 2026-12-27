//! The status and sync operations.
use super::{
    command::{CommandOutcome, CommandRunner, CommandSpec, child_env, sync_args},
    config::{KEYCHAIN_NAME, MATCH_PASSWORD, SSH_AUTH_SOCK, Settings},
    error::ErrorCode,
    pin::{BinaryState, PinnedBinary},
    scan::Version,
    staging::RunRoot,
};
use serde_json::{Value, json};
use std::{future::Future, sync::Arc, time::Duration};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// First release whose `match` accepts `--renew_expired_certs`.
pub const MINIMUM: Version = (2, 237, 0);
/// Limit of one version probe; a cold Ruby start takes several seconds.
const PROBE: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
pub struct Request {
    pub kind: &'static str,
    pub platform: &'static str,
    pub dry_run: bool,
}

/// Runs `task` on the server, not on the request: stdio drops the request
/// future when a client cancels, and the child must still be stopped, reaped
/// and cleaned up. Dropping this future cancels the token.
async fn owned<T, F>(task: impl FnOnce(CancellationToken) -> F) -> Result<T, ErrorCode>
where
    T: Send + 'static,
    F: Future<Output = Result<T, ErrorCode>> + Send + 'static,
{
    let token = CancellationToken::new();
    let _cancel = token.clone().drop_guard();
    tokio::spawn(task(token))
        .await
        .unwrap_or(Err(ErrorCode::FastlaneFailed))
}

pub async fn sync<R: CommandRunner + 'static>(
    settings: &Arc<Settings>,
    runner: Arc<R>,
    request: Request,
) -> Result<Value, ErrorCode> {
    let Request {
        kind,
        platform,
        dry_run,
    } = request;
    if !settings.supported {
        return Err(ErrorCode::MacosOnly);
    }
    let settings = settings.clone();
    if dry_run {
        return owned(move |cancel| async move {
            let deadline = Instant::now() + settings.timeout;
            preflight(&settings, &*runner, &cancel, deadline).await?;
            Ok(json!({
                "status": "preview",
                "readonly": true,
                "local_write": true,
                "type": kind,
                "platform": platform,
                "matchfile_sha256": settings.matchfile.sha256,
                "planned_argv": sync_args(kind, platform),
            }))
        })
        .await;
    }
    let busy = settings.state.try_begin()?;
    owned(move |cancel| async move {
        let started = Instant::now();
        let result = execute(&settings, &*runner, &cancel, kind, platform).await;
        settings.state.record(kind, platform, result.err());
        drop(busy);
        result.map(|()| {
            json!({
                "status": "completed",
                "readonly": true,
                "local_write": true,
                "type": kind,
                "platform": platform,
                "duration_ms": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            })
        })
    })
    .await
}

async fn execute<R: CommandRunner>(
    settings: &Settings,
    runner: &R,
    cancel: &CancellationToken,
    kind: &str,
    platform: &str,
) -> Result<(), ErrorCode> {
    // One deadline covers the version probe too, so the whole call stays
    // inside the 180-second limit of the MCP pipeline.
    let deadline = Instant::now() + settings.timeout;
    preflight(settings, runner, cancel, deadline).await?;
    let root = RunRoot::staged(settings)?;
    let args = sync_args(kind, platform);
    let limit = deadline.saturating_duration_since(Instant::now());
    match launch(settings, runner, cancel, root, args, true, limit).await? {
        CommandOutcome::Exited { success, signals } => signals.failure(success).map_or(Ok(()), Err),
        CommandOutcome::Cancelled => Err(ErrorCode::Cancelled),
        CommandOutcome::TimedOut => Err(ErrorCode::Timeout),
    }
}

async fn launch<R: CommandRunner>(
    settings: &Settings,
    runner: &R,
    cancel: &CancellationToken,
    root: RunRoot,
    args: Vec<String>,
    secrets: bool,
    timeout: Duration,
) -> Result<CommandOutcome, ErrorCode> {
    let binary = settings
        .binary
        .as_ref()
        .ok_or(ErrorCode::FastlaneLaunchFailed)?;
    if timeout.is_zero() {
        return Ok(CommandOutcome::TimedOut);
    }
    // Checked as late as possible: the version probe takes seconds, and the
    // next command may carry the match credentials.
    if binary.state() != BinaryState::Unchanged {
        return Err(ErrorCode::FastlaneBinaryChanged);
    }
    let spec = CommandSpec {
        program: binary.canonical.clone(),
        args,
        cwd: root.work(),
        env: child_env(settings, &root.tmp(), secrets),
        timeout,
        grace: settings.grace,
    };
    let outcome = runner.run(spec, cancel.clone()).await;
    root.remove().await;
    outcome
}

fn drifted(settings: &Settings) -> bool {
    !settings.matchfile.unchanged() || settings.appfile.as_ref().is_some_and(|f| !f.unchanged())
}

async fn preflight<R: CommandRunner>(
    settings: &Settings,
    runner: &R,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<(), ErrorCode> {
    if drifted(settings) {
        return Err(ErrorCode::ConfigDrift);
    }
    // Always a fresh probe: the pinned file may be a wrapper that stays the
    // same while the gem behind it is up- or downgraded.
    if version(settings, runner, cancel, deadline, true).await? < MINIMUM {
        return Err(ErrorCode::FastlaneVersionUnsupported);
    }
    // The probe ran the executable; a dry run must not approve a replacement.
    let binary = settings.binary.as_ref().map(PinnedBinary::state);
    if binary != Some(BinaryState::Unchanged) {
        return Err(ErrorCode::FastlaneBinaryChanged);
    }
    Ok(())
}

/// Version of the pinned executable, probed in an empty directory and without
/// secrets. Only the status tool accepts the result of an earlier probe.
async fn version<R: CommandRunner>(
    settings: &Settings,
    runner: &R,
    cancel: &CancellationToken,
    deadline: Instant,
    fresh: bool,
) -> Result<Version, ErrorCode> {
    let mut known = tokio::select! {
        known = settings.state.version.lock() => known,
        () = cancel.cancelled() => return Err(ErrorCode::Cancelled),
        () = tokio::time::sleep_until(deadline) => return Err(ErrorCode::Timeout),
    };
    if !fresh && let Some(version) = *known {
        return Ok(version);
    }
    // A failed probe must not leave an outdated version behind.
    *known = None;
    let root = RunRoot::empty(&settings.temp_base)?;
    let limit = deadline
        .saturating_duration_since(Instant::now())
        .min(PROBE);
    let args = vec!["--version".to_owned()];
    match launch(settings, runner, cancel, root, args, false, limit).await? {
        CommandOutcome::Exited {
            success: true,
            signals,
        } => {
            let version = signals
                .version
                .ok_or(ErrorCode::FastlaneVersionUnsupported)?;
            *known = Some(version);
            Ok(version)
        }
        CommandOutcome::Exited { success: false, .. } => Err(ErrorCode::FastlaneLaunchFailed),
        CommandOutcome::Cancelled => Err(ErrorCode::Cancelled),
        CommandOutcome::TimedOut => Err(ErrorCode::Timeout),
    }
}

pub async fn status<R: CommandRunner + 'static>(
    settings: &Arc<Settings>,
    runner: Arc<R>,
) -> Result<Value, ErrorCode> {
    let binary = settings
        .binary
        .as_ref()
        .map_or(BinaryState::Missing, PinnedBinary::state);
    let available = binary == BinaryState::Unchanged;
    let version = if available && settings.supported {
        let settings = settings.clone();
        owned(move |cancel| async move {
            version(&settings, &*runner, &cancel, Instant::now() + PROBE, false).await
        })
        .await
        .ok()
    } else {
        None
    };
    let supported_version = version.is_some_and(|version| version >= MINIMUM);
    let drift = drifted(settings);
    let blocking: Vec<&str> = [
        (!settings.supported, "unsupported_platform"),
        (drift, "config_drift"),
        (binary == BinaryState::Missing, "fastlane_binary_missing"),
        (binary == BinaryState::Changed, "fastlane_binary_changed"),
        (
            available && settings.supported && !supported_version,
            "fastlane_version_unsupported",
        ),
    ]
    .into_iter()
    .filter_map(|(blocked, reason)| blocked.then_some(reason))
    .collect();
    Ok(json!({
        "enabled": true,
        "mode": "readonly_only",
        "platform": std::env::consts::OS,
        "supported_platform": settings.supported,
        "matchfile_sha256": settings.matchfile.sha256,
        "appfile_configured": settings.appfile.is_some(),
        "appfile_sha256": settings.appfile.as_ref().map(|file| &file.sha256),
        "config_drift_detected": drift,
        "fastlane_available": available,
        "fastlane_version": version.map(|(major, minor, patch)| format!("{major}.{minor}.{patch}")),
        "fastlane_version_supported": supported_version,
        "allowed_types": settings.types,
        "allowed_platforms": settings.platforms,
        "auth_configured": {
            "match_password": settings.forwards(MATCH_PASSWORD),
            "ssh_auth_sock": settings.forwards(SSH_AUTH_SOCK),
            "git_auth": settings.forwarded.iter().any(|(name, _)| name.starts_with("MATCH_GIT_")),
            "keychain_name": settings.forwards(KEYCHAIN_NAME),
        },
        "in_progress": settings.state.in_progress(),
        "last_run": settings.state.last_run(),
        "ready": blocking.is_empty(),
        "blocking_reasons": blocking,
    }))
}
