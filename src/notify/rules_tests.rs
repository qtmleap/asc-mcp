use super::*;
use crate::notify::model::EventKind;

const APP: Option<&str> = Some("com.example.app");

fn parse(yaml: &str) -> StatusRules {
    StatusRules::parse_yaml(yaml.as_bytes()).unwrap()
}

fn parse_error(yaml: &str) -> String {
    match StatusRules::parse_yaml(yaml.as_bytes()) {
        Ok(_) => panic!("accepted: {yaml}"),
        Err(error) => format!("{error:#}"),
    }
}

fn global(domain: &str, statuses: &str) -> StatusRules {
    parse(&format!(
        "notifications:\n  {domain}:\n    statuses: {statuses}\n"
    ))
}

fn build(to_state: &str, expired: bool) -> NotifyEvent {
    NotifyEvent::BuildProcessing {
        kind: EventKind::BuildActivity,
        build_id: "b".into(),
        build_version: "1".into(),
        marketing_version: None,
        platform: None,
        from_state: None,
        to_state: to_state.into(),
        expired,
    }
}

fn beta_review(to_state: &str) -> NotifyEvent {
    NotifyEvent::BetaReview {
        build_id: "b".into(),
        build_version: "1".into(),
        marketing_version: None,
        platform: None,
        from_state: None,
        to_state: to_state.into(),
    }
}

fn beta_distribution(to_state: &str) -> NotifyEvent {
    NotifyEvent::BetaDistribution {
        build_id: "b".into(),
        build_version: "1".into(),
        marketing_version: None,
        platform: None,
        audience: "external".into(),
        from_state: None,
        to_state: to_state.into(),
    }
}

fn version(to_state: &str) -> NotifyEvent {
    NotifyEvent::AppStoreVersion {
        kind: EventKind::AppStoreVersion,
        version_id: "v".into(),
        platform: None,
        version_string: None,
        from_state: None,
        to_state: to_state.into(),
    }
}

fn submission(to_state: &str) -> NotifyEvent {
    NotifyEvent::ReviewSubmission {
        kind: EventKind::ReviewSubmission,
        submission_id: "s".into(),
        platform: None,
        version_id: None,
        from_state: None,
        to_state: to_state.into(),
    }
}

#[test]
fn files_without_a_rule_inherit_everything() {
    for yaml in [
        "",
        "# only a comment\n",
        "---\n",
        "{}",
        "notifications:\napps:\n",
        "notifications:\n  testflight:\n  app_store: {}\n",
        "notifications:\n  testflight:\n    statuses:\n",
    ] {
        assert_eq!(parse(yaml), StatusRules::default(), "{yaml}");
    }
    let rules = parse("apps:\n  com.example.app:\n");
    for event in [build("VALID", false), build("VALID", true), version("X")] {
        assert_eq!(rules.allows_event(APP, &event), None);
    }
}

#[test]
fn an_empty_list_mutes_only_its_domain() {
    let rules = global("testflight", "[]");
    assert_eq!(
        rules.global.testflight,
        Some(StatusRule::Only(BTreeSet::new()))
    );
    for event in [
        build("VALID", false),
        build("VALID", true),
        beta_review("REJECTED"),
        beta_distribution("IN_BETA_TESTING"),
    ] {
        assert_eq!(rules.allows_event(APP, &event), Some(false));
        assert_eq!(rules.allows_event(None, &event), Some(false));
    }
    assert_eq!(rules.allows_event(APP, &version("REJECTED")), None);
}

#[test]
fn a_wildcard_allows_expiry_and_unknown_states() {
    let rules = global("testflight", "['*']");
    for event in [
        build("VALID", true),
        build("FUTURE", false),
        beta_review("FUTURE"),
        beta_distribution("FUTURE"),
    ] {
        assert_eq!(rules.allows_event(APP, &event), Some(true));
    }
    let rules = global("app_store", "[\"*\"]");
    assert_eq!(rules.allows_event(None, &version("FUTURE")), Some(true));
    assert_eq!(rules.allows_event(None, &submission("FUTURE")), Some(true));
}

#[test]
fn a_list_allows_only_its_statuses() {
    let rules = global("testflight", "[VALID, VALID, IN_BETA_TESTING]");
    let allows = |event| rules.allows_event(APP, &event).unwrap();
    assert!(allows(build("VALID", false)));
    assert!(allows(beta_distribution("IN_BETA_TESTING")));
    assert!(!allows(build("FAILED", false)));
    assert!(!allows(build("FUTURE", false)));
    // An expired build is matched as `EXPIRED`, whatever its processing state.
    assert!(!allows(build("VALID", true)));

    let rules = global("testflight", "[EXPIRED]");
    assert_eq!(rules.allows_event(APP, &build("VALID", true)), Some(true));
    assert_eq!(rules.allows_event(APP, &build("VALID", false)), Some(false));

    let rules = global("app_store", "[UNRESOLVED_ISSUES, IN_REVIEW]");
    let allows = |event| rules.allows_event(APP, &event).unwrap();
    assert!(allows(submission("UNRESOLVED_ISSUES")));
    assert!(allows(submission("IN_REVIEW")));
    assert!(allows(version("IN_REVIEW")));
    assert!(!allows(submission("COMPLETE")));
}

