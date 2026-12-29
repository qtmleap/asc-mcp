use super::build_tests::{build, labels, poll};
use super::tests::{config, moves, submissions, versions};
use super::*;
use crate::notify::{model::EventFilter, rules::StatusRules};

/// `events` as the environment selection plus the rules in `yaml`.
fn rules(events: EventFilter, yaml: &str) -> NotifyConfig {
    let mut config = config(events);
    config.status_rules = StatusRules::parse_yaml(yaml.as_bytes()).unwrap();
    config
}

fn none() -> EventFilter {
    EventFilter(BTreeSet::new())
}

fn testflight(statuses: &str) -> String {
    format!("notifications: {{testflight: {{statuses: {statuses}}}}}")
}

fn app_store(statuses: &str) -> String {
    format!("notifications: {{app_store: {{statuses: {statuses}}}}}")
}

/// Applies one poll and returns the events it queued.
fn step(state: &mut NotifyState, poll: &PollBundle, config: &NotifyConfig) -> Vec<NotifyEvent> {
    state.outbox.clear();
    apply_poll(state, poll, config, 100);
    state.outbox.iter().flat_map(|i| i.events.clone()).collect()
}

/// The events of the second poll, after `before` became the silent baseline.
fn change(before: &PollBundle, after: &PollBundle, config: &NotifyConfig) -> Vec<NotifyEvent> {
    let mut state = NotifyState::default();
    assert!(step(&mut state, before, config).is_empty());
    step(&mut state, after, config)
}

fn with_bundle_id(mut poll: PollBundle, bundle_id: Option<&str>) -> PollBundle {
    poll.api.as_mut().unwrap().apps[0].bundle_id = bundle_id.map(str::to_owned);
    poll
}

fn expired_build() -> BuildSnap {
    let mut expired = build("b", 1, "VALID");
    expired.expired = true;
    expired
}

/// A build in beta review, then rejected with the given review state.
fn rejection(review: Option<&str>) -> (PollBundle, PollBundle) {
    let mut before = build("b", 1, "VALID");
    before.external_build_state = Some("IN_BETA_REVIEW".into());
    before.beta_review_state = Some("IN_REVIEW".into());
    let mut after = before.clone();
    after.external_build_state = Some("BETA_REJECTED".into());
    after.beta_review_state = review.map(str::to_owned);
    (poll(&[before]), poll(&[after]))
}

#[test]
fn a_domain_without_statuses_inherits_the_environment_selection() {
    let upload = poll(&[build("b", 1, "PROCESSING")]);
    for yaml in ["", app_store("[]").as_str()] {
        for (events, expected) in [(EventFilter::all(), 1), (EventFilter::important(), 0)] {
            let config = rules(events, yaml);
            assert_eq!(change(&poll(&[]), &upload, &config).len(), expected);
        }
    }
    let (before, after) = (
        versions(&[("v1", "IN_REVIEW")]),
        versions(&[("v1", "REJECTED")]),
    );
    let muted = rules(EventFilter::all(), &app_store("[]"));
    assert!(change(&before, &after, &muted).is_empty());
    let inherited = rules(EventFilter::all(), &testflight("[]"));
    assert_eq!(change(&before, &after, &inherited).len(), 1);
}

#[test]
fn a_muted_status_still_advances_the_baseline() {
    let mut state = NotifyState::default();
    let muted = rules(EventFilter::all(), &testflight("[]"));
    step(&mut state, &poll(&[build("b", 1, "PROCESSING")]), &muted);
    let processed = poll(&[build("b", 1, "VALID")]);
    assert!(step(&mut state, &processed, &muted).is_empty());
    let open = rules(EventFilter::all(), &testflight("['*']"));
    assert!(step(&mut state, &processed, &open).is_empty());
    let events = step(&mut state, &poll(&[expired_build()]), &open);
    assert_eq!(labels(&events), ["expired"]);
}

#[test]
fn expiry_needs_the_wildcard_or_its_own_name() {
    let before = poll(&[build("b", 1, "VALID")]);
    let after = poll(&[expired_build()]);
    for (yaml, expected) in [
        (String::new(), 0),
        // The processing state of an expired build does not stand for its expiry.
        (testflight("[VALID]"), 0),
        (testflight("[EXPIRED]"), 1),
        (testflight("['*']"), 1),
    ] {
        let config = rules(EventFilter::all(), &yaml);
        let events = change(&before, &after, &config);
        assert_eq!(events.len(), expected, "{yaml}");
    }
}

#[test]
fn the_wildcard_allows_unknown_states_whatever_the_environment_selects() {
    let config = rules(none(), &testflight("['*']"));
    let events = change(&poll(&[]), &poll(&[build("b", 1, "BRAND_NEW")]), &config);
    assert_eq!(labels(&events), ["build_processed:->BRAND_NEW"]);
    let config = rules(none(), &app_store("['*']"));
    let events = change(&versions(&[]), &versions(&[("v1", "BRAND_NEW")]), &config);
    assert_eq!(events.len(), 1);
}

