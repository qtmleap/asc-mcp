//! Policy-checked local files for upload sources and saved downloads.
//!
//! Every caller-supplied path is resolved through the transport's
//! [`LocalFilePolicy`] carried by the client, opened without following
//! symlinks, and refused when it is (or is hardlinked to) a credential file.
use super::string;
use crate::{
    client::ApiClient,
    notary::{
        Denylist, LocalFilePolicy,
        files::{PinnedParent, check_raw_path, open_leaf, pin_parent},
    },
};
use anyhow::{Result, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose};
use serde_json::Value;
use std::{ffi::OsString, fs::File, io::Read, io::Write};

pub const UPLOAD_DISABLED_MESSAGE: &str = "file_path is disabled on HTTP transport unless ASC_NOTARY_ALLOWED_DIRS or --notary-allowed-dirs is configured; send file_data_base64 instead";
pub const SAVE_DISABLED_MESSAGE: &str = "saving files requires an allowed directory: configure ASC_NOTARY_ALLOWED_DIRS or --notary-allowed-dirs";

/// The transport policy carried by the client, else the stdio environment
/// default. HTTP always sets one, `Disabled` unless directories are configured.
pub fn resolve_policy(client: &ApiClient) -> Result<LocalFilePolicy> {
    match client.notary_file_policy() {
        Some(policy) => Ok(policy.clone()),
        None => LocalFilePolicy::from_env_stdio(),
    }
}

/// Bytes of exactly one of `file_path` or `file_data_base64`, at most `max`.
/// The policy is only consulted for `file_path`.
pub async fn load_source(client: &ApiClient, args: &Value, max: usize) -> Result<Vec<u8>> {
    let path = string(args, "file_path")?;
    let data = string(args, "file_data_base64")?;
    ensure!(
        path.is_empty() != data.is_empty(),
        "provide exactly one of file_path or file_data_base64"
    );
    if !data.is_empty() {
        return decode_base64(data, max);
    }
    let policy = resolve_policy(client)?;
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || read_local_file(&policy, &path, max))
        .await
        .map_err(|_| anyhow!("cannot read file_path"))?
}

fn decode_base64(data: &str, max: usize) -> Result<Vec<u8>> {
    ensure!(
        data.len() <= (max / 3 + 1).saturating_mul(4),
        "file_data exceeds maximum upload size"
    );
    let body = [
        general_purpose::STANDARD,
        general_purpose::STANDARD_NO_PAD,
        general_purpose::URL_SAFE,
        general_purpose::URL_SAFE_NO_PAD,
    ]
    .iter()
    .find_map(|engine| engine.decode(data).ok())
    .ok_or_else(|| anyhow!("file_data_base64 is not valid base64"))?;
    ensure!(!body.is_empty(), "file body is empty");
    ensure!(body.len() <= max, "file body exceeds maximum upload size");
    Ok(body)
}

/// Reads one regular file authorized by `policy` (blocking). Refuses symlinks,
/// credential files, empty files and files larger than `max` bytes.
pub fn read_local_file(policy: &LocalFilePolicy, raw: &str, max: usize) -> Result<Vec<u8>> {
    if matches!(policy, LocalFilePolicy::Disabled) {
        bail!("{UPLOAD_DISABLED_MESSAGE}")
    }
    read_checked(policy, raw, max, &Denylist::from_env())
}

pub(super) fn read_checked(
    policy: &LocalFilePolicy,
    raw: &str,
    max: usize,
    denylist: &Denylist,
) -> Result<Vec<u8>> {
    let (parent, leaf) = pin_parent(policy, check_raw_path(raw)?)?;
    let file = open_leaf(&parent, &leaf)?;
    let meta = file
        .metadata()
        .map_err(|_| anyhow!("cannot inspect file_path"))?;
    ensure!(meta.is_file(), "file_path must be a regular file");
    denylist.check(&meta, &parent.path.join(&leaf))?;
    #[cfg(unix)]
    crate::notary::files::unix::clear_nonblock(&file)?;
    let size = meta.len();
    ensure!(size > 0, "file body is empty");
    ensure!(size <= max as u64, "file exceeds maximum upload size");
    let mut body = Vec::with_capacity(usize::try_from(size)?);
    // One byte beyond the inspected size detects a file that is still growing.
    file.take(size + 1)
        .read_to_end(&mut body)
        .map_err(|_| anyhow!("cannot read file_path"))?;
    ensure!(
        body.len() as u64 == size,
        "file_path changed while it was being read"
    );
    Ok(body)
}

/// Saving needs an explicitly configured directory on every transport; the
/// stdio `Unrestricted` default is not enough. Call before contacting Apple.
pub fn ensure_save_allowed(policy: &LocalFilePolicy) -> Result<()> {
    ensure!(
        matches!(policy, LocalFilePolicy::AllowedDirs(_)),
        "{SAVE_DISABLED_MESSAGE}"
    );
    Ok(())
}

/// Creates `raw` with `bytes` inside an allowed directory (blocking). The
/// parent must exist, an existing entry of any kind is never replaced, and on
/// Unix the file is private to the owner. A failed write removes the file.
pub fn save_new_file(policy: &LocalFilePolicy, raw: &str, bytes: &[u8]) -> Result<()> {
    ensure_save_allowed(policy)?;
    let (parent, leaf) = pin_parent(policy, check_raw_path(raw)?)?;
    let mut file = create_leaf(&parent, &leaf).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => anyhow!("file_path already exists"),
        _ => anyhow!("unable to create file_path"),
    })?;
    if file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .is_err()
    {
        drop(file);
        remove_leaf(&parent, &leaf);
        bail!("unable to write file_path")
    }
    Ok(())
}

#[cfg(unix)]
fn create_leaf(parent: &PinnedParent, leaf: &OsString) -> std::io::Result<File> {
    crate::notary::files::unix::create_at(&parent.fd, leaf)
}
#[cfg(unix)]
fn remove_leaf(parent: &PinnedParent, leaf: &OsString) {
    crate::notary::files::unix::unlink_at(&parent.fd, leaf);
}
#[cfg(not(unix))]
fn create_leaf(parent: &PinnedParent, leaf: &OsString) -> std::io::Result<File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(parent.path.join(leaf))
}
#[cfg(not(unix))]
fn remove_leaf(parent: &PinnedParent, leaf: &OsString) {
    let _ = std::fs::remove_file(parent.path.join(leaf));
}

#[cfg(all(test, unix))]
#[path = "files_tests.rs"]
mod tests;