#[test]
fn app_rules_override_the_global_rules_per_domain() {
    let rules = parse(
        "
notifications:
  testflight: { statuses: [VALID] }
  app_store: { statuses: [REJECTED] }
apps:
  com.example.muted:
    testflight: { statuses: [] }
  com.example.verbose:
    testflight: { statuses: ['*'] }
    app_store: { statuses: null }
",
    );
    let valid = |id| rules.allows_event(id, &build("VALID", false)).unwrap();
    let expired = |id| rules.allows_event(id, &build("VALID", true)).unwrap();
    let rejected = |id| rules.allows_event(id, &version("REJECTED")).unwrap();
    for (id, expected) in [
        (Some("com.example.muted"), [false, false, true]),
        (Some("com.example.verbose"), [true, true, true]),
        (Some("com.example.other"), [true, false, true]),
        (None, [true, false, true]),
    ] {
        assert_eq!([valid(id), expired(id), rejected(id)], expected, "{id:?}");
    }
}

#[test]
fn an_app_rule_works_without_global_rules() {
    let rules = parse("apps: { com.example.app: { app_store: { statuses: [IN_REVIEW] } } }");
    let event = version("IN_REVIEW");
    assert_eq!(rules.allows_event(APP, &event), Some(true));
    assert_eq!(rules.allows_event(Some("com.example.other"), &event), None);
    assert_eq!(rules.allows_event(None, &event), None);
    assert_eq!(rules.allows_event(APP, &build("VALID", false)), None);
}

#[test]
fn reviewer_and_customer_review_events_are_never_governed_by_a_rule() {
    let message = NotifyEvent::ReviewerMessage {
        message_id: "m".into(),
        thread_id: "t".into(),
        submission_id: "s".into(),
        created_date: None,
        rejection_codes: Vec::new(),
        body_excerpt: None,
    };
    let auth = NotifyEvent::ReviewerAuthRequired { reason: None };
    let review = NotifyEvent::CustomerReview {
        review_id: "r".into(),
        rating: 1,
        previous_rating: None,
        territory: None,
        created_date: None,
        fingerprint: "f".into(),
        title_excerpt: None,
        body_excerpt: None,
    };
    for statuses in ["[]", "['*']"] {
        let rules = parse(&format!(
            "notifications: {{ testflight: {{ statuses: {statuses} }}, app_store: {{ statuses: {statuses} }} }}"
        ));
        assert_eq!(rules.allows_event(APP, &message), None);
        assert_eq!(rules.allows_event(APP, &auth), None);
        assert_eq!(rules.allows_event(APP, &review), None);
    }
}

#[test]
fn either_alias_matches_both_names() {
    for (review, distribution) in [
        ("WAITING_FOR_REVIEW", "WAITING_FOR_BETA_REVIEW"),
        ("IN_REVIEW", "IN_BETA_REVIEW"),
        ("REJECTED", "BETA_REJECTED"),
        ("APPROVED", "BETA_APPROVED"),
    ] {
        for listed in [review, distribution] {
            let rules = global("testflight", &format!("[{listed}]"));
            let only = StatusRule::Only([distribution.to_owned()].into());
            assert_eq!(rules.global.testflight, Some(only));
            for event in [beta_review(review), beta_distribution(distribution)] {
                assert_eq!(rules.allows_event(APP, &event), Some(true), "{listed}");
            }
        }
    }
    for (old, new) in [
        ("READY_FOR_SALE", "READY_FOR_DISTRIBUTION"),
        ("PROCESSING_FOR_APP_STORE", "PROCESSING_FOR_DISTRIBUTION"),
    ] {
        for listed in [old, new] {
            let rules = global("app_store", &format!("[{listed}]"));
            for reported in [old, new] {
                let allowed = rules.allows_event(APP, &version(reported));
                assert_eq!(allowed, Some(true), "{listed} {reported}");
            }
        }
    }
    // Beta aliases do not leak into the App Store domain.
    let rules = global("app_store", "[REJECTED]");
    assert_eq!(rules.allows_event(APP, &version("REJECTED")), Some(true));
    parse_error("notifications: { app_store: { statuses: [BETA_REJECTED] } }");
}

#[test]
fn every_documented_status_is_accepted() {
    for (name, domain) in [
        ("testflight", StatusDomain::TestFlight),
        ("app_store", StatusDomain::AppStore),
    ] {
        let known = domain.known();
        assert_eq!(BTreeSet::from_iter(known).len(), known.len());
        assert!(known.iter().all(|s| known.contains(&domain.canonical(s))));
        global(name, &format!("[{}]", known.join(", ")));
    }
}

