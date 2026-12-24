use super::*;
use std::{
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};

const MAX: usize = 1024;

struct Tree {
    _dir: tempfile::TempDir,
    root: PathBuf,
}
impl Tree {
    /// `trusted/` is the allowed directory, `outside/` is its sibling.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(root.join("trusted")).unwrap();
        std::fs::create_dir(root.join("outside")).unwrap();
        Self { _dir: dir, root }
    }
    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
    fn allowed(&self) -> LocalFilePolicy {
        LocalFilePolicy::allowed_dirs(&[self.root.join("trusted")]).unwrap()
    }
}
fn read(policy: &LocalFilePolicy, path: &Path, deny: &[PathBuf]) -> Result<Vec<u8>> {
    let deny = Denylist::from_paths(deny);
    read_checked(policy, path.to_str().unwrap(), MAX, &deny)
}
fn error<T: std::fmt::Debug>(result: Result<T>) -> String {
    result.unwrap_err().to_string()
}

#[test]
fn reads_any_extension_within_policy() {
    let tree = Tree::new();
    let shot = tree.write("trusted/shot.png", b"pixels");
    for policy in [LocalFilePolicy::Unrestricted, tree.allowed()] {
        assert_eq!(read(&policy, &shot, &[]).unwrap(), b"pixels");
    }
}

#[test]
fn disabled_policy_fails_before_touching_the_filesystem() {
    let message = error(read_local_file(&LocalFilePolicy::Disabled, "/missing", MAX));
    assert_eq!(message, UPLOAD_DISABLED_MESSAGE);
}

#[test]
fn allowed_dirs_reject_outside_traversal_and_symlinked_directories() {
    let tree = Tree::new();
    let policy = tree.allowed();
    let outside = tree.write("outside/a.png", b"x");
    symlink(tree.root.join("outside"), tree.root.join("trusted/link")).unwrap();
    for path in [
        outside,
        tree.root.join("trusted/../outside/a.png"),
        tree.root.join("trusted/link/a.png"),
        tree.root.join("trusted"),
    ] {
        assert!(read(&policy, &path, &[]).is_err(), "{path:?}");
    }
}

#[test]
fn symlinks_and_credential_hardlinks_are_refused_under_every_policy() {
    let tree = Tree::new();
    let key = tree.write("outside/AuthKey.p8", b"private");
    let soft = tree.root.join("trusted/soft.png");
    symlink(&key, &soft).unwrap();
    let hard = tree.root.join("trusted/hard.png");
    std::fs::hard_link(&key, &hard).unwrap();
    let deny = [key.clone()];
    for policy in [LocalFilePolicy::Unrestricted, tree.allowed()] {
        assert!(error(read(&policy, &soft, &deny)).contains("symlink"));
        assert!(error(read(&policy, &hard, &deny)).contains("credential"));
    }
    let direct = error(read(&LocalFilePolicy::Unrestricted, &key, &deny));
    assert!(direct.contains("credential"), "{direct}");
    // A symlinked directory resolves to the same denied inode on stdio.
    symlink(tree.root.join("outside"), tree.root.join("alias")).unwrap();
    let through = tree.root.join("alias/AuthKey.p8");
    let through = error(read(&LocalFilePolicy::Unrestricted, &through, &deny));
    assert!(through.contains("credential"), "{through}");
}

#[test]
fn only_bounded_nonempty_regular_files_are_read() {
    let tree = Tree::new();
    let policy = tree.allowed();
    let exact = tree.write("trusted/exact", &[7; MAX]);
    assert_eq!(read(&policy, &exact, &[]).unwrap().len(), MAX);
    let large = tree.write("trusted/large", &[7; MAX + 1]);
    assert!(error(read(&policy, &large, &[])).contains("maximum"));
    let empty = tree.write("trusted/empty", b"");
    assert!(error(read(&policy, &empty, &[])).contains("empty"));
    let fifo = tree.root.join("trusted/fifo");
    let name = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    // SAFETY: valid NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    assert!(error(read(&policy, &fifo, &[])).contains("regular file"));
    assert!(read_checked(&policy, "a\0b", MAX, &Denylist::default()).is_err());
}

#[test]
fn saving_requires_an_allowed_directory() {
    let tree = Tree::new();
    let target = tree.root.join("trusted/new.bin");
    for policy in [LocalFilePolicy::Disabled, LocalFilePolicy::Unrestricted] {
        assert!(ensure_save_allowed(&policy).is_err());
        let message = error(save_new_file(&policy, target.to_str().unwrap(), b"x"));
        assert_eq!(message, SAVE_DISABLED_MESSAGE);
    }
    assert!(!target.exists());
}

#[test]
fn saving_creates_private_files_and_never_replaces_or_escapes() {
    let tree = Tree::new();
    let policy = tree.allowed();
    let save = |path: &Path, bytes: &[u8]| save_new_file(&policy, path.to_str().unwrap(), bytes);
    let target = tree.root.join("trusted/new.bin");
    save(&target, b"first").unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"first");
    let mode = std::fs::metadata(&target).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(error(save(&target, b"second")).contains("already exists"));
    assert_eq!(std::fs::read(&target).unwrap(), b"first");

    let victim = tree.root.join("outside/victim");
    let link = tree.root.join("trusted/dangling");
    symlink(&victim, &link).unwrap();
    symlink(tree.root.join("outside"), tree.root.join("trusted/link")).unwrap();
    assert!(save(&link, b"x").is_err());
    assert!(save(&tree.root.join("trusted/link/victim"), b"x").is_err());
    assert!(save(&tree.root.join("trusted/../outside/victim"), b"x").is_err());
    assert!(save(&tree.root.join("trusted/missing/new"), b"x").is_err());
    assert!(!victim.exists());
}
