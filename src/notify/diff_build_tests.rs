use super::tests::{api, config, events_after};
use super::*;
use crate::notify::model::{ApiAppPoll, EventFilter};

pub(super) fn build(id: &str, day: u32, processing: &str) -> BuildSnap {
    BuildSnap {
        id: id.into(),
        version: "42".into(),
        marketing_version: Some("1.0".into()),
        platform: Some("IOS".into()),
        uploaded_date: Some(format!("2026-01-{day:02}T00:00:00Z")),
        processing_state: processing.into(),
        expired: false,
        internal_build_state: None,
        external_build_state: None,
        beta_review_state: None,
    }
}

pub(super) fn poll(builds: &[BuildSnap]) -> PollBundle {
    api(
        "1",
        ApiAppPoll {
            builds: Some(builds.to_vec()),
            ..ApiAppPoll::default()
        },
    )
}

/// `label:from>to` for every event.
pub(super) fn labels(events: &[NotifyEvent]) -> Vec<String> {
    let line = |label: &str, from: &Option<String>, to: &str| {
        format!("{label}:{}>{to}", from.as_deref().unwrap_or("-"))
    };
    events
        .iter()
        .map(|event| match event {
            NotifyEvent::BuildProcessing {
                expired: true,
                kind: EventKind::BuildExpired,
                ..
            } => "expired".to_owned(),
            NotifyEvent::BuildProcessing {
                kind,
                from_state,
                to_state,
                ..
            } => line(kind.as_str(), from_state, to_state),
            NotifyEvent::BetaReview {
                from_state,
                to_state,
                ..
            } => line("review", from_state, to_state),
            NotifyEvent::BetaDistribution {
                audience,
                from_state,
                to_state,
                ..
            } => line(audience, from_state, to_state),
            other => panic!("unexpected {other:?}"),
        })
        .collect()
}

/// `all` plus build expiry, which has to be named.
fn with_expiry() -> EventFilter {
    let mut filter = EventFilter::all();
    filter.0.insert(EventKind::BuildExpired);
    filter
}

fn events_with(
    state: &mut NotifyState,
    poll: &PollBundle,
    filter: EventFilter,
) -> Vec<NotifyEvent> {
    state.outbox.clear();
    apply_poll(state, poll, &config(filter), 100);
    let items = state.outbox.iter();
    items.flat_map(|item| item.events.clone()).collect()
}

fn tracked(state: &NotifyState) -> Vec<&str> {
    let builds = state.apps["1"].builds.as_ref().unwrap();
    builds.items.keys().map(String::as_str).collect()
}

fn watermark(state: &NotifyState) -> Option<&str> {
    let builds = state.apps["1"].builds.as_ref().unwrap();
    builds.watermark.as_deref()
}

#[test]
fn baseline_is_silent_then_a_newer_build_notifies_through_processing() {
    let mut state = NotifyState::default();
    let old = build("old", 1, "VALID");
    assert!(events_after(&mut state, &poll(std::slice::from_ref(&old))).is_empty());
    let events = events_after(
        &mut state,
        &poll(&[build("b", 2, "PROCESSING"), old.clone()]),
    );
    assert_eq!(labels(&events), ["build_activity:->PROCESSING"]);
    assert_eq!(watermark(&state), Some("2026-01-02T00:00:00Z"));
    let events = events_after(&mut state, &poll(&[build("b", 2, "VALID"), old]));
    assert_eq!(labels(&events), ["build_processed:PROCESSING>VALID"]);
}

#[test]
fn first_ever_build_after_an_empty_baseline_notifies() {
    let mut state = NotifyState::default();
    assert!(events_after(&mut state, &poll(&[])).is_empty());
    assert_eq!(watermark(&state), None);
    let events = events_after(&mut state, &poll(&[build("b", 1, "VALID")]));
    assert_eq!(labels(&events), ["build_processed:->VALID"]);
}

#[test]
fn an_undated_new_build_notifies_once() {
    let mut state = NotifyState::default();
    events_after(&mut state, &poll(&[build("old", 1, "VALID")]));
    let mut undated = build("b", 1, "PROCESSING");
    undated.uploaded_date = None;
    assert_eq!(
        events_after(&mut state, &poll(std::slice::from_ref(&undated))).len(),
        1
    );
    assert!(events_after(&mut state, &poll(&[undated])).is_empty());
}

#[test]
fn historical_builds_are_adopted_silently_but_later_changes_notify() {
    let mut state = NotifyState::default();
    events_after(&mut state, &poll(&[build("new", 9, "VALID")]));
    let late = |processing: &str| poll(&[build("new", 9, "VALID"), build("late", 9, processing)]);
    assert!(events_after(&mut state, &late("PROCESSING")).is_empty());
    let events = events_after(&mut state, &late("INVALID"));
    assert_eq!(labels(&events), ["build_processed:PROCESSING>INVALID"]);
}

