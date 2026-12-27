//! Opt-in configuration, validated and pinned once at startup.
use super::{
    pin::{PinnedBinary, PinnedFile, absolute},
    state::RunState,
};
use anyhow::{Result, bail};
use std::{env::VarError, fmt, path::PathBuf, sync::Arc, time::Duration};
use zeroize::Zeroizing;

const ENABLED: &str = "ASC_FASTLANE_MATCH_ENABLED";
const MATCHFILE: &str = "ASC_FASTLANE_MATCH_MATCHFILE";
const APPFILE: &str = "ASC_FASTLANE_MATCH_APPFILE";
const BIN: &str = "ASC_FASTLANE_MATCH_BIN";
const ALLOWED_TYPES: &str = "ASC_FASTLANE_MATCH_ALLOWED_TYPES";
const ALLOWED_PLATFORMS: &str = "ASC_FASTLANE_MATCH_ALLOWED_PLATFORMS";
const TIMEOUT: &str = "ASC_FASTLANE_MATCH_TIMEOUT_SECS";

pub const TYPES: &[&str] = &[
    "development",
    "adhoc",
    "appstore",
    "enterprise",
    "developer_id",
];
pub const PLATFORMS: &[&str] = &["ios", "macos", "catalyst"];
const DEFAULT_TYPES: &[&str] = &["development", "adhoc", "appstore"];

pub const MATCH_PASSWORD: &str = "MATCH_PASSWORD";
pub const SSH_AUTH_SOCK: &str = "SSH_AUTH_SOCK";
pub const KEYCHAIN_NAME: &str = "MATCH_KEYCHAIN_NAME";
/// `(variable, is a secret value)`. The only variables passed on from the
/// server environment besides the user identity.
const FORWARDED: &[(&str, bool)] = &[
    (SSH_AUTH_SOCK, false),
    (MATCH_PASSWORD, true),
    (KEYCHAIN_NAME, false),
    ("MATCH_KEYCHAIN_PASSWORD", true),
    ("MATCH_GIT_BASIC_AUTHORIZATION", true),
    ("MATCH_GIT_BEARER_AUTHORIZATION", true),
    ("MATCH_GIT_PRIVATE_KEY", true),
];

/// Fastlane match settings; disabled by default. Clones share the run state.
#[derive(Clone, Default)]
pub struct Config {
    settings: Option<Arc<Settings>>,
}

/// Facts about this machine, replaced by tests.
pub struct Host {
    pub supported: bool,
    pub default_bins: Vec<String>,
    pub temp_base: PathBuf,
}

pub struct Settings {
    pub matchfile: PinnedFile,
    pub appfile: Option<PinnedFile>,
    pub binary: Option<PinnedBinary>,
    pub types: Vec<&'static str>,
    pub platforms: Vec<&'static str>,
    pub timeout: Duration,
    pub grace: Duration,
    pub identity: Vec<(&'static str, String)>,
    pub forwarded: Vec<(&'static str, Zeroizing<String>)>,
    pub temp_base: PathBuf,
    pub supported: bool,
    pub state: RunState,
}

impl Settings {
    pub fn forwards(&self, name: &str) -> bool {
        self.forwarded.iter().any(|(key, _)| *key == name)
    }
}

// Forwarded values are secrets, so only the switch is printed.
impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("enabled", &self.is_enabled())
            .finish_non_exhaustive()
    }
}

impl Config {
    /// Reads `ASC_FASTLANE_MATCH_*`. A malformed value fails startup. Secret
    /// values that Fastlane will receive are registered for output redaction.
    pub fn from_env() -> Result<Self> {
        let host = Host {
            supported: cfg!(target_os = "macos"),
            default_bins: vec![
                "/opt/homebrew/bin/fastlane".into(),
                "/usr/local/bin/fastlane".into(),
            ],
            temp_base: std::env::temp_dir(),
        };
        let config = Self::from_lookup(
            |name| match std::env::var(name) {
                Ok(value) => Ok(Some(value)),
                Err(VarError::NotPresent) => Ok(None),
                Err(VarError::NotUnicode(_)) => bail!("{name} is not valid UTF-8"),
            },
            host,
        )?;
        if let Some(settings) = config.settings() {
            for (name, value) in &settings.forwarded {
                if FORWARDED.contains(&(*name, true)) {
                    crate::output::remember(value);
                }
            }
        }
        Ok(config)
    }

