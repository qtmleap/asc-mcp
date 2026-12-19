//! Real macOS subprocess runner: cleared environment, fixed `PATH`, no stdin,
//! working directory set to the identity-checked pinned parent, concurrently
//! drained capped pipes, and a 60-second kill-and-reap timeout.
use super::{CommandOutput, CommandRunner, OUTPUT_CAP, WorkDir};
use anyhow::{Result, anyhow, bail};
use std::{
    os::{fd::BorrowedFd, unix::fs::MetadataExt},
    process::Stdio,
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt};

pub const STEP_TIMEOUT: Duration = Duration::from_secs(60);

pub struct SystemRunner;

/// Keeps at most `OUTPUT_CAP` bytes but drains the pipe to EOF so the child
/// never blocks on a full pipe buffer.
pub(crate) async fn read_capped<R: AsyncRead + Unpin>(mut reader: R) -> String {
    let mut kept = Vec::new();
    let mut truncated = false;
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = OUTPUT_CAP - kept.len();
                kept.extend_from_slice(&buf[..n.min(room)]);
                truncated |= n > room;
            }
        }
    }
    let mut text = String::from_utf8_lossy(&kept).into_owned();
    if truncated {
        text.push_str("\n...[truncated]");
    }
    text
}

/// `(dev, ino)` of the pinned descriptor must equal `stat(path)`.
fn same_directory(fd: BorrowedFd<'_>, path: &std::path::Path) -> bool {
    let via_fd = fd
        .try_clone_to_owned()
        .map(std::fs::File::from)
        .and_then(|f| f.metadata());
    let via_path = std::fs::symlink_metadata(path);
    match (via_fd, via_path) {
        (Ok(a), Ok(b)) => a.is_dir() && b.is_dir() && a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

impl CommandRunner for SystemRunner {
    async fn run(
        &self,
        program: &'static str,
        args: Vec<String>,
        dir: WorkDir<'_>,
    ) -> Result<CommandOutput> {
        if !same_directory(dir.fd, dir.path) {
            bail!("file_path parent directory was replaced before running {program}")
        }
        // `current_dir` (not a `pre_exec` `fchdir`) keeps std on `posix_spawn`
        // (`posix_spawn_file_actions_addchdir_np`): a forked child would
        // briefly share every parent descriptor, including held `flock`s.
        // The directory is bound by `(dev, ino)` immediately before the spawn
        // and the caller re-verifies parent and leaf after the step, so a
        // replacement inside the spawn window is detected, not prevented.
        let mut command = tokio::process::Command::new(program);
        let mut child = command
            .args(&args)
            .current_dir(dir.path)
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| anyhow!("unable to start {program}"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("missing stdout pipe"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow!("missing stderr pipe"))?;
        let result = tokio::time::timeout(STEP_TIMEOUT, async {
            tokio::join!(read_capped(stdout), read_capped(stderr), child.wait())
        })
        .await;
        match result {
            Ok((stdout, stderr, status)) => Ok(CommandOutput {
                success: status.map(|s| s.success()).unwrap_or(false),
                stdout,
                stderr,
            }),
            Err(_) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                Err(anyhow!("{program} timed out after 60 seconds"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn caps_and_drains_output() {
        let data = vec![b'x'; OUTPUT_CAP + 10_000];
        let text = read_capped(&data[..]).await;
        assert!(text.ends_with("...[truncated]"));
        assert_eq!(text.len(), OUTPUT_CAP + "\n...[truncated]".len());
        assert_eq!(read_capped(&b"ok"[..]).await, "ok");
    }

    fn work_dir(dir: &std::fs::File, path: &std::path::Path) -> WorkDir<'static> {
        let dir: &'static std::fs::File = Box::leak(Box::new(dir.try_clone().unwrap()));
        let path: &'static std::path::Path = Box::leak(path.to_path_buf().into_boxed_path());
        WorkDir::new(path, std::os::fd::AsFd::as_fd(dir))
    }

    #[tokio::test]
    async fn runs_with_cleared_environment_in_pinned_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let path = std::fs::canonicalize(tmp.path()).unwrap();
        let fd = std::fs::File::open(&path).unwrap();
        let wd = work_dir(&fd, &path);
        let out = SystemRunner.run("/usr/bin/env", vec![], wd).await.unwrap();
        assert!(out.success);
        assert_eq!(out.stdout.trim(), "PATH=/usr/bin:/bin:/usr/sbin:/sbin");
        let out = SystemRunner.run("/bin/pwd", vec![], wd).await.unwrap();
        assert_eq!(out.stdout.trim(), path.to_str().unwrap());
        // Replace the directory behind the pinned descriptor.
        std::fs::rename(&path, path.with_extension("moved")).unwrap();
        std::fs::create_dir(&path).unwrap();
        let err = SystemRunner.run("/bin/pwd", vec![], wd).await.unwrap_err();
        assert!(err.to_string().contains("replaced"), "{err}");
        std::fs::remove_dir_all(path.with_extension("moved")).unwrap();
    }
}
