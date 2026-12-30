use super::*;
use crate::notify::{
    config::Destination,
    model::{ApiAppPoll, ApiPollResult, DestinationKind, EventFilter, Locale, ReviewerPollResult},
    poll_api::REVIEW_WINDOW_SIZE,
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

fn review(id: &str, rating: u8, body: &str) -> CustomerReviewSnap {
    CustomerReviewSnap {
        id: id.into(),
        rating,
        title: Some("Private title".into()),
        body: Some(body.into()),
        territory: Some("JPN".into()),
        created_date: Some("2026-06-01T00:00:00Z".into()),
    }
}

/// A review of the given minute, so that a higher number is newer.
fn review_at(minute: usize) -> CustomerReviewSnap {
    let (hour, rest) = (minute / 60, minute % 60);
    CustomerReviewSnap {
        created_date: Some(format!("2026-06-01T{hour:02}:{rest:02}:00Z")),
        // The ID order is the reverse of the age order.
        ..review(&format!("r{:04}", 9999 - minute), 5, "body")
    }
}

/// One read of the review window, which is full once it has that many rows.
fn reviews(items: Vec<CustomerReviewSnap>) -> PollBundle {
    let app = ApiAppPoll {
        customer_reviews_saturated: items.len() >= REVIEW_WINDOW_SIZE,
        customer_reviews: Some(items),
        ..ApiAppPoll::default()
    };
    api("1", app)
}

/// `(review ID, rating, previous rating)` of customer review events.
fn rated(events: &[NotifyEvent]) -> Vec<(&str, u8, Option<u8>)> {
    events
        .iter()
        .map(|event| match event {
            NotifyEvent::CustomerReview {
                review_id,
                rating,
                previous_rating,
                ..
            } => (review_id.as_str(), *rating, *previous_rating),
            other => panic!("unexpected {other:?}"),
        })
        .collect()
}

fn known_reviews(state: &NotifyState) -> &BTreeMap<String, CustomerReviewBaselineEntry> {
    state.apps["1"].customer_reviews.as_ref().unwrap()
}

#[test]
fn customer_reviews_are_seeded_silently_then_new_and_edited_ones_notify() {
    // An app known from before customer reviews were polled has no baseline for them.
    let mut state = NotifyState::default();
    events_after(&mut state, &versions(&[("v1", "IN_REVIEW")]));
    assert_eq!(state.apps["1"].customer_reviews, None);

    let seed = reviews(vec![review("r1", 1, "bad"), review("r2", 3, "fine")]);
    assert!(events_after(&mut state, &seed).is_empty());
    assert_eq!(known_reviews(&state).len(), 2);
    let again = apply_poll(&mut state, &seed, &config(EventFilter::all()), 1);
    assert!(!again.dirty && again.enqueued == 0);

    let poll = reviews(vec![
        review("r3", 5, "new"),
        review("r3", 2, "a repeated row of an overlapping page"),
        review("r1", 5, "bad"),
        review("r2", 3, "fine, edited"),
    ]);
    let events = events_after(&mut state, &poll);
    let expected = [("r3", 5, None), ("r1", 5, Some(1)), ("r2", 3, Some(3))];
    assert_eq!(rated(&events), expected);
    assert!(events_after(&mut state, &poll).is_empty());
    // A review that is no longer listed is not new when it returns.
    assert!(events_after(&mut state, &reviews(vec![])).is_empty());
    assert!(events_after(&mut state, &poll).is_empty());
}

#[test]
fn the_first_review_of_an_app_without_any_notifies() {
    let mut state = NotifyState::default();
    let first = apply_poll(&mut state, &reviews(vec![]), &config(EventFilter::all()), 1);
    assert!(first.dirty && first.enqueued == 0);
    assert!(known_reviews(&state).is_empty());
    let events = events_after(&mut state, &reviews(vec![review("r1", 5, "a")]));
    assert_eq!(rated(&events), [("r1", 5, None)]);
}

#[test]
fn review_text_is_queued_only_when_disclosed_and_never_in_the_baseline() {
    for disclosed in [false, true] {
        let mut state = NotifyState::default();
        let mut all = config(EventFilter::all());
        all.include_message_body = disclosed;
        apply_poll(&mut state, &reviews(vec![]), &all, 1);
        let long = format!("Private words\n{}", "x".repeat(MAX_EXCERPT_CHARS));
        let mut blank = review("r2", 5, "\u{202E}");
        blank.title = None;
        let poll = reviews(vec![review("r1", 5, &long), blank]);
        apply_poll(&mut state, &poll, &all, 2);
        let excerpts: Vec<_> = state.outbox[0]
            .events
            .iter()
            .map(|event| match event {
                NotifyEvent::CustomerReview {
                    title_excerpt,
                    body_excerpt,
                    ..
                } => (title_excerpt.as_deref(), body_excerpt.as_deref()),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(excerpts[0].0, disclosed.then_some("Private title"));
        assert_eq!(excerpts[0].1.is_some(), disclosed);
        if let Some(body) = excerpts[0].1 {
            assert!(body.starts_with("Private words x"));
            assert_eq!(body.chars().count(), MAX_EXCERPT_CHARS);
        }
        assert_eq!(excerpts[1], (None, None));
        let baseline = serde_json::to_string(&state.apps).unwrap();
        assert!(!baseline.contains("Private"), "{baseline}");
        let outbox = serde_json::to_string(&state.outbox).unwrap();
        assert_eq!(outbox.contains("Private"), disclosed);
    }
}

#[test]
fn an_old_review_that_moves_into_a_full_window_is_not_new() {
    let window =
        |minutes: std::ops::Range<usize>| -> Vec<_> { minutes.rev().map(review_at).collect() };
    let mut state = NotifyState::default();
    events_after(&mut state, &reviews(window(10..10 + REVIEW_WINDOW_SIZE)));
    // The newest review was deleted, so one from before the window appears.
    let shifted = reviews(window(9..9 + REVIEW_WINDOW_SIZE));
    assert!(events_after(&mut state, &shifted).is_empty());
    let mut old = review_at(9);
    assert!(known_reviews(&state).contains_key(&old.id));
    // It is tracked from then on, and a newer review still notifies.
    old.rating = 1;
    let events = events_after(&mut state, &reviews(vec![review_at(500), old.clone()]));
    let new = review_at(500).id;
    let expected = [(new.as_str(), 5, None), (old.id.as_str(), 1, Some(5))];
    assert_eq!(rated(&events), expected);

    // Below a full window every review is known, so an old date only means a late arrival.
    let mut state = NotifyState::default();
    events_after(&mut state, &reviews(window(10..9 + REVIEW_WINDOW_SIZE)));
    let events = events_after(&mut state, &reviews(vec![review_at(9)]));
    assert_eq!(events.len(), 1);
}

#[test]
fn overlapping_pages_that_fill_the_window_keep_the_floor() {
    let window =
        |minutes: std::ops::Range<usize>| -> Vec<_> { minutes.rev().map(review_at).collect() };
    let mut state = NotifyState::default();
    // Two full pages that share one review.
    let mut pages = window(10..9 + REVIEW_WINDOW_SIZE);
    pages.insert(50, pages[49].clone());
    assert_eq!(pages.len(), REVIEW_WINDOW_SIZE);
    events_after(&mut state, &reviews(pages));
    assert_eq!(known_reviews(&state).len(), REVIEW_WINDOW_SIZE - 1);
    assert!(state.apps["1"].customer_reviews_saturated);

    // A short read does not make the baseline complete.
    assert!(events_after(&mut state, &reviews(vec![])).is_empty());
    let shifted = reviews(window(8..8 + REVIEW_WINDOW_SIZE));
    assert!(events_after(&mut state, &shifted).is_empty());
    let new = review_at(500);
    let events = events_after(&mut state, &reviews(vec![new.clone()]));
    assert_eq!(rated(&events), [(new.id.as_str(), 5, None)]);
}

#[test]
fn turning_customer_reviews_off_forgets_them_but_a_failed_read_does_not() {
    let mut state = NotifyState::default();
    let on = config(EventFilter::all());
    let off = config(EventFilter([EventKind::AppStoreVersion].into()));
    // The other domains are read, the reviews are not.
    let unread = versions(&[("v1", "IN_REVIEW")]);
    let seed: Vec<_> = (0..REVIEW_WINDOW_SIZE).map(review_at).collect();
    apply_poll(&mut state, &unread, &on, 1);
    apply_poll(&mut state, &reviews(seed), &on, 2);
    let seeded = state.apps["1"].clone();
    assert!(seeded.customer_reviews.is_some() && seeded.customer_reviews_saturated);

    for failed in [&unread, &PollBundle::default()] {
        assert!(!apply_poll(&mut state, failed, &on, 3).dirty);
        assert_eq!(state.apps["1"], seeded);
    }
    let changed = |rating| reviews(vec![review("new", rating, "a"), review_at(1)]);
    let after_failure = apply_poll(&mut state.clone(), &changed(5), &on, 4);
    assert_eq!(after_failure.enqueued, 1);

    // Also for an app that this tick could not read at all.
    state.apps.insert("2".into(), seeded.clone());
    assert!(apply_poll(&mut state, &unread, &off, 5).dirty);
    for app in state.apps.values() {
        assert_eq!(app.customer_reviews, None);
        assert!(!app.customer_reviews_saturated);
        assert_eq!(app.versions, seeded.versions);
    }
    assert!(!apply_poll(&mut state, &unread, &off, 6).dirty);

    // On again: everything that changed in between is recorded silently.
    let reseeded = apply_poll(&mut state, &changed(5), &on, 7);
    assert!(reseeded.dirty && reseeded.enqueued == 0);
    assert_eq!(known_reviews(&state).len(), 2);
    assert_eq!(apply_poll(&mut state, &changed(1), &on, 8).enqueued, 1);
}

#[test]
fn a_review_edited_back_and_forth_ends_on_its_last_revision() {
    let mut state = NotifyState::default();
    let all = config(EventFilter::all());
    apply_poll(&mut state, &reviews(vec![]), &all, 1);
    for (now, rating) in [(2, 1), (3, 5), (4, 1), (5, 5)] {
        let poll = reviews(vec![review("r1", rating, "a")]);
        assert_eq!(apply_poll(&mut state, &poll, &all, now).enqueued, 1);
    }
    let pending: Vec<_> = state.outbox.iter().flat_map(|i| i.events.clone()).collect();
    let expected = [
        ("r1", 1, None),
        ("r1", 5, Some(1)),
        ("r1", 1, Some(5)),
        ("r1", 5, Some(1)),
    ];
    assert_eq!(rated(&pending), expected);
}

#[test]
fn a_review_revision_is_not_queued_twice_in_a_row_for_a_destination() {
    let mut state = NotifyState::default();
    let mut all = config(EventFilter::all());
    let poll = |rating| reviews(vec![review("r1", rating, "a")]);
    apply_poll(&mut state, &poll(1), &all, 1);
    let before = state.apps.clone();
    assert_eq!(apply_poll(&mut state, &poll(5), &all, 2).enqueued, 1);

    // The older baseline makes the same edit show up again.
    state.apps = before.clone();
    let repeated = apply_poll(&mut state, &poll(5), &all, 3);
    assert!(repeated.dirty && repeated.enqueued == 0);
    assert_eq!(state.outbox.len(), 1);

    // Only the repeated edit is left out, also once another review waits behind it.
    let both = reviews(vec![review("r1", 5, "a"), review("r2", 3, "b")]);
    state.apps = before.clone();
    assert_eq!(apply_poll(&mut state, &both, &all, 4).enqueued, 1);
    assert_eq!(rated(&state.outbox[1].events), [("r2", 3, None)]);
    state.apps = before.clone();
    assert_eq!(apply_poll(&mut state, &poll(5), &all, 5).enqueued, 0);

    // A destination without the pending revision still gets it.
    all.destinations.push(Destination::for_test(
        DestinationKind::Discord,
        "https://discord.com/api/webhooks/1/x",
    ));
    state.apps = before;
    assert_eq!(apply_poll(&mut state, &poll(5), &all, 6).enqueued, 1);
    let added = state.outbox.last().unwrap();
    assert_eq!(added.dest_kind, DestinationKind::Discord);
    // Once delivered, a revision may be queued again.
    state.outbox.clear();
    apply_poll(&mut state, &poll(1), &all, 7);
    assert_eq!(state.outbox.len(), 2);
}

#[test]
fn customer_review_growth_evicts_the_oldest_unlisted_first() {
    let mut state = NotifyState::default();
    let mut all: Vec<_> = (0..MAX_ITEMS_PER_DOMAIN + 2).map(review_at).collect();
    all[1].created_date = None;
    events_after(&mut state, &reviews(all.clone()));
    assert_eq!(known_reviews(&state).len(), all.len());

    // The oldest review is still listed, and the undated one counts as the newest.
    events_after(&mut state, &reviews(vec![all[0].clone()]));
    let known = known_reviews(&state);
    assert_eq!(known.len(), MAX_ITEMS_PER_DOMAIN);
    assert!(known.contains_key(&all[0].id) && known.contains_key(&all[1].id));
    assert!(!known.contains_key(&all[2].id) && !known.contains_key(&all[3].id));
    assert!(known.contains_key(&all[4].id));
}
