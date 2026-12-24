//! Transport-level authorization for every tool that touches a caller-supplied
//! local path: notary submission and stapling, and the uploads in
//! `crate::uploads::files`.
use anyhow::{Result, bail};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

pub const ALLOWED_DIRS_ENV: &str = "ASC_NOTARY_ALLOWED_DIRS";
pub const DISABLED_MESSAGE: &str = "local file notary tools (submit_notarization, staple_notarization) are disabled on HTTP transport unless ASC_NOTARY_ALLOWED_DIRS or --notary-allowed-dirs is configured";

/// Canonical, existing, non-root directories. The field is private so a root
/// can only enter the policy through [`LocalFilePolicy::allowed_dirs`] or
/// [`LocalFilePolicy::parse_allowed_dirs`], which canonicalize every entry
/// (e.g. macOS `/var/folders/...` becomes `/private/var/folders/...`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanonicalDirs(Vec<PathBuf>);

impl CanonicalDirs {
    pub fn roots(&self) -> &[PathBuf] {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalFilePolicy {
    /// Local-file tools fail before any filesystem or network access. Default
    /// for HTTP transport without `ASC_NOTARY_ALLOWED_DIRS`.
    Disabled,
    /// Any regular artifact path (symlink leaves and credential files are still
    /// refused). Default for stdio without `ASC_NOTARY_ALLOWED_DIRS`.
    Unrestricted,
    /// Artifacts must live strictly inside one of these canonical roots.
    AllowedDirs(CanonicalDirs),
}

impl LocalFilePolicy {
    /// Parses a platform path list (`:` on Unix, `;` on Windows).
    pub fn parse_allowed_dirs(raw: &OsStr) -> Result<Self> {
        let paths: Vec<PathBuf> = std::env::split_paths(raw)
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
        if paths.is_empty() {
            bail!("{ALLOWED_DIRS_ENV} is set but contains no directory paths")
        }
        Self::allowed_dirs(&paths)
    }

    /// Validates and canonicalizes explicit directory roots.
    pub fn allowed_dirs(paths: &[PathBuf]) -> Result<Self> {
        if paths.is_empty() {
            bail!("{ALLOWED_DIRS_ENV} is set but contains no directory paths")
        }
        let mut roots = Vec::with_capacity(paths.len());
        for path in paths {
            roots.push(canonical_root(path)?);
        }
        roots.dedup();
        Ok(Self::AllowedDirs(CanonicalDirs(roots)))
    }

    /// stdio default: `Unrestricted` unless `ASC_NOTARY_ALLOWED_DIRS` is set.
    pub fn from_env_stdio() -> Result<Self> {
        match std::env::var_os(ALLOWED_DIRS_ENV) {
            None => Ok(Self::Unrestricted),
            Some(raw) => Self::parse_allowed_dirs(&raw),
        }
    }

    /// HTTP default: `Disabled` unless directories are configured.
    pub fn from_http_config(raw: Option<&OsStr>) -> Result<Self> {
        match raw {
            None => Ok(Self::Disabled),
            Some(raw) => Self::parse_allowed_dirs(raw),
        }
    }

    pub fn ensure_enabled(&self) -> Result<()> {
        if matches!(self, Self::Disabled) {
            bail!("{DISABLED_MESSAGE}")
        }
        Ok(())
    }

    /// Returns `(root, relative components)` when `candidate` (already
    /// absolute and lexically normalized) lies strictly inside a root.
    pub(crate) fn match_root<'a>(&'a self, candidate: &Path) -> Option<(&'a Path, PathBuf)> {
        let Self::AllowedDirs(dirs) = self else {
            return None;
        };
        dirs.roots().iter().find_map(|root| {
            let rel = candidate.strip_prefix(root).ok()?;
            (rel.components().count() >= 1).then(|| (root.as_path(), rel.to_path_buf()))
        })
    }
}

fn canonical_root(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        bail!("{ALLOWED_DIRS_ENV} entries must be absolute paths")
    }
    let meta = std::fs::symlink_metadata(path)
        .map_err(|_| anyhow::anyhow!("{ALLOWED_DIRS_ENV} entry does not exist"))?;
    if meta.file_type().is_symlink() {
        bail!("{ALLOWED_DIRS_ENV} entry must not be a symlink")
    }
    let canonical = std::fs::canonicalize(path)
        .map_err(|_| anyhow::anyhow!("{ALLOWED_DIRS_ENV} entry cannot be resolved"))?;
    if !std::fs::metadata(&canonical).is_ok_and(|m| m.is_dir()) {
        bail!("{ALLOWED_DIRS_ENV} entry must be a directory")
    }
    if canonical.parent().is_none() {
        bail!("{ALLOWED_DIRS_ENV} cannot contain filesystem root '/'")
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_relative_missing_and_root() {
        assert!(
            LocalFilePolicy::parse_allowed_dirs(OsStr::new(""))
                .unwrap_err()
                .to_string()
                .contains("no directory paths")
        );
        assert!(LocalFilePolicy::allowed_dirs(&[PathBuf::from("rel/dir")]).is_err());
        let dir = tempfile::tempdir().unwrap();
        assert!(LocalFilePolicy::allowed_dirs(&[dir.path().join("missing")]).is_err());
        let file = dir.path().join("f");
        std::fs::write(&file, b"x").unwrap();
        assert!(LocalFilePolicy::allowed_dirs(&[file]).is_err());
        #[cfg(unix)]
        assert!(
            LocalFilePolicy::allowed_dirs(&[PathBuf::from("/")])
                .unwrap_err()
                .to_string()
                .contains("root")
        );
    }

    #[test]
    fn canonicalizes_roots_and_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let policy = LocalFilePolicy::allowed_dirs(&[dir.path().to_path_buf()]).unwrap();
        let LocalFilePolicy::AllowedDirs(dirs) = &policy else {
            panic!("expected allowed dirs")
        };
        assert_eq!(dirs.roots(), [std::fs::canonicalize(dir.path()).unwrap()]);
        assert_eq!(
            LocalFilePolicy::from_http_config(None).unwrap(),
            LocalFilePolicy::Disabled
        );
        assert!(
            LocalFilePolicy::Disabled
                .ensure_enabled()
                .unwrap_err()
                .to_string()
                .contains("ASC_NOTARY_ALLOWED_DIRS")
        );
        let root = &dirs.roots()[0];
        assert!(policy.match_root(&root.join("a/App.dmg")).is_some());
        assert!(policy.match_root(root).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_root() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(
            LocalFilePolicy::allowed_dirs(&[link])
                .unwrap_err()
                .to_string()
                .contains("symlink")
        );
    }
}
