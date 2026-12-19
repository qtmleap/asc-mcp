//! Strict argument parsing for notary tools. Unknown fields, `null` values and
//! out-of-range numbers are rejected before any filesystem or network access.
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::Value;

pub const DEFAULT_TIMEOUT_SECS: u64 = 1800;
pub const DEFAULT_POLL_SECS: u64 = 10;

fn non_null<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitArgs {
    pub file_path: String,
    #[serde(default, deserialize_with = "non_null")]
    pub submission_name: Option<String>,
    #[serde(default, deserialize_with = "non_null")]
    pub wait: Option<bool>,
    #[serde(default, deserialize_with = "non_null")]
    pub timeout_seconds: Option<u64>,
    #[serde(default, deserialize_with = "non_null")]
    pub poll_interval_seconds: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListArgs {
    #[serde(default, deserialize_with = "non_null")]
    pub status: Option<String>,
    #[serde(default, deserialize_with = "non_null")]
    pub limit: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmissionIdArgs {
    pub submission_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StapleArgs {
    pub file_path: String,
    #[serde(default, deserialize_with = "non_null")]
    pub verify_gatekeeper: Option<bool>,
}

/// Validated `submit_notarization` arguments.
#[derive(Debug)]
pub struct SubmitPlan {
    pub file_path: String,
    pub submission_name: Option<String>,
    pub wait: bool,
    pub timeout_seconds: u64,
    pub poll_interval_seconds: u64,
}

pub fn parse<T: DeserializeOwned>(args: &Value) -> Result<T> {
    if !args.is_object() {
        bail!("arguments must be an object")
    }
    serde_json::from_value(args.clone()).map_err(|e| anyhow!("invalid arguments: {e}"))
}

fn check_path(path: &str) -> Result<()> {
    if path.is_empty() || path.len() > 4096 || path.chars().any(char::is_control) {
        bail!("file_path must be 1..=4096 bytes without control characters")
    }
    Ok(())
}

pub fn submit(args: &Value) -> Result<SubmitPlan> {
    let raw: SubmitArgs = parse(args)?;
    check_path(&raw.file_path)?;
    if let Some(name) = &raw.submission_name {
        validate_submission_name(name)?;
    }
    let timeout_seconds = raw.timeout_seconds.unwrap_or(DEFAULT_TIMEOUT_SECS);
    if !(10..=3600).contains(&timeout_seconds) {
        bail!("timeout_seconds must be between 10 and 3600")
    }
    let poll_interval_seconds = raw.poll_interval_seconds.unwrap_or(DEFAULT_POLL_SECS);
    if !(2..=300).contains(&poll_interval_seconds) {
        bail!("poll_interval_seconds must be between 2 and 300")
    }
    Ok(SubmitPlan {
        file_path: raw.file_path,
        submission_name: raw.submission_name,
        wait: raw.wait.unwrap_or(false),
        timeout_seconds,
        poll_interval_seconds,
    })
}

pub fn list(args: &Value) -> Result<ListArgs> {
    let raw: ListArgs = parse(args)?;
    if let Some(status) = &raw.status
        && !matches!(
            status.as_str(),
            "Accepted" | "In Progress" | "Invalid" | "Rejected"
        )
    {
        bail!("status must be one of Accepted, In Progress, Invalid, Rejected")
    }
    if raw.limit.is_some_and(|l| !(1..=100).contains(&l)) {
        bail!("limit must be between 1 and 100")
    }
    Ok(raw)
}

pub fn submission_id(args: &Value) -> Result<String> {
    let raw: SubmissionIdArgs = parse(args)?;
    validate_submission_id(&raw.submission_id)
}

pub fn staple(args: &Value) -> Result<(String, bool)> {
    let raw: StapleArgs = parse(args)?;
    check_path(&raw.file_path)?;
    Ok((raw.file_path, raw.verify_gatekeeper.unwrap_or(true)))
}

/// Exactly 36 characters: a case-insensitive hyphenated 8-4-4-4-12 UUID
/// (matching the tool schema), normalized to lowercase.
pub fn validate_submission_id(raw: &str) -> Result<String> {
    let id = raw;
    let groups: Vec<&str> = id.split('-').collect();
    let lens = [8, 4, 4, 4, 12];
    let ok = id.len() == 36
        && groups.len() == 5
        && groups
            .iter()
            .zip(lens)
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| b.is_ascii_hexdigit()));
    if !ok {
        bail!("submission_id must be a 36-character hyphenated UUID")
    }
    Ok(id.to_ascii_lowercase())
}

pub fn validate_submission_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 255
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.chars().any(char::is_control)
    {
        bail!(
            "submission_name must be a single file name of 1..=255 bytes without separators or control characters"
        )
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitExt {
    Dmg,
    Zip,
    Pkg,
}

impl SubmitExt {
    pub fn from_name(name: &str) -> Result<Self> {
        let lower = name.to_ascii_lowercase();
        let ext = lower
            .rsplit_once('.')
            .map(|(stem, ext)| (stem.is_empty(), ext));
        match ext {
            Some((false, "dmg")) => Ok(Self::Dmg),
            Some((false, "zip")) => Ok(Self::Zip),
            Some((false, "pkg")) => Ok(Self::Pkg),
            _ => bail!("file_path must be a .dmg, .zip or .pkg file"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtifactKind {
    Dmg,
    Pkg,
    App,
}

impl ArtifactKind {
    pub fn from_name(name: &str) -> Result<Self> {
        let lower = name.to_ascii_lowercase();
        match lower.rsplit_once('.') {
            Some((stem, "dmg")) if !stem.is_empty() => Ok(Self::Dmg),
            Some((stem, "pkg")) if !stem.is_empty() => Ok(Self::Pkg),
            Some((stem, "app")) if !stem.is_empty() => Ok(Self::App),
            Some((_, "zip")) => bail!(
                "zip archives cannot be stapled; staple the .app before zipping, or distribute a .dmg/.pkg"
            ),
            _ => bail!("file_path must be a .dmg, .pkg or .app bundle"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dmg => "dmg",
            Self::Pkg => "pkg",
            Self::App => "app",
        }
    }
}

#[cfg(test)]
#[path = "args_tests.rs"]
mod tests;
