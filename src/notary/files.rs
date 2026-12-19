//! Descriptor-safe opening of local notary artifacts. On Unix every directory
//! is walked from `/` with `O_NOFOLLOW` and the leaf is opened with
//! `O_NOFOLLOW | O_NONBLOCK`, so symlinks, FIFOs and devices are refused
//! without blocking. Credential files are refused by `(dev, ino)` identity,
//! which also defeats hardlink aliases. Reads are positional (`pread`), so
//! retries never share a file cursor.
pub use super::denylist::Denylist;
use super::policy::LocalFilePolicy;
use anyhow::{Result, anyhow, bail};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs::File,
    io,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

pub const MAX_NOTARY_FILE_SIZE: u64 = 4 * 1024 * 1024 * 1024;
pub const SYMLINK_MESSAGE: &str = "symlinks are not permitted for notary artifacts";
const OUTSIDE_MESSAGE: &str = "file_path must reside inside an ASC_NOTARY_ALLOWED_DIRS directory";
const CHUNK: usize = 64 * 1024;

/// The pinned parent directory of a validated artifact path.
pub(crate) struct PinnedParent {
    /// Canonical absolute parent path (used when external tools need a path).
    pub path: PathBuf,
    #[cfg(unix)]
    pub fd: File,
}

/// An opened, validated, hashed regular file.
#[derive(Clone, Debug)]
pub struct OpenedArtifact {
    pub file: Arc<File>,
    pub expected_size: u64,
    pub sha256_hex: String,
    pub file_name: String,
}

/// Rejects empty paths and control characters (including NUL).
pub(crate) fn check_raw_path(raw: &str) -> Result<&Path> {
    if raw.is_empty() || raw.chars().any(char::is_control) {
        bail!("file_path must be a non-empty path without control characters")
    }
    Ok(Path::new(raw))
}

/// Absolute, lexically normalized path. On macOS `/var`, `/tmp` and `/etc` are
/// mapped to their `/private` targets so they match canonical roots.
fn lexical_absolute(input: &Path) -> Result<PathBuf> {
    let absolute = if input.is_absolute() {
        input.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|_| anyhow!("unable to resolve the current directory"))?
            .join(input)
    };
    let mut base = PathBuf::new();
    let mut parts: Vec<OsString> = Vec::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => base.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(name) => parts.push(name.to_os_string()),
        }
    }
    if cfg!(target_os = "macos")
        && parts
            .first()
            .is_some_and(|n| matches!(n.to_str(), Some("var" | "tmp" | "etc")))
    {
        parts.insert(0, OsString::from("private"));
    }
    Ok(parts.iter().fold(base, |acc, p| acc.join(p)))
}

fn leaf_name(path: &Path) -> Result<OsString> {
    match path.components().next_back() {
        Some(Component::Normal(name)) => Ok(name.to_os_string()),
        _ => bail!("file_path must name a file"),
    }
}

/// Validates `input` against `policy` and pins its parent directory.
pub(crate) fn pin_parent(
    policy: &LocalFilePolicy,
    input: &Path,
) -> Result<(PinnedParent, OsString)> {
    match policy {
        LocalFilePolicy::Disabled => bail!("{}", super::policy::DISABLED_MESSAGE),
        LocalFilePolicy::Unrestricted => {
            let meta = std::fs::symlink_metadata(input)
                .map_err(|_| anyhow!("file_path does not exist"))?;
            if meta.file_type().is_symlink() {
                bail!("{SYMLINK_MESSAGE}")
            }
            let leaf = leaf_name(input)?;
            let parent = match input.parent() {
                Some(p) if !p.as_os_str().is_empty() => p,
                _ => Path::new("."),
            };
            let canonical = std::fs::canonicalize(parent)
                .map_err(|_| anyhow!("file_path parent directory does not exist"))?;
            Ok((open_dir(&canonical, &[])?, leaf))
        }
        LocalFilePolicy::AllowedDirs(_) => {
            let candidate = lexical_absolute(input)?;
            let matched = policy.match_root(&candidate).or_else(|| {
                let parent = std::fs::canonicalize(candidate.parent()?).ok()?;
                let rel = policy.match_root(&parent.join(candidate.file_name()?))?;
                Some(rel)
            });
            let Some((root, rel)) = matched else {
                bail!("{OUTSIDE_MESSAGE}")
            };
            let mut parts: Vec<OsString> = Vec::new();
            for component in rel.components() {
                match component {
                    Component::Normal(name) => parts.push(name.to_os_string()),
                    _ => bail!("{OUTSIDE_MESSAGE}"),
                }
            }
            let leaf = parts.pop().ok_or_else(|| anyhow!("{OUTSIDE_MESSAGE}"))?;
            Ok((open_dir(root, &parts)?, leaf))
        }
    }
}

