use super::*;
use std::{ffi::CString, os::unix::ffi::OsStrExt, path::PathBuf};

fn write(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap();
}

fn allowed(dir: &Path) -> LocalFilePolicy {
    LocalFilePolicy::allowed_dirs(&[dir.to_path_buf()]).unwrap()
}

fn s(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn opens_and_hashes_regular_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("App.dmg");
    write(&path, b"hello-notary");
    for policy in [LocalFilePolicy::Unrestricted, allowed(dir.path())] {
        let art = open_artifact(&policy, s(&path), &Denylist::default()).unwrap();
        assert_eq!(art.expected_size, 12);
        assert_eq!(
            art.sha256_hex,
            "ceae5439e44f4f7a3d62c19ceebc7faa4365fea4b56596c4f7112985a8cb3bc2"
        );
        assert_eq!(art.file_name, "App.dmg");
        assert!(verify_unchanged_size(&art).unwrap());
    }
}

#[test]
fn disabled_policy_blocks_before_filesystem() {
    let err = open_artifact(
        &LocalFilePolicy::Disabled,
        "/nonexistent/App.dmg",
        &Denylist::default(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("ASC_NOTARY_ALLOWED_DIRS"));
}

#[test]
fn rejects_bad_extension_empty_and_directories() {
    let dir = tempfile::tempdir().unwrap();
    let txt = dir.path().join("App.txt");
    write(&txt, b"x");
    let empty = dir.path().join("Empty.dmg");
    write(&empty, b"");
    let sub = dir.path().join("Dir.dmg");
    std::fs::create_dir(&sub).unwrap();
    let p = LocalFilePolicy::Unrestricted;
    let d = Denylist::default();
    assert!(open_artifact(&p, s(&txt), &d).is_err());
    assert!(open_artifact(&p, s(&empty), &d).is_err());
    assert!(
        open_artifact(&p, s(&sub), &d)
            .unwrap_err()
            .to_string()
            .contains("regular file")
    );
}

#[test]
fn fifo_is_rejected_without_blocking() {
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("pipe.dmg");
    let c = CString::new(fifo.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    for policy in [LocalFilePolicy::Unrestricted, allowed(dir.path())] {
        let err = open_artifact(&policy, s(&fifo), &Denylist::default()).unwrap_err();
        assert!(err.to_string().contains("regular file"), "{err}");
    }
}

#[test]
fn symlink_leaf_and_intermediate_dirs_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("secret.p8");
    write(&secret, b"secret");
    let leaf = dir.path().join("evil.dmg");
    std::os::unix::fs::symlink(&secret, &leaf).unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("sub")).unwrap();
    write(&outside.path().join("App.dmg"), b"payload");
    let through = dir.path().join("sub/App.dmg");
    for policy in [LocalFilePolicy::Unrestricted, allowed(dir.path())] {
        let err = open_artifact(&policy, s(&leaf), &Denylist::default()).unwrap_err();
        assert!(err.to_string().contains("symlink"), "{err}");
    }
    let err = open_artifact(&allowed(dir.path()), s(&through), &Denylist::default()).unwrap_err();
    assert!(
        err.to_string().contains("symlink") || err.to_string().contains("ASC_NOTARY"),
        "{err}"
    );
}

#[test]
fn allowed_dirs_blocks_escapes() {
    let dir = tempfile::tempdir().unwrap();
    let trusted = dir.path().join("trusted");
    let outside = dir.path().join("outside");
    std::fs::create_dir(&trusted).unwrap();
    std::fs::create_dir(&outside).unwrap();
    write(&outside.join("App.dmg"), b"x");
    write(&trusted.join("App.dmg"), b"x");
    let policy = allowed(&trusted);
    let d = Denylist::default();
    assert!(open_artifact(&policy, s(&outside.join("App.dmg")), &d).is_err());
    let escape = trusted.join("../outside/App.dmg");
    assert!(
        open_artifact(&policy, s(&escape), &d)
            .unwrap_err()
            .to_string()
            .contains("ASC_NOTARY_ALLOWED_DIRS")
    );
    assert!(open_artifact(&policy, s(&trusted.join("App.dmg")), &d).is_ok());
}

