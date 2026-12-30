use super::*;

const SLACK: &str = "https://hooks.slack.com/services/T000/B000/abc_DEF-123";
const DISCORD: &str = "https://discord.com/api/webhooks/123456/tok_EN-9";

fn load(vars: &[(&str, &str)]) -> Result<Option<NotifyConfig>> {
    NotifyConfig::from_lookup(|name| {
        vars.iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| (*value).to_owned())
    })
}

fn with_slack(vars: &[(&str, &str)]) -> Result<NotifyConfig> {
    let mut all = vec![(SLACK_URL, SLACK)];
    all.extend_from_slice(vars);
    load(&all).map(|config| config.expect("enabled"))
}

#[test]
fn disabled_without_a_webhook_even_if_other_values_are_invalid() {
    assert!(load(&[]).unwrap().is_none());
    let others = [
        (SLACK_URL, ""),
        (APP_IDS, "nope"),
        (ALLOWLIST, ""),
        (LOCALE, "fr"),
        (EVENTS, "nope"),
        (POLL_INTERVAL, "1"),
        (CONFIG_PATH, "/nonexistent/notifications.yaml"),
    ];
    assert!(load(&others).unwrap().is_none());
}

#[test]
fn defaults() {
    let config = with_slack(&[]).unwrap();
    assert_eq!(config.destinations.len(), 1);
    assert!(config.app_ids.is_empty());
    assert_eq!(config.locale, Locale::En);
    assert_eq!(config.events, EventFilter::important());
    assert_eq!(config.status_rules, StatusRules::default());
    assert!(!config.include_message_body);
    assert_eq!(config.poll_interval, Duration::from_secs(300));
}

#[test]
fn both_destinations_have_distinct_stable_hashes() {
    let config = with_slack(&[(DISCORD_URL, DISCORD)]).unwrap();
    let [slack, discord] = config.destinations.as_slice() else {
        panic!("expected two destinations");
    };
    assert_eq!(slack.kind, DestinationKind::Slack);
    assert_eq!(discord.kind, DestinationKind::Discord);
    assert_eq!(
        slack.hash,
        hex::encode(Sha256::digest(format!("slack\0{SLACK}")))
    );
    assert_ne!(slack.hash, discord.hash);
    assert_eq!(
        config.destination(&discord.hash).unwrap().url().as_str(),
        DISCORD
    );
    assert!(config.destination("unknown").is_none());
}

#[test]
fn legacy_discord_host_is_allowed() {
    let url = "https://discordapp.com/api/webhooks/1/t";
    assert!(load(&[(DISCORD_URL, url)]).unwrap().is_some());
}

#[test]
fn rejects_anything_but_the_exact_webhook_shapes() {
    let slack = [
        "http://hooks.slack.com/services/a/b/c",
        "https://hooks.slack.com:443/services/a/b/c",
        "https://user@hooks.slack.com/services/a/b/c",
        "https://@hooks.slack.com/services/a/b/c",
        "https://hooks.slack.com.example.test/services/a/b/c",
        "https://hooks.slack.com/services/a/b",
        "https://hooks.slack.com/services/a/b/c/d",
        "https://hooks.slack.com/services/a/b/c/",
        "https://hooks.slack.com/services/a/../c",
        "https://hooks.slack.com/services/a/b/c?x=1",
        "https://hooks.slack.com/services/a/b/c#x",
        "https://hooks.slack.com/services/a/b/%63",
        DISCORD,
    ];
    for url in slack {
        assert!(load(&[(SLACK_URL, url)]).is_err(), "{url}");
    }
    let discord = [
        "http://discord.com/api/webhooks/1/t",
        "https://discord.com:443/api/webhooks/1/t",
        "https://canary.discord.com/api/webhooks/1/t",
        "https://discord.com/api/webhooks/abc/t",
        "https://discord.com/api/webhooks/1",
        "https://discord.com/api/webhooks/1/t/slack",
        "https://discord.com/api/webhooks/1/t?wait=true",
        SLACK,
    ];
    for url in discord {
        assert!(load(&[(DISCORD_URL, url)]).is_err(), "{url}");
    }
}

