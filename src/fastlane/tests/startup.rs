use super::*;

fn refused(fixture: &Fixture, needle: &str) {
    let error = fixture.config().expect_err("must fail").to_string();
    assert!(error.contains(needle), "{error}");
}

#[test]
fn disabled_unless_switched_on_and_then_ignores_other_settings() {
    let mut fixture = Fixture::new();
    fixture.set("ASC_FASTLANE_MATCH_TIMEOUT_SECS", "nonsense");
    for value in ["false", "0"] {
        fixture.set("ASC_FASTLANE_MATCH_ENABLED", value);
        assert!(!fixture.config().unwrap().is_enabled());
    }
    fixture.env.remove("ASC_FASTLANE_MATCH_ENABLED");
    let cfg = fixture.config().unwrap();
    assert!(!cfg.is_enabled());
    assert!(tools_for(&cfg, true).is_empty());
    assert!(tools().is_empty());
}

#[test]
fn malformed_values_fail_startup() {
    for (name, values) in [
        ("ENABLED", &["yes", "TRUE", ""][..]),
        (
            "ALLOWED_TYPES",
            &["", "nuke", "appstore,", "development,nuke"],
        ),
        ("ALLOWED_PLATFORMS", &["", "tvos", "ios,,macos"]),
        ("TIMEOUT_SECS", &["", "14", "151", "-1", "1.5"]),
        (
            "MATCHFILE",
            &["", "Matchfile", "/no/such/Matchfile", "/tmp/a\nb"],
        ),
        ("APPFILE", &["", "Appfile", "/no/such/Appfile"]),
        ("BIN", &["", "fastlane", "/no/such/fastlane", "/bin/sh"]),
    ] {
        for value in values {
            let mut fixture = Fixture::new();
            let name = format!("ASC_FASTLANE_MATCH_{name}");
            fixture.set(&name, value);
            refused(&fixture, &name);
        }
    }
    for name in ["ASC_FASTLANE_MATCH_MATCHFILE", "HOME"] {
        let mut fixture = Fixture::new();
        fixture.env.remove(name);
        refused(&fixture, name);
    }
}

#[test]
fn accepts_the_documented_ranges() {
    let mut fixture = Fixture::new();
    let cfg = fixture.config().unwrap();
    let settings = cfg.settings().unwrap();
    assert_eq!(settings.types, ["development", "adhoc", "appstore"]);
    assert_eq!(settings.platforms, ["ios", "macos", "catalyst"]);
    assert_eq!(settings.timeout.as_secs(), 120);
    assert_eq!(settings.grace.as_secs(), 5);
    fixture
        .set(
            "ASC_FASTLANE_MATCH_ALLOWED_TYPES",
            "developer_id, enterprise",
        )
        .set("ASC_FASTLANE_MATCH_TIMEOUT_SECS", "150");
    let cfg = fixture.config().unwrap();
    let settings = cfg.settings().unwrap();
    assert_eq!(settings.types, ["enterprise", "developer_id"]);
    assert_eq!(settings.timeout.as_secs(), 150);
}

#[test]
fn unsafe_configuration_files_are_refused() {
    for name in ["MATCHFILE", "APPFILE"] {
        let variable = format!("ASC_FASTLANE_MATCH_{name}");
        let mut fixture = Fixture::new();
        let file = fixture.path("project/candidate");
        fixture.set(&variable, file.to_str().unwrap());

        std::os::unix::fs::symlink(fixture.path("project/Matchfile"), &file).unwrap();
        refused(&fixture, "symbolic link");
        fs::remove_file(&file).unwrap();

        fs::create_dir(&file).unwrap();
        refused(&fixture, "regular file");
        fs::remove_dir(&file).unwrap();

        // Must be refused, not waited for.
        let fifo = std::process::Command::new("mkfifo").arg(&file).status();
        assert!(fifo.unwrap().success());
        refused(&fixture, "regular file");
        fs::remove_file(&file).unwrap();

        write(&file, &"#".repeat(64 * 1024));
        fixture.config().unwrap();
        write(&file, &"#".repeat(64 * 1024 + 1));
        refused(&fixture, "64 KiB");

        write(&file, "");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o646)).unwrap();
        refused(&fixture, "world-writable");
    }
}

#[test]
fn unsafe_executables_are_refused_and_links_are_resolved() {
    let mut fixture = Fixture::new();
    let binary = fixture.path("bin/fastlane");
    for (mode, needle) in [(0o644, "executable"), (0o757, "world-writable")] {
        fs::set_permissions(&binary, fs::Permissions::from_mode(mode)).unwrap();
        refused(&fixture, needle);
    }
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();

    let link = fixture.path("project/fastlane");
    std::os::unix::fs::symlink(&binary, &link).unwrap();
    fixture.set("ASC_FASTLANE_MATCH_BIN", link.to_str().unwrap());
    let cfg = fixture.config().unwrap();
    let pinned = cfg.settings().unwrap().binary.as_ref().unwrap();
    assert_eq!(pinned.canonical, fs::canonicalize(&binary).unwrap());

    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("/bin/sh", &link).unwrap();
    refused(&fixture, "named fastlane");
}

#[test]
fn debug_output_hides_forwarded_secrets() {
    let mut fixture = Fixture::new();
    fixture.set("MATCH_PASSWORD", "sentinel-password");
    let text = format!("{:?}", fixture.config().unwrap());
    assert_eq!(text, "Config { enabled: true, .. }");
}