#[test]
fn credential_hardlink_rejected_but_cache_hardlink_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("AuthKey.p8");
    write(&key, b"-----BEGIN PRIVATE KEY-----");
    let alias = dir.path().join("hardlinked.dmg");
    std::fs::hard_link(&key, &alias).unwrap();
    let real = dir.path().join("real.dmg");
    write(&real, b"artifact");
    let cached = dir.path().join("cached.dmg");
    std::fs::hard_link(&real, &cached).unwrap();
    let deny = Denylist::from_paths(&[key, PathBuf::from("/nonexistent/key.p8")]);
    let p = LocalFilePolicy::Unrestricted;
    assert!(
        open_artifact(&p, s(&alias), &deny)
            .unwrap_err()
            .to_string()
            .contains("credential")
    );
    assert!(open_artifact(&p, s(&cached), &deny).is_ok());
}

#[test]
fn bounded_hash_detects_growth_and_truncation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("grow.dmg");
    write(&path, b"0123456789");
    let file = File::open(&path).unwrap();
    assert!(hash_exact(&file, 10).is_ok());
    assert!(
        hash_exact(&file, 9)
            .unwrap_err()
            .to_string()
            .contains("changed concurrently")
    );
    assert!(hash_exact(&file, 11).is_err());
}

#[test]
fn positional_reads_are_independent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.dmg");
    write(&path, b"abcdefghij");
    let file = File::open(&path).unwrap();
    let mut buf = [0u8; 4];
    assert_eq!(read_at_chunk(&file, 6, &mut buf).unwrap(), 4);
    assert_eq!(&buf, b"ghij");
    assert_eq!(read_at_chunk(&file, 0, &mut buf).unwrap(), 4);
    assert_eq!(&buf, b"abcd");
    assert_eq!(read_at_chunk(&file, 8, &mut buf).unwrap(), 2);
    assert_eq!(read_at_chunk(&file, 10, &mut buf).unwrap(), 0);
}

#[test]
fn bare_relative_name_uses_current_dir_parent() {
    let (parent, leaf) =
        pin_parent(&LocalFilePolicy::Unrestricted, Path::new("Cargo.toml")).unwrap();
    assert_eq!(leaf, "Cargo.toml");
    assert_eq!(parent.path, std::fs::canonicalize(".").unwrap());
    assert!(check_raw_path("a\0b").is_err());
}

#[test]
fn persisted_auth_cookie_hardlinks_are_rejected() {
    use super::super::denylist::{DEVELOPER_FILES, REVIEWER_FILES, credential_paths_for};
    let dir = tempfile::tempdir().unwrap();
    let private = dir.path().join("private");
    let trust = private.join("login-trust");
    let developer = dir.path().join("Developer Portal");
    let artifacts = dir.path().join("artifacts");
    for d in [&trust, &developer, &artifacts] {
        std::fs::create_dir_all(d).unwrap();
    }
    let secrets = [
        trust.join("trust.json"),
        trust.join("account.json"),
        private.join("session.state.json"),
        developer.join("overlay.json"),
        developer.join("shared-overlay.json"),
        developer.join("developer-session.cookie"),
    ];
    for (i, secret) in secrets.iter().enumerate() {
        write(secret, format!("{{\"cookies\":\"secret-{i}\"}}").as_bytes());
    }
    assert!(REVIEWER_FILES.contains(&"trust.json"));
    assert!(
        DEVELOPER_FILES.contains(&"overlay.json")
            && DEVELOPER_FILES.contains(&"shared-overlay.json")
    );
    let paths = credential_paths_for(
        Vec::new(),
        &[private.clone(), trust.clone()],
        Some(&developer),
    );
    let deny = Denylist::from_paths(&paths);
    let policies = [LocalFilePolicy::Unrestricted, allowed(&artifacts)];
    for (i, secret) in secrets.iter().enumerate() {
        for ext in ["dmg", "zip"] {
            let alias = artifacts.join(format!("alias{i}.{ext}"));
            std::fs::hard_link(secret, &alias).unwrap();
            for policy in &policies {
                let err = open_artifact(policy, s(&alias), &deny).unwrap_err();
                assert!(err.to_string().contains("credential"), "{alias:?}: {err}");
            }
        }
    }
    let real = artifacts.join("App.dmg");
    write(&real, b"artifact");
    assert!(open_artifact(&policies[1], s(&real), &deny).is_ok());
}
