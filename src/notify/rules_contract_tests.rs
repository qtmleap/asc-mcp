//! The status filters must cover the sample file and the bundled Apple spec.
use super::{
    model::{EventKind, NotifyEvent},
    rules::{StatusRule, StatusRules},
};
use serde_json::Value;

fn read(path: &str) -> Vec<u8> {
    std::fs::read(format!("{}/{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn status_enum<'a>(spec: &'a Value, schema: &str, attribute: &str) -> &'a [Value] {
    let mut node =
        &spec["components"]["schemas"][schema]["properties"]["attributes"]["properties"][attribute];
    while let Some(reference) = node["$ref"].as_str() {
        node = spec.pointer(reference.trim_start_matches('#')).unwrap();
    }
    node["enum"]
        .as_array()
        .unwrap_or_else(|| panic!("no enum for {schema}.{attribute}"))
}

fn event(schema: &str, status: &str) -> NotifyEvent {
    let id = || "1".to_owned();
    let to_state = status.to_owned();
    match schema {
        "Build" => NotifyEvent::BuildProcessing {
            kind: EventKind::BuildActivity,
            build_id: id(),
            build_version: id(),
            marketing_version: None,
            platform: None,
            from_state: None,
            to_state,
            expired: false,
        },
        "BuildBetaDetail" => NotifyEvent::BetaDistribution {
            build_id: id(),
            build_version: id(),
            marketing_version: None,
            platform: None,
            audience: "external".to_owned(),
            from_state: None,
            to_state,
        },
        "BetaAppReviewSubmission" => NotifyEvent::BetaReview {
            build_id: id(),
            build_version: id(),
            marketing_version: None,
            platform: None,
            from_state: None,
            to_state,
        },
        "AppStoreVersion" => NotifyEvent::AppStoreVersion {
            kind: EventKind::AppStoreVersion,
            version_id: id(),
            platform: None,
            version_string: None,
            from_state: None,
            to_state,
        },
        "ReviewSubmission" => NotifyEvent::ReviewSubmission {
            kind: EventKind::ReviewSubmission,
            submission_id: id(),
            platform: None,
            version_id: None,
            from_state: None,
            to_state,
        },
        _ => panic!("no event for {schema}"),
    }
}

#[test]
fn the_sample_file_parses() {
    let rules = StatusRules::parse_yaml(&read("config/notifications.sample.yaml")).unwrap();
    assert!(matches!(rules.global.testflight, Some(StatusRule::Only(_))));
    assert!(matches!(rules.global.app_store, Some(StatusRule::Only(_))));
    let muted = &rules.apps["com.example.muted"];
    assert_eq!(muted.testflight, Some(StatusRule::Only(Default::default())));
    assert_eq!(muted.app_store, None);
    let verbose = &rules.apps["com.example.verbose"];
    assert_eq!(verbose.testflight, Some(StatusRule::All));
    assert_eq!(verbose.app_store, Some(StatusRule::All));
}

#[test]
fn every_status_in_the_api_specification_is_accepted_and_matched() {
    let spec: Value =
        serde_json::from_slice(&read("doc/references/apple-asc/openapi.oas.json")).unwrap();
    let mut failures = Vec::new();
    for (domain, schema, attribute) in [
        ("testflight", "Build", "processingState"),
        ("testflight", "BuildBetaDetail", "internalBuildState"),
        ("testflight", "BuildBetaDetail", "externalBuildState"),
        ("testflight", "BetaAppReviewSubmission", "betaReviewState"),
        ("app_store", "AppStoreVersion", "appStoreState"),
        ("app_store", "AppStoreVersion", "appVersionState"),
        ("app_store", "ReviewSubmission", "state"),
    ] {
        for status in status_enum(&spec, schema, attribute) {
            let status = status.as_str().unwrap();
            let yaml = format!("notifications: {{{domain}: {{statuses: [{status}]}}}}");
            let matched = StatusRules::parse_yaml(yaml.as_bytes())
                .map(|rules| rules.allows_event(None, &event(schema, status)));
            if !matches!(matched, Ok(Some(true))) {
                failures.push(format!("{domain} {schema}.{attribute}={status}"));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