#[test]
fn errors_and_debug_output_never_show_urls() {
    let bad = "https://hooks.slack.com/services/a/b/VERYSECRET?x=1";
    let error = load(&[(SLACK_URL, bad)]).unwrap_err();
    assert!(!format!("{error:#}").contains("VERYSECRET"));

    let error = with_slack(&[(EVENTS, SLACK)]).unwrap_err();
    assert!(!format!("{error:#}").contains("abc_DEF"));

    let config = with_slack(&[]).unwrap();
    assert!(!format!("{config:?}").contains("abc_DEF"));
}

#[test]
fn app_ids_are_trimmed_deduplicated_and_bounded() {
    let config = with_slack(&[(APP_IDS, "22, 11,22")]).unwrap();
    assert_eq!(config.app_ids, ["22", "11"]);

    let too_long = "1".repeat(33);
    for value in ["1,,2", "1,", "abc", "-1", "１", too_long.as_str()] {
        assert!(with_slack(&[(APP_IDS, value)]).is_err(), "{value}");
    }
    let ids = |n: usize| (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    assert!(with_slack(&[(APP_IDS, &ids(50))]).is_ok());
    assert!(with_slack(&[(APP_IDS, &ids(51))]).is_err());
}

#[test]
fn allowlist_is_the_default_scope() {
    let config = with_slack(&[(ALLOWLIST, " 22, 11,,22 ")]).unwrap();
    assert_eq!(config.app_ids, ["11", "22"]);

    let blank = with_slack(&[(ALLOWLIST, "11,22"), (APP_IDS, " ")]).unwrap();
    assert_eq!(blank.app_ids, ["11", "22"]);
}

#[test]
fn explicit_app_ids_may_only_narrow_the_allowlist() {
    let config = with_slack(&[(ALLOWLIST, "11,22"), (APP_IDS, "22")]).unwrap();
    assert_eq!(config.app_ids, ["22"]);

    for value in ["33", "22,33", "022"] {
        let error = with_slack(&[(ALLOWLIST, "11,22"), (APP_IDS, value)]).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains(APP_IDS), "{message}");
        assert!(message.contains(ALLOWLIST), "{message}");
    }
}

#[test]
fn unusable_allowlist_never_widens_the_scope() {
    let too_long = "1".repeat(33);
    for value in ["", " ", " , ", "*", "11,abc", too_long.as_str()] {
        assert!(with_slack(&[(ALLOWLIST, value)]).is_err(), "{value}");
        let explicit = with_slack(&[(ALLOWLIST, value), (APP_IDS, "11")]);
        assert!(explicit.is_err(), "{value}");
    }
}