#[cfg(unix)]
fn open_dir(base: &Path, rel: &[OsString]) -> Result<PinnedParent> {
    let mut parts: Vec<OsString> = Vec::new();
    for component in base.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => parts.push(name.to_os_string()),
            _ => bail!("file_path directory is not canonical"),
        }
    }
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let mut fd = unix::open_root(flags).map_err(|_| anyhow!("unable to open filesystem root"))?;
    for part in parts.iter().chain(rel) {
        fd = unix::open_at(&fd, part, flags).map_err(|e| unix::map_open_error(&e, true))?;
    }
    Ok(PinnedParent {
        path: rel.iter().fold(base.to_path_buf(), |acc, p| acc.join(p)),
        fd,
    })
}

#[cfg(not(unix))]
fn open_dir(base: &Path, rel: &[OsString]) -> Result<PinnedParent> {
    let path = rel.iter().fold(base.to_path_buf(), |acc, p| acc.join(p));
    let meta = std::fs::symlink_metadata(&path)
        .map_err(|_| anyhow!("file_path parent directory does not exist"))?;
    if meta.file_type().is_symlink() {
        bail!("{SYMLINK_MESSAGE}")
    }
    if !meta.is_dir() {
        bail!("file_path parent must be a directory")
    }
    Ok(PinnedParent { path })
}

/// Opens `leaf` relative to the pinned parent without following symlinks and
/// without blocking on FIFOs.
pub(crate) fn open_leaf(parent: &PinnedParent, leaf: &OsString) -> Result<File> {
    #[cfg(unix)]
    {
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
        unix::open_at(&parent.fd, leaf, flags).map_err(|e| unix::map_open_error(&e, false))
    }
    #[cfg(not(unix))]
    {
        let path = parent.path.join(leaf);
        let meta =
            std::fs::symlink_metadata(&path).map_err(|_| anyhow!("file_path does not exist"))?;
        if meta.file_type().is_symlink() {
            bail!("{SYMLINK_MESSAGE}")
        }
        File::open(&path).map_err(|_| anyhow!("unable to open file_path"))
    }
}

/// Opens, validates and hashes a submission artifact (blocking).
pub fn open_artifact(
    policy: &LocalFilePolicy,
    raw: &str,
    denylist: &Denylist,
) -> Result<OpenedArtifact> {
    policy.ensure_enabled()?;
    let input = check_raw_path(raw)?;
    let (parent, leaf) = pin_parent(policy, input)?;
    let file_name = leaf
        .to_str()
        .ok_or_else(|| anyhow!("file_path file name must be valid UTF-8"))?
        .to_string();
    super::args::SubmitExt::from_name(&file_name)?;
    let file = open_leaf(&parent, &leaf)?;
    let meta = file
        .metadata()
        .map_err(|_| anyhow!("unable to inspect file_path"))?;
    if !meta.is_file() {
        bail!("file_path must be a regular file")
    }
    #[cfg(unix)]
    unix::clear_nonblock(&file)?;
    let expected_size = meta.len();
    if expected_size == 0 || expected_size > MAX_NOTARY_FILE_SIZE {
        bail!("file_path size must be between 1 byte and 4 GiB")
    }
    denylist.check(&meta, &parent.path.join(&leaf))?;
    let sha256_hex = hash_exact(&file, expected_size)?;
    Ok(OpenedArtifact {
        file: Arc::new(file),
        expected_size,
        sha256_hex,
        file_name,
    })
}

/// SHA-256 of exactly `expected` bytes, reading at most `expected + 1`.
pub fn hash_exact(file: &File, expected: u64) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    let mut total: u64 = 0;
    loop {
        let want = usize::try_from((expected + 1 - total).min(CHUNK as u64))?;
        let n = read_at_chunk(file, total, &mut buf[..want])
            .map_err(|_| anyhow!("unable to read file_path"))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > expected {
            break;
        }
        hasher.update(&buf[..n]);
    }
    if total != expected {
        bail!("artifact file size changed concurrently while computing SHA-256")
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Positional read that fills `dst` unless EOF is reached first.
pub fn read_at_chunk(file: &File, offset: u64, dst: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < dst.len() {
        let at = offset + filled as u64;
        #[cfg(unix)]
        let read = std::os::unix::fs::FileExt::read_at(file, &mut dst[filled..], at);
        #[cfg(windows)]
        let read = std::os::windows::fs::FileExt::seek_read(file, &mut dst[filled..], at);
        #[cfg(not(any(unix, windows)))]
        let read: io::Result<usize> = {
            let _ = (file, at);
            Err(io::Error::from(io::ErrorKind::Unsupported))
        };
        match read {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// EOF probe plus size check after the final byte has been read.
pub fn verify_unchanged_size(artifact: &OpenedArtifact) -> io::Result<bool> {
    let mut probe = [0u8; 1];
    let extra = read_at_chunk(&artifact.file, artifact.expected_size, &mut probe)?;
    Ok(extra == 0 && artifact.file.metadata()?.len() == artifact.expected_size)
}

#[cfg(unix)]
#[path = "files_unix.rs"]
pub(crate) mod unix;

#[cfg(all(test, unix))]
#[path = "files_tests.rs"]
mod tests;
