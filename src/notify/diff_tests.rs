use super::*;
use crate::notify::{
    config::Destination,
    model::{ApiAppPoll, ApiPollResult, DestinationKind, EventFilter, Locale, ReviewerPollResult},
};
use std::time::Duration;

pub(super) fn config(events: EventFilter) -> NotifyConfig {
    NotifyConfig {
        destinations: vec![Destination::for_test(
            DestinationKind::Slack,
            "https://hooks.slack.com/services/T/B/X",
        )],
        app_ids: Vec::new(),
        locale: Locale::En,
        events,
        status_rules: Default::default(),
        include_message_body: false,
        poll_interval: Duration::from_secs(300),
    }
}

pub(super) fn api(app_id: &str, app: ApiAppPoll) -> PollBundle {
    PollBundle {
        api: Some(ApiPollResult {
            apps: vec![AppMeta {
                id: app_id.into(),
                name: Some(format!("App {app_id}")),
                bundle_id: Some("com.example.app".into()),
            }],
            per_app: BTreeMap::from([(app_id.into(), app)]),
        }),
        reviewer: None,
    }
}

/// Applies one poll with every event allowed and returns the events it queued.
pub(super) fn events_after(state: &mut NotifyState, poll: &PollBundle) -> Vec<NotifyEvent> {
    state.outbox.clear();
    apply_poll(state, poll, &config(EventFilter::all()), 100);
    state.outbox.iter().flat_map(|i| i.events.clone()).collect()
}

fn version(id: &str, state: &str) -> VersionSnap {
    VersionSnap {
        id: id.into(),
        platform: Some("IOS".into()),
        version_string: Some("1.0".into()),
        state: state.into(),
    }
}

pub(super) fn versions(items: &[(&str, &str)]) -> PollBundle {
    let versions = items.iter().map(|(id, state)| version(id, state)).collect();
    let app = ApiAppPoll {
        versions: Some(versions),
        ..ApiAppPoll::default()
    };
    api("1", app)
}

pub(super) fn submissions(items: &[(&str, &str)]) -> PollBundle {
    let submissions = items.iter().map(|(id, state)| SubmissionSnap {
        id: (*id).into(),
        platform: None,
        state: (*state).into(),
        version_id: None,
    });
    let app = ApiAppPoll {
        submissions: Some(submissions.collect()),
        ..ApiAppPoll::default()
    };
    api("1", app)
}

fn message(id: &str, body: &str) -> ReviewerMessageSnap {
    ReviewerMessageSnap {
        id: id.into(),
        thread_id: "t".into(),
        submission_id: "s".into(),
        created_date: Some("2026-01-01T00:00:00Z".into()),
        body_html: Some(body.into()),
        rejection_codes: vec!["2.1".into(), "4.3".into()],
    }
}

fn reviewer(messages: Vec<ReviewerMessageSnap>, auth: ReviewerAuthOutcome) -> PollBundle {
    PollBundle {
        api: None,
        reviewer: Some(ReviewerPollResult {
            apps: Vec::new(),
            messages: BTreeMap::from([("1".into(), messages)]),
            app_status: BTreeMap::new(),
            auth,
        }),
    }
}

fn needs_user(generation: &str) -> PollBundle {
    let auth = ReviewerAuthOutcome::NeedsUser {
        generation: generation.into(),
        reason: Some("two_factor".into()),
    };
    let mut poll = reviewer(Vec::new(), auth);
    poll.reviewer.as_mut().unwrap().messages.clear();
    poll
}

/// `(from, to, kind)` of version and submission events.
pub(super) fn moves(events: &[NotifyEvent]) -> Vec<(Option<&str>, &str, EventKind)> {
    events
        .iter()
        .map(|event| match event {
            NotifyEvent::AppStoreVersion {
                from_state,
                to_state,
                kind,
                ..
            }
            | NotifyEvent::ReviewSubmission {
                from_state,
                to_state,
                kind,
                ..
            } => (from_state.as_deref(), to_state.as_str(), *kind),
            other => panic!("unexpected {other:?}"),
        })
        .collect()
}

