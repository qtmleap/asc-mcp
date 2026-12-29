//! Build domain: watermark, tracking and TestFlight transitions.
use crate::notify::{
    model::{BuildSnap, EventKind, NotifyEvent},
    state::{BuildDomainState, parse_date},
};
use std::collections::BTreeSet;

/// `review_allowed` tells whether a `BetaReview` event passes the configured filters.
pub(super) fn diff_builds(
    baseline: &mut Option<BuildDomainState>,
    live: &[BuildSnap],
    review_allowed: impl Fn(&NotifyEvent) -> bool,
    events: &mut Vec<NotifyEvent>,
) {
    let initial = baseline.is_none();
    let domain = baseline.get_or_insert_default();
    let watermark = parse_date(domain.watermark.as_deref());
    let mut newest = watermark;
    let mut listed = BTreeSet::new();
    for snap in live {
        if !listed.insert(snap.id.as_str()) {
            continue;
        }
        let uploaded = parse_date(snap.uploaded_date.as_deref());
        if uploaded.is_some() && uploaded > newest {
            newest = uploaded;
            domain.watermark.clone_from(&snap.uploaded_date);
        }
        let known = domain.items.get(&snap.id);
        let next = merge_build(snap, known);
        // An untracked build at or before the watermark is adopted without an event, so a late
        // arrival still reports its later transitions.
        let historical = known.is_none() && uploaded.is_some() && uploaded <= watermark;
        if !initial && !historical {
            build_events(&next, known, &review_allowed, events);
        }
        domain.items.insert(next.id.clone(), next);
    }
    domain
        .items
        .retain(|id, build| listed.contains(id.as_str()) || build.is_unresolved());
    domain.prune();
}

fn merge_build(live: &BuildSnap, known: Option<&BuildSnap>) -> BuildSnap {
    let mut next = live.clone();
    if let Some(known) = known {
        for (new, known) in [
            (&mut next.marketing_version, &known.marketing_version),
            (&mut next.platform, &known.platform),
            (&mut next.uploaded_date, &known.uploaded_date),
            (&mut next.internal_build_state, &known.internal_build_state),
            (&mut next.external_build_state, &known.external_build_state),
            (&mut next.beta_review_state, &known.beta_review_state),
        ] {
            if new.is_none() {
                new.clone_from(known);
            }
        }
    }
    next
}

fn build_events(
    build: &BuildSnap,
    known: Option<&BuildSnap>,
    review_allowed: &impl Fn(&NotifyEvent) -> bool,
    events: &mut Vec<NotifyEvent>,
) {
    let from_state = known.map(|k| k.processing_state.clone());
    let processing = |kind, from_state, expired| NotifyEvent::BuildProcessing {
        kind,
        build_id: build.id.clone(),
        build_version: build.version.clone(),
        marketing_version: build.marketing_version.clone(),
        platform: build.platform.clone(),
        from_state,
        to_state: build.processing_state.clone(),
        expired,
    };
    if from_state.as_ref() != Some(&build.processing_state) {
        let kind = if build.processing_state == "PROCESSING" {
            EventKind::BuildActivity
        } else {
            EventKind::BuildProcessed
        };
        events.push(processing(kind, from_state.clone(), false));
    }
    // Expiry is its own event, so `expired` never hides a processing result.
    if build.expired && !known.is_some_and(|k| k.expired) {
        events.push(processing(EventKind::BuildExpired, from_state, true));
    }

    let mut reported_review = None;
    let from_state = known.and_then(|k| k.beta_review_state.clone());
    if let Some(to_state) = &build.beta_review_state
        && from_state.as_ref() != Some(to_state)
    {
        let event = NotifyEvent::BetaReview {
            build_id: build.id.clone(),
            build_version: build.version.clone(),
            marketing_version: build.marketing_version.clone(),
            platform: build.platform.clone(),
            from_state,
            to_state: to_state.clone(),
        };
        reported_review = review_allowed(&event).then_some(to_state.as_str());
        events.push(event);
    }

    for (audience, to_state, from_state) in [
        (
            "internal",
            &build.internal_build_state,
            known.and_then(|k| k.internal_build_state.clone()),
        ),
        (
            "external",
            &build.external_build_state,
            known.and_then(|k| k.external_build_state.clone()),
        ),
    ] {
        if let Some(to_state) = to_state
            && from_state.as_ref() != Some(to_state)
            && !reported_elsewhere(to_state, reported_review)
        {
            events.push(NotifyEvent::BetaDistribution {
                build_id: build.id.clone(),
                build_version: build.version.clone(),
                marketing_version: build.marketing_version.clone(),
                platform: build.platform.clone(),
                audience: audience.to_owned(),
                from_state,
                to_state: to_state.clone(),
            });
        }
    }
}

/// Distribution states that only repeat a `BuildProcessing` or `BetaReview` event. Without this,
/// every upload and expiry would also raise important events.
///
/// `reported_review` is the review state this poll reports for the build. A review state that is
/// missing, stale or filtered out reports nothing, so the distribution state must.
fn reported_elsewhere(state: &str, reported_review: Option<&str>) -> bool {
    let review = match state {
        "PROCESSING" | "EXPIRED" => return true,
        "WAITING_FOR_BETA_REVIEW" => "WAITING_FOR_REVIEW",
        "IN_BETA_REVIEW" => "IN_REVIEW",
        "BETA_REJECTED" => "REJECTED",
        "BETA_APPROVED" => "APPROVED",
        _ => return false,
    };
    reported_review == Some(review)
}