#[test]
fn an_app_rule_overrides_the_global_one_for_that_bundle_id_only() {
    let yaml = "
notifications: {testflight: {statuses: ['*']}}
apps: {com.example.app: {testflight: {statuses: []}}}
";
    let config = rules(none(), yaml);
    let before = || poll(&[build("b", 1, "PROCESSING")]);
    let after = || poll(&[build("b", 1, "VALID")]);
    assert!(change(&before(), &after(), &config).is_empty());
    // A response without the bundle ID keeps the known one, and so its rule.
    let unnamed = with_bundle_id(after(), None);
    assert!(change(&before(), &unnamed, &config).is_empty());

    let other = |poll| with_bundle_id(poll, Some("com.example.other"));
    let events = change(&other(before()), &other(after()), &config);
    assert_eq!(labels(&events), ["build_processed:PROCESSING>VALID"]);
}

#[test]
fn either_review_alias_reports_a_rejection_once() {
    let distribution = "external:IN_BETA_REVIEW>BETA_REJECTED";
    for statuses in ["[REJECTED]", "[BETA_REJECTED]"] {
        let config = rules(none(), &testflight(statuses));
        for (review, expected) in [
            (Some("REJECTED"), "review:IN_REVIEW>REJECTED"),
            (Some("IN_REVIEW"), distribution),
            (None, distribution),
        ] {
            let (before, after) = rejection(review);
            let events = change(&before, &after, &config);
            assert_eq!(labels(&events), [expected], "{statuses} {review:?}");
        }
    }
    let (before, after) = rejection(Some("REJECTED"));
    let unrelated = rules(EventFilter::all(), &testflight("[APPROVED]"));
    assert!(change(&before, &after, &unrelated).is_empty());
}

#[test]
fn an_app_rule_decides_whether_the_review_hides_the_distribution_event() {
    let (before, after) = rejection(Some("REJECTED"));
    let only = || EventFilter(BTreeSet::from([EventKind::BetaDistribution]));
    let events = change(&before, &after, &rules(only(), ""));
    let distribution = "external:IN_BETA_REVIEW>BETA_REJECTED";
    assert_eq!(labels(&events), [distribution]);
    let yaml = "apps: {com.example.app: {testflight: {statuses: [REJECTED]}}}";
    let events = change(&before, &after, &rules(only(), yaml));
    assert_eq!(labels(&events), ["review:IN_REVIEW>REJECTED"]);
}

#[test]
fn app_store_statuses_match_their_aliases_and_submissions() {
    for listed in ["READY_FOR_SALE", "READY_FOR_DISTRIBUTION"] {
        let config = rules(none(), &app_store(&format!("[{listed}]")));
        let before = versions(&[("v1", "IN_REVIEW")]);
        for live in ["READY_FOR_SALE", "READY_FOR_DISTRIBUTION"] {
            let events = change(&before, &versions(&[("v1", live)]), &config);
            // The event keeps the state that Apple sent.
            let expected = (Some("IN_REVIEW"), live, EventKind::AppStoreVersion);
            assert_eq!(moves(&events), [expected], "{listed}");
        }
        let rejected = versions(&[("v1", "REJECTED")]);
        assert!(change(&before, &rejected, &config).is_empty());
    }
    let config = rules(none(), &app_store("[UNRESOLVED_ISSUES]"));
    let before = submissions(&[("s1", "IN_REVIEW")]);
    let issue = submissions(&[("s1", "UNRESOLVED_ISSUES")]);
    assert_eq!(change(&before, &issue, &config).len(), 1);
    let complete = submissions(&[("s1", "COMPLETE")]);
    assert!(change(&before, &complete, &config).is_empty());
}

const APP_STORE_ALIASES: [[&str; 2]; 2] = [
    ["READY_FOR_SALE", "READY_FOR_DISTRIBUTION"],
    ["PROCESSING_FOR_APP_STORE", "PROCESSING_FOR_DISTRIBUTION"],
];

#[test]
fn switching_between_app_store_aliases_is_not_a_change() {
    let config = rules(EventFilter::all(), "");
    for [old, new] in APP_STORE_ALIASES {
        for (from, to) in [(old, new), (new, old)] {
            let mut state = NotifyState::default();
            for live in [from, to, from, to] {
                let events = step(&mut state, &versions(&[("v1", live)]), &config);
                assert!(events.is_empty(), "{from} {to}: {events:?}");
            }
            // The baseline follows the name Apple sent last.
            let removed = versions(&[("v1", "REMOVED_FROM_SALE")]);
            let events = step(&mut state, &removed, &config);
            let expected = (Some(to), "REMOVED_FROM_SALE", EventKind::AppStoreVersion);
            assert_eq!(moves(&events), [expected]);
        }
    }
}

#[test]
fn a_move_between_alias_pairs_is_still_reported() {
    let config = rules(EventFilter::all(), "");
    let [ready, processing] = APP_STORE_ALIASES;
    for released in ready {
        for pending in processing {
            for (from, to, kind) in [
                (pending, released, EventKind::AppStoreVersion),
                (released, pending, EventKind::AppStoreVersionMinor),
            ] {
                let before = versions(&[("v1", from)]);
                let events = change(&before, &versions(&[("v1", to)]), &config);
                assert_eq!(moves(&events), [(Some(from), to, kind)]);
            }
        }
    }
}