#[test]
fn first_complete_read_is_silent_and_an_identical_poll_is_clean() {
    let mut state = NotifyState::default();
    let poll = versions(&[("v1", "REJECTED")]);
    let all = config(EventFilter::all());
    let first = apply_poll(&mut state, &poll, &all, 1);
    assert!(first.dirty);
    assert_eq!(first.enqueued, 0);
    let second = apply_poll(&mut state, &poll, &all, 2);
    assert!(!second.dirty && second.enqueued == 0);
}

#[test]
fn repeated_transitions_notify_every_time() {
    let mut state = NotifyState::default();
    events_after(&mut state, &versions(&[("v1", "IN_REVIEW")]));
    for _ in 0..3 {
        let events = events_after(&mut state, &versions(&[("v1", "REJECTED")]));
        assert_eq!(
            moves(&events),
            [(Some("IN_REVIEW"), "REJECTED", EventKind::AppStoreVersion)]
        );
        let events = events_after(&mut state, &versions(&[("v1", "IN_REVIEW")]));
        assert_eq!(events.len(), 1);
    }
}

#[test]
fn an_item_added_after_an_empty_baseline_notifies() {
    let mut state = NotifyState::default();
    assert!(events_after(&mut state, &versions(&[])).is_empty());
    let events = events_after(&mut state, &versions(&[("v1", "PREPARE_FOR_SUBMISSION")]));
    let minor = EventKind::AppStoreVersionMinor;
    assert_eq!(moves(&events), [(None, "PREPARE_FOR_SUBMISSION", minor)]);
}

#[test]
fn incomplete_or_short_reads_neither_notify_nor_forget() {
    let mut state = NotifyState::default();
    events_after(&mut state, &versions(&[("v1", "IN_REVIEW")]));
    let before = state.clone();
    for poll in [
        PollBundle::default(),
        api("1", ApiAppPoll::default()),
        versions(&[]),
    ] {
        let summary = apply_poll(&mut state, &poll, &config(EventFilter::all()), 1);
        assert!(!summary.dirty);
        assert_eq!(state, before);
    }
    assert!(events_after(&mut state, &versions(&[("v1", "IN_REVIEW")])).is_empty());
    let events = events_after(&mut state, &versions(&[("v1", "REJECTED")]));
    assert_eq!(events.len(), 1);
}

#[test]
fn domains_are_baselined_independently() {
    let mut state = NotifyState::default();
    events_after(&mut state, &versions(&[("v1", "IN_REVIEW")]));
    assert!(state.apps["1"].submissions.is_none());
    assert!(events_after(&mut state, &submissions(&[("s1", "UNRESOLVED_ISSUES")])).is_empty());
    let events = events_after(&mut state, &submissions(&[("s1", "COMPLETE")]));
    let resolved = (
        Some("UNRESOLVED_ISSUES"),
        "COMPLETE",
        EventKind::ReviewSubmission,
    );
    assert_eq!(moves(&events), [resolved]);
    let events = events_after(&mut state, &submissions(&[("s1", "UNRESOLVED_ISSUES")]));
    assert_eq!(moves(&events)[0].2, EventKind::ReviewSubmissionIssue);
}

#[test]
fn unknown_version_states_are_important() {
    for state in ["REJECTED", "READY_FOR_DISTRIBUTION", "SOMETHING_NEW"] {
        assert_eq!(version_kind(state), EventKind::AppStoreVersion);
    }
    let routine = version_kind("WAITING_FOR_REVIEW");
    assert_eq!(routine, EventKind::AppStoreVersionMinor);
}

#[test]
fn a_filtered_event_still_advances_the_baseline() {
    let mut state = NotifyState::default();
    let important = config(EventFilter::important());
    for (current, enqueued) in [
        ("PREPARE_FOR_SUBMISSION", 0),
        ("WAITING_FOR_REVIEW", 0),
        ("IN_REVIEW", 1),
    ] {
        let summary = apply_poll(&mut state, &versions(&[("v1", current)]), &important, 1);
        assert!(summary.dirty);
        assert_eq!(summary.enqueued, enqueued);
    }
    let NotifyEvent::AppStoreVersion { from_state, .. } = &state.outbox[0].events[0] else {
        panic!("unexpected event");
    };
    assert_eq!(from_state.as_deref(), Some("WAITING_FOR_REVIEW"));
}

