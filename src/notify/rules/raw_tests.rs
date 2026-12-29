use super::super::{StatusRule, StatusRules};
use super::*;

fn rules(yaml: &str) -> StatusRules {
    StatusRules::parse_yaml(yaml.as_bytes()).unwrap()
}

/// The message, after checking that it names the setting but no file content.
fn error(yaml: &str) -> String {
    let Err(error) = StatusRules::parse_yaml(yaml.as_bytes()) else {
        panic!("accepted invalid YAML");
    };
    let error = format!("{error:#}");
    assert!(error.contains(CONFIG_PATH), "{error}");
    assert!(!error.contains("SECRET"), "{error}");
    assert!(error.len() < 500, "{error}");
    error
}

#[test]
fn aliases_within_the_limits_still_work() {
    let aliased = rules(
        "
notifications:
  testflight: &rule { statuses: &list [&valid VALID, *valid, EXPIRED] }
apps:
  com.example.a: { testflight: *rule }
  com.example.b: { testflight: { statuses: *list } }
",
    );
    let testflight = &aliased.global.testflight;
    let only = StatusRule::Only(["VALID".to_owned(), "EXPIRED".to_owned()].into());
    assert_eq!(*testflight, Some(only));
    for id in ["com.example.a", "com.example.b"] {
        assert_eq!(aliased.apps[id].testflight, *testflight);
    }
}

#[test]
fn aliased_text_is_never_copied() {
    // Copying this name for each of the 200 * 64 entries would take 500 MB.
    let name = "SECRET".repeat(40_000 / 6);
    let list = format!("&name {name}{}", ", *name".repeat(MAX_STATUSES - 1));
    let mut yaml = format!("apps:\n  a0: &app {{ testflight: {{ statuses: [{list}] }} }}\n");
    for index in 1..MAX_APP_ENTRIES {
        yaml += &format!("  a{index}: *app\n");
    }
    assert!(yaml.len() < 64 * 1024);
    let entries = parse(yaml.as_bytes()).unwrap().unwrap().apps.unwrap().0;
    assert_eq!(entries.len(), MAX_APP_ENTRIES);
    for (_, domains) in entries {
        let statuses = domains.unwrap().testflight.unwrap().statuses.unwrap().0;
        assert_eq!(statuses.len(), MAX_STATUSES);
        assert!(statuses.iter().all(Option::is_none));
    }
    let message = error(&yaml);
    assert!(
        message.contains("apps entry 1.testflight.statuses entry 1"),
        "{message}"
    );

    let yaml = format!("apps: {{ '{}': {{}} }}", "a".repeat(300));
    let entries = parse(yaml.as_bytes()).unwrap().unwrap().apps.unwrap().0;
    assert!(entries[0].0.is_none());
}

#[test]
fn aliases_count_towards_the_limits() {
    let statuses = |count: usize| {
        let aliases = ", *a".repeat(count - 1);
        format!("notifications:\n  testflight:\n    statuses: [&a VALID{aliases}]\n")
    };
    rules(&statuses(MAX_STATUSES));
    for count in [MAX_STATUSES + 1, 10_000] {
        let message = error(&statuses(count));
        assert!(message.contains("line 3"), "{message}");
        assert!(message.contains("at most 64 entries"), "{message}");
    }

    let apps = |count: usize| {
        let mut yaml = "apps:\n  a0: &a { app_store: { statuses: [REJECTED] } }\n".to_owned();
        for index in 1..count {
            yaml += &format!("  a{index}: *a\n");
        }
        yaml
    };
    assert_eq!(rules(&apps(MAX_APP_ENTRIES)).apps.len(), MAX_APP_ENTRIES);
    for count in [MAX_APP_ENTRIES + 1, 4_000] {
        let message = error(&apps(count));
        assert!(message.contains("line 2"), "{message}");
        assert!(message.contains("at most 200 apps"), "{message}");
    }
}

#[test]
fn nested_and_recursive_aliases_are_rejected() {
    for yaml in [
        "notifications: { testflight: { statuses: [&a [VALID], *a, *a] } }",
        "notifications: { testflight: { statuses: &SECRET [*SECRET] } }",
        "notifications: &SECRET { testflight: *SECRET }",
        "apps: &SECRET { com.example.app: *SECRET }",
        "notifications: { testflight: { statuses: [*SECRET] } }",
    ] {
        error(yaml);
    }
}

#[test]
fn tag_directives_and_other_encodings_are_rejected() {
    // Each use of the tag would copy its prefix while the file is parsed.
    let prefix = "SECRET".repeat(5_000);
    let uses = "!e!x VALID, ".repeat(2_000);
    let expanding = format!(
        "%TAG !e! {prefix}\n---\nnotifications: {{ testflight: {{ statuses: [{uses}] }} }}\n"
    );
    for yaml in [
        expanding.as_str(),
        "\u{feff}%TAG !e! SECRET\n---\n{}\n",
        "# comment\r%TAG !e! SECRET\r---\r{}\r",
        "# comment\u{2028}%TAG !e! SECRET\n---\n{}\n",
        "{}\n...\n%TAG !e! SECRET\n---\n{}\n",
    ] {
        let message = error(yaml);
        assert!(message.contains("without %TAG directives"), "{message}");
    }

    let utf16: Vec<u8> = "\u{feff}{}"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let message = parse(&utf16).err().unwrap().to_string();
    assert!(message.contains("must be UTF-8"), "{message}");
}

#[test]
fn quoted_wildcards_and_comments_are_not_syntax() {
    for quoted in ["'*'", "\"*\""] {
        let yaml = format!(
            "%YAML 1.1\n---\n# *alias &anchor %TAG\nnotifications: # '*'\n  testflight:\n    statuses: [{quoted}] # *alias\n"
        );
        assert_eq!(rules(&yaml).global.testflight, Some(StatusRule::All));
    }
}
