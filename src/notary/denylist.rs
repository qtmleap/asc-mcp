//! Credential files that must never be read (or stapled) as notary artifacts.
//! On Unix files are refused by `(dev, ino)` identity, which also defeats
//! hardlink aliases with an artifact extension.
use anyhow::{Result, bail};
use std::{
    fs::Metadata,
    path::{Path, PathBuf},
};

/// Credential-bearing files kept in the reviewer private/state/trust roots
/// (`src/reviewer.rs`, `src/reviewer/session.rs`, `src/apple_login/trust.rs`,
/// `src/apple_login/credentials.rs`).
pub(crate) const REVIEWER_FILES: &[&str] = &[
    "session.cookie",
    "session.overlay.cookie",
    "session.state.json",
    "trust.json",
    "account.json",
];

/// Credential-bearing files kept in the Developer Portal state root
/// (`src/developer.rs`, `src/developer/state.rs`, `src/developer/shared.rs`).
pub(crate) const DEVELOPER_FILES: &[&str] = &[
    "developer-session.cookie",
    "overlay.json",
    "shared-overlay.json",
];

#[derive(Default)]
pub struct Denylist {
    #[cfg(unix)]
    ids: Vec<(u64, u64)>,
    #[cfg(not(unix))]
    paths: Vec<PathBuf>,
}

impl Denylist {
    pub fn from_paths(paths: &[PathBuf]) -> Self {
        let mut list = Self::default();
        for path in paths {
            #[cfg(unix)]
            if let Ok(meta) = std::fs::metadata(path) {
                use std::os::unix::fs::MetadataExt;
                list.ids.push((meta.dev(), meta.ino()));
            }
            #[cfg(not(unix))]
            if let Ok(canonical) = std::fs::canonicalize(path) {
                list.paths.push(canonical);
            }
        }
        list
    }

    /// Configured and default `asc-mcp` credential locations.
    pub fn from_env() -> Self {
        Self::from_paths(&credential_paths())
    }

    pub(crate) fn check(&self, meta: &Metadata, path: &Path) -> Result<()> {
        #[cfg(unix)]
        let denied = {
            use std::os::unix::fs::MetadataExt;
            let _ = path;
            self.ids.contains(&(meta.dev(), meta.ino()))
        };
        #[cfg(not(unix))]
        let denied = {
            let _ = meta;
            std::fs::canonicalize(path).is_ok_and(|p| self.paths.contains(&p))
        };
        if denied {
            bail!("file_path refers to an asc-mcp credential file")
        }
        Ok(())
    }
}

fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Every credential path derived from explicit files, reviewer roots and the
/// Developer Portal state root.
pub(crate) fn credential_paths_for(
    explicit: Vec<PathBuf>,
    reviewer_roots: &[PathBuf],
    developer_root: Option<&Path>,
) -> Vec<PathBuf> {
    let mut paths = explicit;
    for root in reviewer_roots {
        paths.extend(REVIEWER_FILES.iter().map(|name| root.join(name)));
    }
    if let Some(root) = developer_root {
        paths.extend(DEVELOPER_FILES.iter().map(|name| root.join(name)));
    }
    paths
}

fn credential_paths() -> Vec<PathBuf> {
    let explicit = [
        "ASC_PRIVATE_KEY_PATH",
        "ASC_REVIEW_COOKIE_PATH",
        "ASC_DEVELOPER_COOKIE_PATH",
    ]
    .iter()
    .filter_map(|key| env_path(key))
    .collect();
    let reviewer_roots: Vec<PathBuf> = [
        crate::reviewer::private_root(),
        crate::reviewer::state_root(),
        crate::reviewer::trust_root(),
    ]
    .into_iter()
    .flatten()
    .collect();
    // Mirrors `DeveloperPortal::new_default`.
    let developer_root = env_path("ASC_DEVELOPER_STATE_ROOT").or_else(|| {
        std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(|h| PathBuf::from(h).join("Library/Application Support/ASC MCP/Developer Portal"))
    });
    credential_paths_for(explicit, &reviewer_roots, developer_root.as_deref())
}