#[test]
fn one_item_per_destination_and_app_groups_every_source() {
    let mut state = NotifyState::default();
    let mut all = config(EventFilter::all());
    all.destinations.push(Destination::for_test(
        DestinationKind::Discord,
        "https://discord.com/api/webhooks/1/x",
    ));
    let poll = |state: &str, body: &str| {
        let mut poll = versions(&[("v1", state)]);
        let api = poll.api.as_mut().unwrap();
        let second = ApiAppPoll {
            versions: Some(vec![version("v2", state)]),
            ..ApiAppPoll::default()
        };
        api.per_app.insert("2".into(), second);
        poll.reviewer =
            reviewer(vec![message("m1", body)], ReviewerAuthOutcome::VerifiedOk).reviewer;
        poll
    };
    apply_poll(&mut state, &poll("IN_REVIEW", "a"), &all, 1);
    let summary = apply_poll(&mut state, &poll("REJECTED", "b"), &all, 7);
    assert_eq!(summary.enqueued, 4);
    let shape: Vec<_> = state
        .outbox
        .iter()
        .map(|i| (i.app_id.as_deref().unwrap(), i.dest_kind, i.events.len()))
        .collect();
    assert_eq!(
        shape,
        [
            ("1", DestinationKind::Slack, 2),
            ("1", DestinationKind::Discord, 2),
            ("2", DestinationKind::Slack, 1),
            ("2", DestinationKind::Discord, 1),
        ]
    );
    let item = &state.outbox[0];
    assert_eq!(item.app_name.as_deref(), Some("App 1"));
    assert_eq!(
        (item.created_at, item.attempts, item.next_attempt_at),
        (7, 0, 7)
    );
    let ids: BTreeSet<_> = state.outbox.iter().map(|i| &i.delivery_id).collect();
    assert_eq!(ids.len(), 4);
}

#[test]
fn messages_notify_when_new_or_edited_but_not_when_codes_are_reordered() {
    let ok = || ReviewerAuthOutcome::VerifiedOk;
    let mut state = NotifyState::default();
    assert!(events_after(&mut state, &reviewer(vec![message("m1", "a")], ok())).is_empty());
    let mut reordered = message("m1", "a");
    reordered.rejection_codes.reverse();
    assert!(events_after(&mut state, &reviewer(vec![reordered], ok())).is_empty());
    assert!(events_after(&mut state, &reviewer(vec![], ok())).is_empty());
    let poll = reviewer(vec![message("m1", "edited"), message("m2", "new")], ok());
    assert_eq!(events_after(&mut state, &poll).len(), 2);
    assert!(events_after(&mut state, &poll).is_empty());
}

#[test]
fn message_body_is_queued_only_when_disclosed_and_never_in_the_baseline() {
    for disclosed in [false, true] {
        let mut state = NotifyState::default();
        let mut all = config(EventFilter::all());
        all.include_message_body = disclosed;
        let ok = || ReviewerAuthOutcome::VerifiedOk;
        apply_poll(&mut state, &reviewer(vec![], ok()), &all, 1);
        let poll = reviewer(vec![message("m1", "<p>Private words</p>")], ok());
        apply_poll(&mut state, &poll, &all, 2);
        let NotifyEvent::ReviewerMessage { body_excerpt, .. } = &state.outbox[0].events[0] else {
            panic!("unexpected event");
        };
        let expected = disclosed.then_some("Private words");
        assert_eq!(body_excerpt.as_deref(), expected);
        let baseline = serde_json::to_string(&state.apps).unwrap();
        assert!(!baseline.contains("Private words"));
    }
}

#[test]
fn auth_alerts_once_per_generation_until_a_verified_read() {
    let mut state = NotifyState::default();
    let transient = reviewer(vec![], ReviewerAuthOutcome::Transient);
    let verified = reviewer(vec![], ReviewerAuthOutcome::VerifiedOk);
    let first = events_after(&mut state, &needs_user("g1"));
    assert_eq!(first.len(), 1);
    assert_eq!(state.outbox[0].app_id, None);
    assert!(events_after(&mut state, &needs_user("g1")).is_empty());
    assert!(events_after(&mut state, &transient).is_empty());
    assert!(events_after(&mut state, &needs_user("g1")).is_empty());
    assert_eq!(events_after(&mut state, &needs_user("g2")).len(), 1);
    events_after(&mut state, &verified);
    assert_eq!(state.reviewer_auth, ReviewerAuthState::default());
    assert_eq!(events_after(&mut state, &needs_user("g2")).len(), 1);
}