#[test]
fn rejects_invalid_status_lists() {
    for statuses in [
        "[valid]",
        "['']",
        "[~]",
        "[IN_REVIEWS]",
        "[UNRESOLVED_ISSUES]",
        "['*', VALID]",
        "[VALID, '*']",
        "[*]",
        "VALID",
        "''",
        "{ VALID: true }",
        "[[VALID]]",
    ] {
        parse_error(&format!(
            "notifications: {{ testflight: {{ statuses: {statuses} }} }}"
        ));
    }
}

#[test]
fn rejects_unknown_and_repeated_keys() {
    for yaml in [
        "webhooks: {}",
        "notifications: { reviewer: { statuses: [] } }",
        "notifications: { testflight: { status: [] } }",
        "apps: { com.example.app: { statuses: [] } }",
        "apps: [com.example.app]",
        "notifications:\nnotifications:\n",
        "notifications: { testflight: { statuses: [], statuses: [] } }",
        "{}\n---\n{}\n",
        "notifications: [",
    ] {
        parse_error(yaml);
    }
    let error = parse_error("apps:\n  com.example.app:\n  com.example.app:\n");
    assert!(error.contains("apps entry 2 repeats"), "{error}");
}

#[test]
fn bundle_ids_are_validated() {
    let app = |id: &str| format!("apps:\n  '{id}':\n    testflight: {{ statuses: [] }}\n");
    let longest = "a".repeat(255);
    for id in ["com.example.My-App_2", longest.as_str()] {
        assert!(parse(&app(id)).apps.contains_key(id));
    }
    let too_long = "a".repeat(256);
    let too_long = too_long.as_str();
    for id in ["", " ", "com/example", "*", "é", too_long] {
        parse_error(&app(id));
    }
}

#[test]
fn entry_counts_are_bounded() {
    let apps = |count: usize| {
        let entries: Vec<String> = (0..count).map(|i| format!("a{i}: {{}}")).collect();
        format!("apps: {{ {} }}", entries.join(", "))
    };
    assert_eq!(parse(&apps(200)).apps.len(), 200);
    parse_error(&apps(201));

    let statuses = |count: usize| {
        let list = vec!["VALID"; count].join(", ");
        format!("notifications: {{ testflight: {{ statuses: [{list}] }} }}")
    };
    parse(&statuses(64));
    parse_error(&statuses(65));
}

#[test]
fn errors_name_the_place_but_never_the_content() {
    for (yaml, place) in [
        (
            "notifications:\n  app_store:\n    statuses: [REJECTED, SECRET]\n",
            "notifications.app_store.statuses entry 2",
        ),
        (
            "apps:\n  a: {}\n  SECRET.app:\n    testflight: { statuses: [NOPE] }\n",
            "apps entry 2.testflight.statuses entry 1",
        ),
        ("apps:\n  'SECRET app': {}\n", "apps entry 1"),
        ("notifications: {}\nSECRET: 1\n", "line 2"),
        ("notifications: SECRET\n", "line 1"),
        (
            "notifications:\n  testflight:\n    statuses: SECRET\n",
            "line 3",
        ),
        ("notifications: *SECRET\n", "line 1"),
    ] {
        let error = parse_error(yaml);
        assert!(error.contains(CONFIG_PATH), "{error}");
        assert!(error.contains(place), "{error}");
        assert!(!error.contains("SECRET"), "{error}");
    }
}

#[test]
fn loads_only_bounded_regular_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("SECRET.yaml");
    let load_error = |path: &Path| {
        let error = format!("{:#}", StatusRules::load(path).unwrap_err());
        assert!(error.contains(CONFIG_PATH), "{error}");
        assert!(!error.contains("SECRET"), "{error}");
        error
    };
    assert!(load_error(&path).contains("unable to read"));
    assert!(load_error(dir.path()).contains("regular file"));

    let yaml = "notifications: { testflight: { statuses: [] } }\n";
    let padded = |len: usize| format!("{yaml}#{}", "x".repeat(len - yaml.len() - 1));
    let limit = MAX_CONFIG_BYTES as usize;
    fs::write(&path, padded(limit)).unwrap();
    let expected = global("testflight", "[]");
    assert_eq!(StatusRules::load(&path).unwrap(), expected);

    #[cfg(unix)]
    {
        let link = dir.path().join("link.yaml");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_eq!(StatusRules::load(&link).unwrap(), expected);
        assert!(load_error(Path::new("/dev/null")).contains("regular file"));
    }

    fs::write(&path, padded(limit + 1)).unwrap();
    assert!(load_error(&path).contains("size limit"));
    fs::write(&path, b"notifications: \xff\n").unwrap();
    load_error(&path);
}