#[test]
fn watermark_compares_instants_and_never_moves_back() {
    let mut state = NotifyState::default();
    let mut base = build("base", 1, "VALID");
    base.uploaded_date = Some("2026-01-02T00:00:00-08:00".into());
    events_after(&mut state, &poll(&[base]));
    // Later as text, earlier as an instant.
    let mut earlier = build("earlier", 1, "VALID");
    earlier.uploaded_date = Some("2026-01-02T07:59:00Z".into());
    assert!(events_after(&mut state, &poll(&[earlier])).is_empty());
    assert_eq!(watermark(&state), Some("2026-01-02T00:00:00-08:00"));
}

#[test]
fn off_page_builds_are_kept_only_while_unresolved() {
    let mut state = NotifyState::default();
    let page = [build("done", 1, "VALID"), build("pending", 2, "PROCESSING")];
    events_after(&mut state, &poll(&page));
    let next = build("next", 3, "VALID");
    events_after(&mut state, &poll(std::slice::from_ref(&next)));
    assert_eq!(tracked(&state), ["next", "pending"]);
    // The pruned build returning to the page is not new.
    let events = events_after(&mut state, &poll(&[next, build("done", 1, "VALID")]));
    assert!(events.is_empty());
    let events = events_after(&mut state, &poll(&[build("pending", 2, "VALID")]));
    assert_eq!(labels(&events), ["build_processed:PROCESSING>VALID"]);
}

#[test]
fn beta_review_and_distribution_transitions_recur() {
    let mut state = NotifyState::default();
    let mut b = build("b", 1, "VALID");
    b.internal_build_state = Some("READY_FOR_BETA_TESTING".into());
    b.external_build_state = Some("READY_FOR_BETA_SUBMISSION".into());
    events_after(&mut state, &poll(std::slice::from_ref(&b)));
    let mut step =
        |b: &BuildSnap| labels(&events_after(&mut state, &poll(std::slice::from_ref(b))));

    b.internal_build_state = Some("IN_BETA_TESTING".into());
    assert_eq!(
        step(&b),
        ["internal:READY_FOR_BETA_TESTING>IN_BETA_TESTING"]
    );
    // The external state repeats the review state, so only the review is reported.
    b.beta_review_state = Some("REJECTED".into());
    b.external_build_state = Some("BETA_REJECTED".into());
    assert_eq!(step(&b), ["review:->REJECTED"]);
    b.beta_review_state = Some("WAITING_FOR_REVIEW".into());
    b.external_build_state = Some("WAITING_FOR_BETA_REVIEW".into());
    assert_eq!(step(&b), ["review:REJECTED>WAITING_FOR_REVIEW"]);
    b.beta_review_state = Some("REJECTED".into());
    b.external_build_state = Some("BETA_REJECTED".into());
    assert_eq!(step(&b), ["review:WAITING_FOR_REVIEW>REJECTED"]);
    b.beta_review_state = Some("APPROVED".into());
    b.external_build_state = Some("IN_BETA_TESTING".into());
    assert_eq!(
        step(&b),
        [
            "review:REJECTED>APPROVED",
            "external:BETA_REJECTED>IN_BETA_TESTING"
        ]
    );
    b.internal_build_state = Some("READY_FOR_BETA_TESTING".into());
    assert_eq!(
        step(&b),
        ["internal:IN_BETA_TESTING>READY_FOR_BETA_TESTING"]
    );
    b.internal_build_state = Some("IN_BETA_TESTING".into());
    assert_eq!(
        step(&b),
        ["internal:READY_FOR_BETA_TESTING>IN_BETA_TESTING"]
    );
}

#[test]
fn external_review_states_are_reported_when_the_submission_is_absent() {
    let mut state = NotifyState::default();
    let mut b = build("b", 1, "VALID");
    events_after(&mut state, &poll(std::slice::from_ref(&b)));
    b.external_build_state = Some("BETA_REJECTED".into());
    let events = events_after(&mut state, &poll(&[b]));
    assert_eq!(labels(&events), ["external:->BETA_REJECTED"]);
}

#[test]
fn external_review_states_are_reported_unless_the_same_review_event_is() {
    let rejected = |review: Option<&str>| {
        let mut b = build("b", 1, "VALID");
        b.external_build_state = Some("BETA_REJECTED".into());
        b.beta_review_state = review.map(Into::into);
        poll(&[b])
    };
    let mut baseline = NotifyState::default();
    let mut b = build("b", 1, "VALID");
    b.external_build_state = Some("IN_BETA_REVIEW".into());
    b.beta_review_state = Some("IN_REVIEW".into());
    events_after(&mut baseline, &poll(&[b]));

    // The review state is left out, stale, or moved to something else.
    let distribution = "external:IN_BETA_REVIEW>BETA_REJECTED";
    for (review, expected) in [
        (None, vec![distribution]),
        (Some("IN_REVIEW"), vec![distribution]),
        (
            Some("APPROVED"),
            vec!["review:IN_REVIEW>APPROVED", distribution],
        ),
        (Some("REJECTED"), vec!["review:IN_REVIEW>REJECTED"]),
    ] {
        let mut state = baseline.clone();
        let events = events_after(&mut state, &rejected(review));
        assert_eq!(labels(&events), expected, "{review:?}");
        assert!(events_after(&mut state, &rejected(review)).is_empty());
    }

    // A filtered-out review event reports nothing, so it must not hide the distribution event.
    let only = config(EventFilter(BTreeSet::from([EventKind::BetaDistribution])));
    let mut state = baseline;
    apply_poll(&mut state, &rejected(Some("REJECTED")), &only, 2);
    assert_eq!(state.outbox.len(), 1);
    assert_eq!(labels(&state.outbox[0].events), [distribution]);
}

