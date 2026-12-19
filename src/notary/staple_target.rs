//! Binding between a validated staple target and the subprocesses that act on
//! it. The parent directory's `(dev, ino)` is captured once; before and after
//! every subprocess step both the parent (via its pinned fd *and* via path
//! lookup) and the leaf (via `openat` on the pinned fd *and* via path lookup)
//! are re-checked, so a replaced directory or a swapped leaf is detected.
use super::{
    args::ArtifactKind,
    files::{Denylist, PinnedParent, open_leaf},
    staple::WorkDir,
};
use anyhow::{Result, anyhow, bail};
use std::{ffi::OsString, fs::Metadata};

const PARENT_REPLACED: &str = "file_path parent directory was replaced during stapling";
const LEAF_REPLACED: &str = "file_path no longer refers to the validated artifact";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    dev: u64,
    ino: u64,
}

/// Validated target identity paired with its open descriptor so the kernel
/// cannot recycle the inode while the binding is alive.
pub(crate) struct PinnedTarget {
    identity: FileIdentity,
    _keep_open: std::fs::File,
}

fn identity(meta: &Metadata) -> FileIdentity {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        FileIdentity {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        FileIdentity { dev: 0, ino: 0 }
    }
}

pub(crate) struct Binding<'a> {
    parent: &'a PinnedParent,
    leaf: &'a OsString,
    kind: ArtifactKind,
    denylist: &'a Denylist,
    parent_id: FileIdentity,
}

impl<'a> Binding<'a> {
    /// Captures the parent identity from the pinned fd and requires the path
    /// lookup to agree.
    pub fn new(
        parent: &'a PinnedParent,
        leaf: &'a OsString,
        kind: ArtifactKind,
        denylist: &'a Denylist,
    ) -> Result<Self> {
        #[cfg(unix)]
        let meta = parent.fd.metadata();
        #[cfg(not(unix))]
        let meta = std::fs::metadata(&parent.path);
        let meta = meta.map_err(|_| anyhow!("unable to inspect file_path parent directory"))?;
        let binding = Self {
            parent,
            leaf,
            kind,
            denylist,
            parent_id: identity(&meta),
        };
        binding.check_parent()?;
        Ok(binding)
    }

    pub fn work_dir(&self) -> WorkDir<'_> {
        WorkDir::new(
            &self.parent.path,
            #[cfg(unix)]
            std::os::fd::AsFd::as_fd(&self.parent.fd),
        )
    }

    fn check_parent(&self) -> Result<()> {
        #[cfg(unix)]
        let via_fd = self.parent.fd.metadata().map(|m| identity(&m)).ok();
        #[cfg(not(unix))]
        let via_fd = Some(self.parent_id);
        let via_path = std::fs::symlink_metadata(&self.parent.path)
            .ok()
            .filter(|m| m.is_dir())
            .map(|m| identity(&m));
        if via_fd != Some(self.parent_id) || via_path != Some(self.parent_id) {
            bail!("{PARENT_REPLACED}")
        }
        Ok(())
    }

    /// Re-validates the target and returns its pinned identity; the descriptor
    /// walk and the path lookup must resolve to the same object.
    pub fn verify(&self) -> Result<PinnedTarget> {
        self.check_parent()?;
        let via_fd = verify_target(self.parent, self.leaf, self.kind, self.denylist)?;
        let via_path = std::fs::symlink_metadata(self.parent.path.join(self.leaf))
            .map(|m| identity(&m))
            .map_err(|_| anyhow!("{LEAF_REPLACED}"))?;
        if via_path != via_fd.identity {
            bail!("{LEAF_REPLACED}")
        }
        self.check_parent()?;
        Ok(via_fd)
    }

    /// Re-validates after `xcrun stapler staple`. `.dmg` and `.app` are
    /// stapled in place so their `(dev, ino)` must match `original`; `.pkg`
    /// flat installers may be rewritten atomically by `stapler`, so a new
    /// regular file in the same pinned parent is re-pinned for later steps.
    pub fn verify_after_staple(&self, original: &PinnedTarget) -> Result<PinnedTarget> {
        let current = self.verify()?;
        if !matches!(self.kind, ArtifactKind::Pkg) && current.identity != original.identity {
            bail!("artifact was replaced during stapling")
        }
        Ok(current)
    }

    /// Like [`Self::verify`] but also requires the post-staple identity.
    pub fn expect(&self, pinned: &PinnedTarget) -> Result<()> {
        if self.verify()?.identity != pinned.identity {
            bail!("artifact was replaced after stapling")
        }
        Ok(())
    }
}

/// Re-opens the leaf relative to the pinned parent and checks type,
/// non-emptiness, credential identity and (for bundles) `Info.plist`.
fn verify_target(
    parent: &PinnedParent,
    leaf: &OsString,
    kind: ArtifactKind,
    denylist: &Denylist,
) -> Result<PinnedTarget> {
    let file = open_leaf(parent, leaf)?;
    let meta = file
        .metadata()
        .map_err(|_| anyhow!("unable to inspect file_path"))?;
    denylist.check(&meta, &parent.path.join(leaf))?;
    match kind {
        ArtifactKind::App => {
            if !meta.is_dir() {
                bail!("file_path must be an .app bundle directory")
            }
            if !has_info_plist(&file, parent, leaf) {
                bail!("file_path .app bundle has no Info.plist")
            }
        }
        ArtifactKind::Dmg | ArtifactKind::Pkg => {
            if !meta.is_file() || meta.len() == 0 {
                bail!("file_path must be a non-empty regular file")
            }
        }
    }
    Ok(PinnedTarget {
        identity: identity(&meta),
        _keep_open: file,
    })
}

#[cfg(unix)]
fn has_info_plist(bundle: &std::fs::File, _: &PinnedParent, _: &OsString) -> bool {
    use super::files::unix::open_at;
    let dir = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let leaf = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
    let plist = std::ffi::OsStr::new("Info.plist");
    let is_file =
        |f: std::io::Result<std::fs::File>| f.and_then(|f| f.metadata()).is_ok_and(|m| m.is_file());
    let contents = open_at(bundle, std::ffi::OsStr::new("Contents"), dir);
    contents.is_ok_and(|c| is_file(open_at(&c, plist, leaf)))
        || is_file(open_at(bundle, plist, leaf))
}

#[cfg(not(unix))]
fn has_info_plist(_: &std::fs::File, parent: &PinnedParent, leaf: &OsString) -> bool {
    let bundle = parent.path.join(leaf);
    let ok = |p: std::path::PathBuf| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file());
    ok(bundle.join("Contents/Info.plist")) || ok(bundle.join("Info.plist"))
}
