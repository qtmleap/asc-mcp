//! Credential files that must never be uploaded, notarized or stapled.
//! On Unix files are refused by `(dev, ino)` identity, which also defeats
//! hardlink aliases with an artifact extension.
use anyhow::{Result, bail};
use std::{
    fs::Metadata,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Credential files configured at runtime rather than through a fixed variable.
static REGISTERED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Refuses `path` as a local artifact for the life of the process. Relative
/// paths resolve from the current directory at the time of each check.
pub fn register_credential_path(path: PathBuf) {
    let mut registered = REGISTERED.lock().unwrap_or_else(|e| e.into_inner());
    if !registered.contains(&path) {
        registered.push(path);
    }
}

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
    let mut explicit: Vec<PathBuf> = [
        "ASC_PRIVATE_KEY_PATH",
        "ASC_REVIEW_COOKIE_PATH",
        "ASC_DEVELOPER_COOKIE_PATH",
    ]
    .iter()
    .filter_map(|key| env_path(key))
    .collect();
    explicit.extend(crate::client::profile_credential_paths());
    explicit.extend(
        REGISTERED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned(),
    );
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const ALIAS: &str = "ASC_TEST_DENYLIST_ALIAS";

    /// Runs only in the child process below, which has the environment set.
    #[test]
    #[ignore = "helper process for profile_keys_are_denied"]
    fn child_checks_alias() {
        let alias = PathBuf::from(std::env::var_os(ALIAS).unwrap());
        let meta = std::fs::metadata(&alias).unwrap();
        assert!(Denylist::from_env().check(&meta, &alias).is_err());
    }

    /// Uses a child process so the test runner's environment is not mutated.
    #[test]
    fn profile_keys_are_denied() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("AuthKey_unselected.p8");
        let profiles = dir.path().join("profiles.json");
        let entry = serde_json::json!({"profiles":{"other":{"private_key_path":&key}}});
        std::fs::write(&key, b"private").unwrap();
        std::fs::write(&profiles, entry.to_string()).unwrap();
        for (i, secret) in [&key, &profiles].into_iter().enumerate() {
            let alias = dir.path().join(format!("alias{i}.dmg"));
            std::fs::hard_link(secret, &alias).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact"])
                .arg("notary::denylist::tests::child_checks_alias")
                .env("ASC_PROFILES_PATH", &profiles)
                .env(ALIAS, &alias)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{text}");
            assert!(text.contains("1 passed"), "{text}");
        }
    }

    #[test]
    fn registered_paths_are_denied_through_hardlinks() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("server.key");
        std::fs::write(&key, b"private").unwrap();
        let alias = dir.path().join("alias.dmg");
        std::fs::hard_link(&key, &alias).unwrap();
        let meta = std::fs::metadata(&alias).unwrap();
        assert!(Denylist::from_env().check(&meta, &alias).is_ok());
        register_credential_path(key);
        assert!(Denylist::from_env().check(&meta, &alias).is_err());
    }
}
