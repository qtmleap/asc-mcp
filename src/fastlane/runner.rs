//! Real subprocess runner: own process group, cleared environment, no stdin,
//! streamed classification, and `SIGTERM`, grace, `SIGKILL`, reap on every end.
use super::{
    command::{CommandOutcome, CommandRunner, CommandSpec},
    error::ErrorCode,
    scan::{Scanner, Signals},
};
use std::{
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

/// A process outside the group may keep a pipe open after the group is gone.
const DRAIN: Duration = Duration::from_secs(2);

pub struct SystemRunner;

/// Signals the child's whole group. Kills it on drop, so a runtime shutdown
/// during a run does not leave Fastlane working on a deleted directory.
struct Group {
    pgid: i32,
    armed: bool,
}

impl Group {
    fn terminate(&self) {
        signal(self.pgid, Signal::Terminate);
    }

    fn kill(&self) {
        signal(self.pgid, Signal::Kill);
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if self.armed {
            self.kill();
        }
    }
}

enum Signal {
    Terminate,
    Kill,
}

#[cfg(unix)]
fn signal(pgid: i32, signal: Signal) {
    let signal = match signal {
        Signal::Terminate => libc::SIGTERM,
        Signal::Kill => libc::SIGKILL,
    };
    // `kill(0)` and `kill(-1)` would reach far beyond this child.
    if pgid > 1 {
        // SAFETY: `kill` takes no pointers.
        unsafe { libc::kill(-pgid, signal) };
    }
}

#[cfg(not(unix))]
fn signal(_: i32, _: Signal) {}

/// Drains to EOF, so the child never blocks on a full pipe.
async fn drain(mut reader: impl AsyncRead + Unpin, scanner: Arc<Mutex<Scanner>>) {
    let mut chunk = Zeroizing::new(vec![0u8; 8192]);
    while let Ok(count @ 1..) = reader.read(&mut chunk).await {
        scanner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(&chunk[..count]);
    }
}

enum End {
    Exited(bool),
    Cancelled,
    TimedOut,
}

impl CommandRunner for SystemRunner {
    async fn run(
        &self,
        spec: CommandSpec,
        cancel: CancellationToken,
    ) -> Result<CommandOutcome, ErrorCode> {
        if cancel.is_cancelled() {
            return Ok(CommandOutcome::Cancelled);
        }
        let mut command = tokio::process::Command::new(&spec.program);
        command
            .args(&spec.args)
            .current_dir(&spec.cwd)
            .env_clear()
            .envs(spec.env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let launch = |_| ErrorCode::FastlaneLaunchFailed;
        let mut child = command.spawn().map_err(launch)?;
        let mut group = Group {
            pgid: child
                .id()
                .and_then(|id| i32::try_from(id).ok())
                .unwrap_or(0),
            armed: true,
        };

        let scanners = [(); 2].map(|()| Arc::new(Mutex::new(Scanner::default())));
        let mut readers = JoinSet::new();
        if let Some(stdout) = child.stdout.take() {
            readers.spawn(drain(stdout, scanners[0].clone()));
        }
        if let Some(stderr) = child.stderr.take() {
            readers.spawn(drain(stderr, scanners[1].clone()));
        }

        let end = tokio::select! {
            // A finished run is reported as such even if a cancel raced it.
            biased;
            status = child.wait() => End::Exited(status.is_ok_and(|s| s.success())),
            () = cancel.cancelled() => End::Cancelled,
            () = tokio::time::sleep(spec.timeout) => End::TimedOut,
        };
        if !matches!(end, End::Exited(_)) {
            // Ruby turns SIGTERM into an exception, so match can delete its
            // decrypted clone before the group is killed.
            group.terminate();
            let _ = tokio::time::timeout(spec.grace, child.wait()).await;
        }
        // Also after a normal exit: helpers such as ssh-agent may linger.
        group.kill();
        let _ = child.wait().await;
        group.armed = false;

        let _ = tokio::time::timeout(DRAIN, async {
            while readers.join_next().await.is_some() {}
        })
        .await;
        let signals = scanners
            .iter()
            .map(|s| s.lock().unwrap_or_else(|e| e.into_inner()).finish())
            .fold(Signals::default(), Signals::merge);
        Ok(match end {
            End::Exited(success) => CommandOutcome::Exited { success, signals },
            End::Cancelled => CommandOutcome::Cancelled,
            End::TimedOut => CommandOutcome::TimedOut,
        })
    }
}
