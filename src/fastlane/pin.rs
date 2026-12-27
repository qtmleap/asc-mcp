//! Startup pins of the operator's configuration files and Fastlane executable.
#![cfg_attr(not(unix), allow(dead_code))]
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

pub const MAX_FILE_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Identity {
    dev: u64,
    ino: u64,
}

/// Exact bytes of a trusted Ruby configuration file.
pub struct PinnedFile {
    path: PathBuf,
    canonical: PathBuf,
    identity: Identity,
    pub sha256: String,
    pub bytes: Vec<u8>,
}

impl PinnedFile {
    /// `variable` names the setting in messages; the path itself is not shown.
    pub fn open(variable: &str, value: &str) -> Result<Self> {
        let path = absolute(variable, value)?;
        read(variable, path)
    }

    /// Reads the file again and compares it with the startup pin.
    pub fn unchanged(&self) -> bool {
        read("file", self.path.clone()).is_ok_and(|now| {
            now.identity == self.identity
                && now.canonical == self.canonical
                && now.sha256 == self.sha256
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryState {
    Unchanged,
    Missing,
    Changed,
}

pub struct PinnedBinary {
    pub canonical: PathBuf,
    identity: Identity,
}

impl PinnedBinary {
    /// Symlinks are followed once: Homebrew links into its Cellar.
    pub fn open(variable: &str, value: &str) -> Result<Self> {
        let path = absolute(variable, value)?;
        let Ok(canonical) = std::fs::canonicalize(&path) else {
            bail!("{variable} does not exist")
        };
        if [&path, &canonical]
            .iter()
            .any(|p| p.file_name().is_none_or(|name| name != "fastlane"))
        {
            bail!("{variable} must be an executable named fastlane")
        }
        let identity = executable(variable, &canonical)?;
        Ok(Self {
            canonical,
            identity,
        })
    }

    pub fn state(&self) -> BinaryState {
        match std::fs::symlink_metadata(&self.canonical) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BinaryState::Missing,
            _ => match executable("fastlane", &self.canonical) {
                Ok(identity) if identity == self.identity => BinaryState::Unchanged,
                _ => BinaryState::Changed,
            },
        }
    }
}

pub fn absolute(variable: &str, value: &str) -> Result<PathBuf> {
    let path = Path::new(value);
    if !path.is_absolute() || value.chars().any(char::is_control) {
        bail!("{variable} must be an absolute path without control characters")
    }
    Ok(path.to_path_buf())
}

#[cfg(unix)]
fn read(variable: &str, path: PathBuf) -> Result<PinnedFile> {
    use sha2::{Digest, Sha256};
    use std::{
        io::Read,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    // O_NONBLOCK keeps a FIFO from blocking startup; it has no effect on files.
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(&path)
    else {
        bail!("{variable} is missing, unreadable or a symbolic link")
    };
    let Ok(metadata) = file.metadata() else {
        bail!("{variable} cannot be inspected")
    };
    if !metadata.is_file() {
        bail!("{variable} must be a regular file")
    }
    if metadata.mode() & 0o002 != 0 {
        bail!("{variable} must not be world-writable")
    }
    let mut bytes = Vec::new();
    if file
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        bail!("{variable} is unreadable")
    }
    if bytes.len() as u64 > MAX_FILE_BYTES {
        bail!("{variable} exceeds 64 KiB")
    }
    let identity = Identity {
        dev: metadata.dev(),
        ino: metadata.ino(),
    };
    let canonical = std::fs::canonicalize(&path).ok().filter(|canonical| {
        std::fs::symlink_metadata(canonical)
            .is_ok_and(|m| m.dev() == identity.dev && m.ino() == identity.ino)
    });
    let Some(canonical) = canonical else {
        bail!("{variable} was replaced while it was read")
    };
    Ok(PinnedFile {
        path,
        canonical,
        identity,
        sha256: hex::encode(Sha256::digest(&bytes)),
        bytes,
    })
}

#[cfg(unix)]
fn executable(variable: &str, canonical: &Path) -> Result<Identity> {
    use std::os::unix::fs::MetadataExt;
    let Ok(metadata) = std::fs::symlink_metadata(canonical) else {
        bail!("{variable} cannot be inspected")
    };
    if !metadata.is_file() || metadata.mode() & 0o111 == 0 {
        bail!("{variable} must be a regular executable file")
    }
    if metadata.mode() & 0o002 != 0 {
        bail!("{variable} must not be world-writable")
    }
    Ok(Identity {
        dev: metadata.dev(),
        ino: metadata.ino(),
    })
}

#[cfg(not(unix))]
fn read(variable: &str, _: PathBuf) -> Result<PinnedFile> {
    bail!("{variable} is not supported on this platform")
}

#[cfg(not(unix))]
fn executable(variable: &str, _: &Path) -> Result<Identity> {
    bail!("{variable} is not supported on this platform")
}