#[test]
fn large_allowlist_requires_an_explicit_subset() {
    let ids = |n: usize| (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    let config = with_slack(&[(ALLOWLIST, &ids(50))]).unwrap();
    assert_eq!(config.app_ids.len(), 50);

    assert!(with_slack(&[(ALLOWLIST, &ids(51))]).is_err());
    let subset = with_slack(&[(ALLOWLIST, &ids(51)), (APP_IDS, &ids(50))]).unwrap();
    assert_eq!(subset.app_ids.len(), 50);
    assert!(with_slack(&[(ALLOWLIST, &ids(51)), (APP_IDS, &ids(51))]).is_err());
}

#[test]
fn locales() {
    for (value, expected) in [
        ("en", Locale::En),
        ("en-GB", Locale::En),
        ("ja", Locale::Ja),
        ("ja-JP", Locale::Ja),
    ] {
        assert_eq!(with_slack(&[(LOCALE, value)]).unwrap().locale, expected);
    }
    for value in ["fr", "english", "ja_JP"] {
        assert!(with_slack(&[(LOCALE, value)]).is_err(), "{value}");
    }
}

#[test]
fn event_presets_and_custom_lists() {
    let all = with_slack(&[(EVENTS, "all")]).unwrap();
    assert_eq!(all.events, EventFilter::all());

    let custom = with_slack(&[
        (EVENTS, "custom"),
        (CUSTOM_EVENTS, "reviewer_message, beta_distribution"),
    ])
    .unwrap();
    let expected =
        ["reviewer_message", "beta_distribution"].map(|name| EventKind::parse(name).unwrap());
    assert_eq!(custom.events, EventFilter(BTreeSet::from(expected)));

    assert!(with_slack(&[(EVENTS, "custom")]).is_err());
    assert!(with_slack(&[(EVENTS, "custom"), (CUSTOM_EVENTS, "nope")]).is_err());
    assert!(with_slack(&[(EVENTS, "custom"), (CUSTOM_EVENTS, ",")]).is_err());
    assert!(with_slack(&[(CUSTOM_EVENTS, "reviewer_message")]).is_err());
    assert!(with_slack(&[(EVENTS, "some")]).is_err());
}

#[test]
fn customer_reviews_are_in_both_presets_and_can_be_selected_alone() {
    let kind = EventKind::CustomerReview;
    assert!(with_slack(&[]).unwrap().events.allows(kind));
    for mode in ["important", "all"] {
        let config = with_slack(&[(EVENTS, mode)]).unwrap();
        assert!(config.events.allows(kind), "{mode}");
    }
    let custom = |names| with_slack(&[(EVENTS, "custom"), (CUSTOM_EVENTS, names)]).unwrap();
    let only = custom("customer_review").events;
    assert_eq!(only, EventFilter(BTreeSet::from([kind])));
    assert!(!custom("reviewer_message").events.allows(kind));
}

fn build(to_state: &str, expired: bool) -> NotifyEvent {
    NotifyEvent::BuildProcessing {
        kind: EventKind::BuildProcessed,
        build_id: "b".into(),
        build_version: "1".into(),
        marketing_version: None,
        platform: None,
        from_state: None,
        to_state: to_state.into(),
        expired,
    }
}

#[test]
fn build_expiry_needs_a_custom_selection() {
    for mode in ["important", "all"] {
        let config = with_slack(&[(EVENTS, mode)]).unwrap();
        assert!(config.allows_event(None, &build("VALID", false)), "{mode}");
        assert!(!config.allows_event(None, &build("VALID", true)), "{mode}");
    }
    let config = with_slack(&[(EVENTS, "custom"), (CUSTOM_EVENTS, "build_expired")]).unwrap();
    assert!(config.allows_event(None, &build("VALID", true)));
    assert!(!config.allows_event(None, &build("VALID", false)));
}

#[test]
fn status_rules_override_the_event_selection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notifications.yaml");
    let yaml = "
notifications: { testflight: { statuses: [EXPIRED] } }
apps: { com.example.muted: { testflight: { statuses: [] } } }
";
    std::fs::write(&path, yaml).unwrap();
    let config = with_slack(&[(CONFIG_PATH, path.to_str().unwrap())]).unwrap();

    let other = Some("com.example.other");
    assert!(config.allows_event(other, &build("VALID", true)));
    assert!(!config.allows_event(other, &build("VALID", false)));
    assert!(!config.allows_event(Some("com.example.muted"), &build("VALID", true)));
    // Events without a rule still follow the selection.
    let auth = NotifyEvent::ReviewerAuthRequired { reason: None };
    assert!(config.allows_event(other, &auth));
}

#[test]
fn a_named_config_file_must_load() {
    let blank = with_slack(&[(CONFIG_PATH, " ")]).unwrap();
    assert_eq!(blank.status_rules, StatusRules::default());

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("SECRET.yaml");
    let path_text = path.to_str().unwrap();
    let load_error = || {
        let error = with_slack(&[(CONFIG_PATH, path_text)]).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains(CONFIG_PATH), "{message}");
        assert!(!message.contains("SECRET"), "{message}");
    };
    load_error();
    std::fs::write(&path, "SECRET: true").unwrap();
    load_error();
}

#[test]
fn body_disclosure_and_poll_interval() {
    for (value, expected) in [("true", true), ("1", true), ("false", false), ("0", false)] {
        let config = with_slack(&[(INCLUDE_BODY, value)]).unwrap();
        assert_eq!(config.include_message_body, expected);
    }
    assert!(with_slack(&[(INCLUDE_BODY, "yes")]).is_err());

    for value in ["60", "86400"] {
        let config = with_slack(&[(POLL_INTERVAL, value)]).unwrap();
        assert_eq!(config.poll_interval.as_secs().to_string(), value);
    }
    for value in ["59", "86401", "-1", "5m"] {
        assert!(with_slack(&[(POLL_INTERVAL, value)]).is_err(), "{value}");
    }
}
