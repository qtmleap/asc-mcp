use super::*;
use serde_json::json;

#[test]
fn submit_defaults_and_ranges() {
    let plan = submit(&json!({"file_path":"/tmp/App.dmg"})).unwrap();
    assert!(!plan.wait);
    assert_eq!(plan.timeout_seconds, 1800);
    assert_eq!(plan.poll_interval_seconds, 10);
    for bad in [
        json!({"file_path":"/a.dmg","timeout_seconds":9}),
        json!({"file_path":"/a.dmg","timeout_seconds":3601}),
        json!({"file_path":"/a.dmg","poll_interval_seconds":1}),
        json!({"file_path":"/a.dmg","poll_interval_seconds":301}),
        json!({"file_path":"/a.dmg","extra":true}),
        json!({"file_path":"/a.dmg","wait":null}),
        json!({"file_path":null}),
        json!({"file_path":""}),
        json!({"file_path":"/a\n.dmg"}),
        json!({"file_path":"/a.dmg","submission_name":"a/b.dmg"}),
        json!([]),
    ] {
        assert!(submit(&bad).is_err(), "{bad}");
    }
}

#[test]
fn list_validation() {
    assert!(list(&json!({})).is_ok());
    assert!(list(&json!({"status":"In Progress","limit":100})).is_ok());
    for bad in [
        json!({"limit":0}),
        json!({"limit":101}),
        json!({"status":"Queued"}),
        json!({"status":null}),
        json!({"other":1}),
    ] {
        assert!(list(&bad).is_err(), "{bad}");
    }
}

#[test]
fn submission_ids() {
    let id = "2EFE2717-52ef-43A5-96dc-0797e4ca1041";
    assert_eq!(
        validate_submission_id(id).unwrap(),
        "2efe2717-52ef-43a5-96dc-0797e4ca1041"
    );
    // The schema pins exactly 36 characters, so padding is rejected too.
    assert!(validate_submission_id(&format!(" {id} ")).is_err());
    for bad in [
        "2efe271752ef43a596dc0797e4ca1041",
        "{2efe2717-52ef-43a5-96dc-0797e4ca1041}",
        "urn:uuid:2efe2717-52ef-43a5-96dc-0797e4ca1041",
        "../2717-52ef-43a5-96dc-0797e4ca1041",
        "-2efe271-52ef-43a5-96dc-0797e4ca1041",
        "2efe2717-52ef-43a5-96dc-0797e4ca104-",
        "2efe2717-52ef-43a5-96dc-0797e4ca104g",
    ] {
        assert!(validate_submission_id(bad).is_err(), "{bad}");
    }
    assert!(submission_id(&json!({"submission_id":id,"x":1})).is_err());
}

#[test]
fn submission_names() {
    assert!(validate_submission_name("MyApp-1.2.dmg").is_ok());
    let long = "a".repeat(256);
    for bad in [
        "",
        ".",
        "..",
        "dir/app.dmg",
        "dir\\app.dmg",
        "app\0.dmg",
        "app\n.dmg",
        long.as_str(),
    ] {
        assert!(validate_submission_name(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn extensions() {
    assert_eq!(SubmitExt::from_name("A.DMG").unwrap(), SubmitExt::Dmg);
    assert_eq!(SubmitExt::from_name("a.Zip").unwrap(), SubmitExt::Zip);
    assert_eq!(SubmitExt::from_name("a.pkg").unwrap(), SubmitExt::Pkg);
    for bad in [".dmg", "a.app", "a", "a.dmg.txt"] {
        assert!(SubmitExt::from_name(bad).is_err(), "{bad}");
    }
    assert_eq!(
        ArtifactKind::from_name("My.App").unwrap(),
        ArtifactKind::App
    );
    assert!(
        ArtifactKind::from_name("a.zip")
            .unwrap_err()
            .to_string()
            .contains("staple the .app")
    );
    let (path, verify) = staple(&json!({"file_path":"/x.dmg"})).unwrap();
    assert_eq!(path, "/x.dmg");
    assert!(verify);
}