    pub fn is_enabled(&self) -> bool {
        self.settings.is_some()
    }

    /// Resolves once no sync is running, including the clean-up of a
    /// cancelled one. Await it before the process exits.
    pub async fn wait_idle(&self) {
        if let Some(settings) = &self.settings {
            settings.state.wait_idle().await;
        }
    }

    pub(super) fn settings(&self) -> Option<&Arc<Settings>> {
        self.settings.as_ref()
    }

    pub(super) fn from_lookup(
        get: impl Fn(&str) -> Result<Option<String>>,
        host: Host,
    ) -> Result<Self> {
        match get(ENABLED)?.as_deref() {
            None | Some("false" | "0") => return Ok(Self::default()),
            Some("true" | "1") => {}
            Some(_) => bail!("{ENABLED} must be true, 1, false or 0"),
        }
        let Some(matchfile) = get(MATCHFILE)? else {
            bail!("{MATCHFILE} is required when {ENABLED} is true")
        };
        let matchfile = PinnedFile::open(MATCHFILE, &matchfile)?;
        let appfile = get(APPFILE)?
            .map(|path| PinnedFile::open(APPFILE, &path))
            .transpose()?;
        let binary = match get(BIN)? {
            Some(path) => Some(PinnedBinary::open(BIN, &path)?),
            // A missing default is reported by the status tool instead.
            None => host
                .default_bins
                .iter()
                .find(|path| std::path::Path::new(path).exists())
                .map(|path| PinnedBinary::open("the default fastlane executable", path))
                .transpose()?,
        };
        let timeout = match get(TIMEOUT)? {
            None => 120,
            Some(value) => match value.parse::<u64>() {
                Ok(seconds @ 15..=150) => seconds,
                _ => bail!("{TIMEOUT} must be an integer from 15 to 150"),
            },
        };
        let Some(home) = get("HOME")? else {
            bail!("HOME is required when {ENABLED} is true")
        };
        absolute("HOME", &home)?;
        let mut identity = vec![("HOME", home)];
        for name in ["USER", "LOGNAME"] {
            if let Some(value) = get(name)? {
                identity.push((name, value));
            }
        }
        let mut forwarded = Vec::new();
        for (name, _) in FORWARDED {
            // Fastlane treats an empty value as a real one.
            if let Some(value) = get(name)?.filter(|value| !value.is_empty()) {
                if value.contains('\0') {
                    bail!("{name} contains a NUL byte")
                }
                forwarded.push((*name, Zeroizing::new(value)));
            }
        }
        Ok(Self {
            settings: Some(Arc::new(Settings {
                matchfile,
                appfile,
                binary,
                types: subset(ALLOWED_TYPES, get(ALLOWED_TYPES)?, TYPES, DEFAULT_TYPES)?,
                platforms: subset(
                    ALLOWED_PLATFORMS,
                    get(ALLOWED_PLATFORMS)?,
                    PLATFORMS,
                    PLATFORMS,
                )?,
                timeout: Duration::from_secs(timeout),
                grace: Duration::from_secs(5),
                identity,
                forwarded,
                temp_base: host.temp_base,
                supported: host.supported,
                state: RunState::default(),
            })),
        })
    }

    /// Shortens the limits that production keeps fixed.
    #[cfg(test)]
    pub(super) fn with_limits(self, timeout: Duration, grace: Duration) -> Self {
        let mut settings = Arc::into_inner(self.settings.expect("enabled")).expect("not shared");
        settings.timeout = timeout;
        settings.grace = grace;
        Self {
            settings: Some(Arc::new(settings)),
        }
    }
}

fn subset(
    variable: &str,
    value: Option<String>,
    known: &[&'static str],
    default: &[&'static str],
) -> Result<Vec<&'static str>> {
    let Some(value) = value else {
        return Ok(default.to_vec());
    };
    let wanted: Vec<&str> = value.split(',').map(str::trim).collect();
    if wanted.iter().any(|entry| !known.contains(entry)) {
        bail!(
            "{variable} must be a comma-separated subset of: {}",
            known.join(", ")
        )
    }
    Ok(known
        .iter()
        .copied()
        .filter(|entry| wanted.contains(entry))
        .collect())
}