#[test]
fn omitted_related_states_do_not_repeat_events_when_they_return() {
    let mut state = NotifyState::default();
    let mut full = build("b", 1, "VALID");
    full.internal_build_state = Some("IN_BETA_TESTING".into());
    full.external_build_state = Some("IN_BETA_TESTING".into());
    full.beta_review_state = Some("APPROVED".into());
    events_after(&mut state, &poll(std::slice::from_ref(&full)));
    let mut bare = build("b", 1, "VALID");
    bare.marketing_version = None;
    assert!(events_after(&mut state, &poll(&[bare])).is_empty());
    assert!(events_after(&mut state, &poll(&[full])).is_empty());
}

#[test]
fn uploads_and_expiry_are_not_important() {
    let mut state = NotifyState::default();
    let important = config(EventFilter::important());
    apply_poll(&mut state, &poll(&[]), &important, 1);
    let mut b = build("b", 1, "PROCESSING");
    b.internal_build_state = Some("PROCESSING".into());
    b.external_build_state = Some("PROCESSING".into());
    let summary = apply_poll(&mut state, &poll(std::slice::from_ref(&b)), &important, 2);
    assert!(summary.dirty);
    assert_eq!(summary.enqueued, 0);

    b.processing_state = "VALID".into();
    let events = events_after(&mut state, &poll(std::slice::from_ref(&b)));
    assert_eq!(labels(&events), ["build_processed:PROCESSING>VALID"]);
    state.outbox.clear();
    b.expired = true;
    b.internal_build_state = Some("EXPIRED".into());
    b.external_build_state = Some("EXPIRED".into());
    let expired = poll(std::slice::from_ref(&b));
    // Filtered out, expiry still moves the baseline, so opting in later does not replay it.
    for preset in [EventFilter::important(), EventFilter::all()] {
        let mut filtered = state.clone();
        let summary = apply_poll(&mut filtered, &expired, &config(preset), 3);
        assert!(summary.dirty);
        assert_eq!(summary.enqueued, 0);
        assert!(events_with(&mut filtered, &expired, with_expiry()).is_empty());
    }
    let named = EventKind::parse("build_expired").unwrap();
    let only = EventFilter(BTreeSet::from([named]));
    let events = events_with(&mut state, &expired, only);
    assert_eq!(labels(&events), ["expired"]);
    assert_eq!(events[0].kind(), EventKind::BuildExpired);
}

#[test]
fn a_build_already_expired_on_the_baseline_stays_silent() {
    let mut state = NotifyState::default();
    let mut b = build("b", 1, "VALID");
    b.expired = true;
    let page = poll(&[b]);
    assert!(events_with(&mut state, &page, with_expiry()).is_empty());
    assert!(events_with(&mut state, &page, with_expiry()).is_empty());
}

#[test]
fn expiry_does_not_hide_a_processing_result() {
    let mut state = NotifyState::default();
    events_after(&mut state, &poll(&[build("b", 1, "PROCESSING")]));
    let mut b = build("b", 1, "VALID");
    b.expired = true;
    let page = poll(&[b]);
    for preset in [EventFilter::important(), EventFilter::all()] {
        let events = events_with(&mut state.clone(), &page, preset);
        assert_eq!(labels(&events), ["build_processed:PROCESSING>VALID"]);
    }
    let events = events_with(&mut state, &page, with_expiry());
    assert_eq!(
        labels(&events),
        ["build_processed:PROCESSING>VALID", "expired"]
    );
    assert!(matches!(
        events[0],
        NotifyEvent::BuildProcessing { expired: false, .. }
    ));
}

#[test]
fn an_oversized_batch_keeps_important_events_first() {
    let mut state = NotifyState::default();
    let page = |processing: &str| {
        let builds: Vec<_> = (0..100)
            .map(|i| {
                let mut b = build(&format!("b{i:03}"), 2, processing);
                b.expired = true;
                b.internal_build_state = Some("IN_BETA_TESTING".into());
                b
            })
            .collect();
        poll(&builds)
    };
    events_after(&mut state, &poll(&[build("old", 1, "VALID")]));
    // Naming expiry makes 300 events, of which only the 100 expiries are not important.
    let events = events_with(&mut state, &page("VALID"), with_expiry());
    assert_eq!(events.len(), MAX_EVENTS_PER_ITEM);
    assert!(events.iter().all(|event| event.kind().is_important()));
}
