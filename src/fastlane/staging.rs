//! Private per-run directory: `work/` is the child's working directory and
//! `tmp/` its `TMPDIR`, where match decrypts certificates and keys.
use super::{config::Settings, error::ErrorCode};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

/// Removed on drop, so an aborted run leaves nothing behind either.
pub struct RunRoot {
    path: PathBuf,
}

impl RunRoot {
    /// An empty working directory, used by the version probe.
    pub fn empty(base: &Path) -> Result<Self, ErrorCode> {
        // The name is short because ssh-agent puts its socket in TMPDIR and
        // macOS limits socket paths to 104 bytes.
        let id = uuid::Uuid::new_v4().simple().to_string();
        let path = base.join(format!("asc-{}", &id[..12]));
        if !base.is_absolute() || private_dir(&path).is_err() {
            return Err(ErrorCode::FastlaneLaunchFailed);
        }
        let root = Self { path };
        for dir in [root.work(), root.tmp()] {
            private_dir(&dir).map_err(|_| ErrorCode::FastlaneLaunchFailed)?;
        }
        Ok(root)
    }

    /// Writes the pinned bytes, never a copy of the current files. Fastlane
    /// finds no Fastfile, `.env`, plugin or custom action here.
    pub fn staged(settings: &Settings) -> Result<Self, ErrorCode> {
        let root = Self::empty(&settings.temp_base)?;
        let config = root.work().join("fastlane");
        let write = || -> io::Result<()> {
            private_dir(&config)?;
            private_file(&config.join("Matchfile"), &settings.matchfile.bytes)?;
            if let Some(appfile) = &settings.appfile {
                private_file(&config.join("Appfile"), &appfile.bytes)?;
            }
            Ok(())
        };
        write().map_err(|_| ErrorCode::FastlaneLaunchFailed)?;
        Ok(root)
    }

    pub fn work(&self) -> PathBuf {
        self.path.join("work")
    }

    pub fn tmp(&self) -> PathBuf {
        self.path.join("tmp")
    }

    /// Retries briefly: a process that left the group may still be writing.
    pub async fn remove(self) {
        for _ in 0..5 {
            if gone(fs::remove_dir_all(&self.path)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if !gone(fs::remove_dir_all(&self.path)) {
            // The operator must know: decrypted signing keys may remain.
            eprintln!(
                "fastlane_match_cleanup_failed: delete {} manually",
                self.path.display()
            );
        }
    }
}

impl Drop for RunRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn gone(result: io::Result<()>) -> bool {
    result.map_or_else(|e| e.kind() == io::ErrorKind::NotFound, |()| true)
}

/// Fails if the path exists, so a planted directory or link is never used.
fn private_dir(path: &Path) -> io::Result<()> {
    #[allow(unused_mut)]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

fn private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    io::Write::write_all(&mut options.open(path)?, bytes)
}
