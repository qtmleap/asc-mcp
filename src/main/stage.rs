//! Receives one artifact in a container for `script/docker/mcp-stdio-proxy.py`.
//!
//! The runtime image has no shell or coreutils, and `docker cp` cannot write to
//! a read-only container, so the binary itself creates and removes the copy. It
//! only ever touches `asc-stage-<id>` directories that it names itself.
use anyhow::{Result, anyhow, bail, ensure};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

#[cfg(test)]
#[path = "stage_tests.rs"]
mod stage_tests;

/// The container's private tmpfs, and its default allowed directory.
pub const ROOT: &str = "/tmp";

fn stage_dir(root: &Path, id: &str) -> Result<PathBuf> {
    ensure!(
        id.len() == 32 && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')),
        "the stage ID must be 32 lowercase hexadecimal digits"
    );
    Ok(root.join(format!("asc-stage-{id}")))
}

/// Writes exactly `size` bytes of `input` to `<root>/asc-stage-<id>/<name>`. An
/// interrupted transfer ends early, so any other size removes the directory.
pub fn put(root: &Path, id: &str, size: u64, name: &str, input: impl io::Read) -> Result<()> {
    let dir = stage_dir(root, id)?;
    let mut parts = Path::new(name).components();
    if !matches!((parts.next(), parts.next()), (Some(Component::Normal(part)), None) if part == name)
        || name.chars().any(char::is_control)
    {
        bail!("the staged file name must be a plain file name")
    }
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .create(&dir)
        .map_err(|e| anyhow!("cannot create the stage directory: {e}"))?;
    let written = write(&dir.join(name), size, input);
    if written.is_err() {
        let _ = fs::remove_dir_all(&dir);
    }
    written
}

fn write(path: &Path, size: u64, input: impl io::Read) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(path)
        .map_err(|e| anyhow!("cannot create the staged file: {e}"))?;
    // One byte beyond the size detects a file that is still growing.
    let copied = io::copy(&mut input.take(size.saturating_add(1)), &mut file)
        .map_err(|e| anyhow!("cannot write the staged file: {e}"))?;
    ensure!(
        copied == size,
        "the transfer was interrupted or the file changed"
    );
    Ok(())
}

/// Removes a stage directory; one that is already gone is not an error.
pub fn remove(root: &Path, id: &str) -> Result<()> {
    match fs::remove_dir_all(stage_dir(root, id)?) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            Err(anyhow!("cannot remove the stage directory: {e}"))
        }
        _ => Ok(()),
    }
}
