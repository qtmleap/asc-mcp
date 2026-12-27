use super::*;

const ID: &str = "0123456789abcdef0123456789abcdef";

#[test]
fn stages_exact_bytes_privately_and_removes_them() {
    let root = tempfile::tempdir().unwrap();
    put(root.path(), ID, 5, "-My App.ipa", &b"bytes"[..]).unwrap();
    let dir = root.path().join(format!("asc-stage-{ID}"));
    let file = dir.join("-My App.ipa");
    assert_eq!(fs::read(&file).unwrap(), b"bytes");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&dir), mode(&file)), (0o700, 0o600));
    }
    // An existing stage is never reused or damaged.
    assert!(put(root.path(), ID, 1, "b.ipa", &b"b"[..]).is_err());
    assert_eq!(fs::read(&file).unwrap(), b"bytes");
    remove(root.path(), ID).unwrap();
    assert!(!dir.exists());
    remove(root.path(), ID).unwrap();
}

#[test]
fn short_or_long_transfers_leave_nothing() {
    let root = tempfile::tempdir().unwrap();
    for size in [4, 6] {
        assert!(put(root.path(), ID, size, "a.ipa", &b"bytes"[..]).is_err());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }
}

#[test]
fn refuses_ids_and_names_that_leave_the_stage_directory() {
    let root = tempfile::tempdir().unwrap();
    let keep = root.path().join("keep");
    fs::create_dir(&keep).unwrap();
    let traversal = format!("{}/../../keep", &ID[..21]);
    assert_eq!(traversal.len(), 32);
    for id in ["", "x", "../keep", &traversal, &ID.to_uppercase()] {
        assert!(put(root.path(), id, 1, "a", &b"a"[..]).is_err(), "{id}");
        assert!(remove(root.path(), id).is_err(), "{id}");
    }
    for name in ["", ".", "..", "a/b", "/a", "../a", "a/", "a\nb"] {
        assert!(put(root.path(), ID, 1, name, &b"a"[..]).is_err(), "{name}");
    }
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}