#[test]
fn a_verified_read_withdraws_queued_auth_alerts() {
    let mut state = NotifyState::default();
    let all = config(EventFilter::all());
    let auth = |outcome| reviewer(vec![], outcome);
    apply_poll(&mut state, &versions(&[("v1", "IN_REVIEW")]), &all, 1);
    apply_poll(&mut state, &versions(&[("v1", "REJECTED")]), &all, 2);
    apply_poll(&mut state, &needs_user("g1"), &all, 3);
    apply_poll(&mut state, &needs_user("g2"), &all, 4);
    // One delivery already failed and waits for its retry.
    (state.outbox[1].attempts, state.outbox[1].next_attempt_at) = (3, 900);
    apply_poll(&mut state, &auth(ReviewerAuthOutcome::Transient), &all, 5);
    assert_eq!(state.outbox.len(), 3);

    // With the latch already clear, only the outbox can make the state dirty.
    state.reviewer_auth = ReviewerAuthState::default();
    let kept = state.outbox[0].clone();
    let verified = auth(ReviewerAuthOutcome::VerifiedOk);
    assert!(apply_poll(&mut state, &verified, &all, 6).dirty);
    assert_eq!(state.outbox, [kept]);
    assert!(!apply_poll(&mut state, &verified, &all, 7).dirty);
}

#[test]
fn a_filtered_auth_alert_is_not_latched() {
    let mut state = NotifyState::default();
    let none = config(EventFilter(BTreeSet::new()));
    let summary = apply_poll(&mut state, &needs_user("g1"), &none, 1);
    assert!(!summary.dirty && !state.reviewer_auth.alerted);
    assert_eq!(events_after(&mut state, &needs_user("g1")).len(), 1);
}

#[test]
fn reviewer_status_is_used_only_where_the_api_has_no_read() {
    let status = |state: &str| (vec![version("v1", state)], Vec::new());
    let with_status = |api: PollBundle, state: &str| {
        let mut poll = api;
        let mut result = reviewer(vec![], ReviewerAuthOutcome::VerifiedOk).reviewer;
        result.as_mut().unwrap().app_status = BTreeMap::from([("1".into(), status(state))]);
        poll.reviewer = result;
        poll
    };
    let mut state = NotifyState::default();
    events_after(&mut state, &with_status(PollBundle::default(), "IN_REVIEW"));
    let events = events_after(&mut state, &with_status(PollBundle::default(), "REJECTED"));
    assert_eq!(events.len(), 1);
    let poll = with_status(versions(&[("v1", "REJECTED")]), "IN_REVIEW");
    assert!(events_after(&mut state, &poll).is_empty());
}

#[test]
fn growth_is_bounded_without_forgetting_listed_items() {
    let mut state = NotifyState::default();
    let ids: Vec<String> = (0..MAX_ITEMS_PER_DOMAIN + 20)
        .map(|i| format!("v{i:04}"))
        .collect();
    let all: Vec<_> = ids.iter().map(|id| (id.as_str(), "IN_REVIEW")).collect();
    events_after(&mut state, &versions(&all));
    let count = |state: &NotifyState| state.apps["1"].versions.as_ref().unwrap().len();
    assert_eq!(count(&state), ids.len());
    assert!(events_after(&mut state, &versions(&all)).is_empty());
    events_after(&mut state, &versions(&all[..1]));
    assert_eq!(count(&state), MAX_ITEMS_PER_DOMAIN);
    assert!(events_after(&mut state, &versions(&all[..1])).is_empty());

    for index in 0..MAX_TRACKED_APPS + 5 {
        state.apps.insert(format!("x{index}"), AppState::default());
    }
    events_after(&mut state, &versions(&all[..1]));
    assert_eq!(state.apps.len(), MAX_TRACKED_APPS);
    assert!(state.apps.contains_key("1"));
}
