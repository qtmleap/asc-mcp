//! Compares one poll with the committed baselines and queues what changed.
//!
//! Only complete reads reach a baseline. An item missing from a read is kept, not treated as
//! removed, so a short response can neither notify nor make the item look new when it returns.
use super::{
    config::NotifyConfig,
    model::{
        AppMeta, BuildSnap, CustomerReviewSnap, EventKind, MAX_APPS, MAX_EXCERPT_CHARS,
        MAX_REVIEW_TITLE_CHARS, NotifyEvent, PollBundle, ReviewerAuthOutcome, ReviewerMessageSnap,
        SubmissionSnap, VersionSnap, html_to_plain_excerpt, plain_text_excerpt,
    },
    rules::StatusDomain,
    state::{
        AppState, CustomerReviewBaselineEntry, MessageBaselineEntry, NotifyState, OutboxItem,
        ReviewerAuthState, parse_date,
    },
};
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

mod builds;

/// Items kept per domain once they are no longer listed. Listed items are always kept.
const MAX_ITEMS_PER_DOMAIN: usize = 500;
/// Apps kept once they are no longer polled.
const MAX_TRACKED_APPS: usize = 2 * MAX_APPS;
/// One message shows far fewer; this only bounds a pathological tick.
const MAX_EVENTS_PER_ITEM: usize = 200;

pub struct DiffSummary {
    pub dirty: bool,
    pub enqueued: usize,
}

/// Updates baselines (silently on a domain's first complete read) and the auth latch, then queues
/// one item per destination and app for the events `config` allows.
pub fn apply_poll(
    state: &mut NotifyState,
    poll: &PollBundle,
    config: &NotifyConfig,
    now: i64,
) -> DiffSummary {
    let mut dirty = false;
    let mut batches: Vec<(Option<String>, Vec<NotifyEvent>)> = Vec::new();

    let polled = polled_apps(poll);
    for (app_id, reads) in &polled {
        let mut app = state.apps.get(*app_id).cloned().unwrap_or_default();
        for meta in &reads.meta {
            keep_known(&mut app.name, &meta.name);
            keep_known(&mut app.bundle_id, &meta.bundle_id);
        }
        let events = diff_app(&mut app, reads, config);
        if state.apps.get(*app_id) != Some(&app) {
            state.apps.insert((*app_id).to_owned(), app);
            dirty = true;
        }
        batches.push((Some((*app_id).to_owned()), events));
    }
    // Reviews are not read while the event is off, so a kept baseline would report everything
    // missed in between once it is on again. A failed read while it is on keeps the baseline.
    if !config.events.allows(EventKind::CustomerReview) {
        for app in state.apps.values_mut() {
            dirty |= app.forget_customer_reviews();
        }
    }
    dirty |= forget_stale_apps(state, |id| polled.contains_key(id));

    if let Some(reviewer) = &poll.reviewer {
        let allowed = config.events.allows(EventKind::ReviewerAuthRequired);
        let before = state.reviewer_auth.clone();
        let event = diff_auth(&mut state.reviewer_auth, &reviewer.auth, allowed);
        dirty |= state.reviewer_auth != before;
        if reviewer.auth == ReviewerAuthOutcome::VerifiedOk {
            dirty |= withdraw_auth_alerts(state);
        }
        batches.push((None, event.into_iter().collect()));
    }

    let mut enqueued = 0;
    for (app_id, events) in batches {
        enqueued += enqueue(state, config, app_id, events, now);
    }
    DiffSummary {
        dirty: dirty || enqueued > 0,
        enqueued,
    }
}

/// The complete reads of one app in this poll, from whichever source supplied them.
#[derive(Default)]
struct AppReads<'a> {
    meta: Vec<&'a AppMeta>,
    versions: Option<&'a [VersionSnap]>,
    submissions: Option<&'a [SubmissionSnap]>,
    builds: Option<&'a [BuildSnap]>,
    messages: Option<&'a [ReviewerMessageSnap]>,
    /// With whether the read filled its window.
    customer_reviews: Option<(&'a [CustomerReviewSnap], bool)>,
}

fn polled_apps(poll: &PollBundle) -> BTreeMap<&str, AppReads<'_>> {
    let mut apps: BTreeMap<&str, AppReads<'_>> = BTreeMap::new();
    // The reviewer goes first so public API reads and names win.
    if let Some(reviewer) = &poll.reviewer {
        for (id, (versions, submissions)) in &reviewer.app_status {
            let reads = apps.entry(id).or_default();
            reads.versions = Some(versions);
            reads.submissions = Some(submissions);
        }
        for (id, messages) in &reviewer.messages {
            apps.entry(id).or_default().messages = Some(messages);
        }
    }
    if let Some(api) = &poll.api {
        for (id, app) in &api.per_app {
            if app.versions.is_none()
                && app.submissions.is_none()
                && app.builds.is_none()
                && app.customer_reviews.is_none()
            {
                continue;
            }
            let reads = apps.entry(id).or_default();
            reads.versions = app.versions.as_deref().or(reads.versions);
            reads.submissions = app.submissions.as_deref().or(reads.submissions);
            reads.builds = app.builds.as_deref();
            let saturated = app.customer_reviews_saturated;
            reads.customer_reviews = app.customer_reviews.as_deref().map(|r| (r, saturated));
        }
    }
    let reviewer = poll.reviewer.iter().flat_map(|reviewer| &reviewer.apps);
    let api = poll.api.iter().flat_map(|api| &api.apps);
    for meta in reviewer.chain(api) {
        if let Some(reads) = apps.get_mut(meta.id.as_str()) {
            reads.meta.push(meta);
        }
    }
    apps
}

/// A missing value means the response left it out, so the known one stays.
fn keep_known(known: &mut Option<String>, new: &Option<String>) {
    if new.is_some() {
        known.clone_from(new);
    }
}

fn or_known(new: &Option<String>, known: Option<&Option<String>>) -> Option<String> {
    new.clone().or_else(|| known.cloned().flatten())
}

fn diff_app(app: &mut AppState, reads: &AppReads<'_>, config: &NotifyConfig) -> Vec<NotifyEvent> {
    let mut events = Vec::new();
    if let Some(live) = reads.versions {
        let id = |v: &VersionSnap| v.id.clone();
        diff_domain(&mut app.versions, live, id, &mut events, diff_version);
    }
    if let Some(live) = reads.submissions {
        let id = |s: &SubmissionSnap| s.id.clone();
        diff_domain(&mut app.submissions, live, id, &mut events, diff_submission);
    }
    if let Some(live) = reads.builds {
        let bundle_id = app.bundle_id.as_deref();
        let review_allowed = |event: &NotifyEvent| config.allows_event(bundle_id, event);
        builds::diff_builds(&mut app.builds, live, review_allowed, &mut events);
    }
    if let Some(live) = reads.messages {
        let id = |m: &ReviewerMessageSnap| m.id.clone();
        diff_domain(
            &mut app.reviewer_messages,
            live,
            id,
            &mut events,
            |message, known| diff_message(message, known, config.include_message_body),
        );
    }
    if let Some((live, saturated)) = reads.customer_reviews {
        let include_body = config.include_message_body;
        diff_customer_reviews(app, live, saturated, include_body, &mut events);
    }
    events
}

fn diff_domain<S, B>(
    baseline: &mut Option<BTreeMap<String, B>>,
    live: &[S],
    id: impl Fn(&S) -> String,
    events: &mut Vec<NotifyEvent>,
    diff: impl Fn(&S, Option<&B>) -> (B, Option<NotifyEvent>),
) {
    let initial = baseline.is_none();
    let items = baseline.get_or_insert_default();
    let mut listed = BTreeSet::new();
    for snap in live {
        let id = id(snap);
        // Overlapping pages can repeat an item; the first copy counts.
        if !listed.insert(id.clone()) {
            continue;
        }
        let (next, event) = diff(snap, items.get(&id));
        if !initial {
            events.extend(event);
        }
        items.insert(id, next);
    }
    let mut excess = items.len().saturating_sub(MAX_ITEMS_PER_DOMAIN);
    items.retain(|id, _| {
        let evict = excess > 0 && !listed.contains(id);
        excess -= usize::from(evict);
        !evict
    });
}

fn version_kind(state: &str) -> EventKind {
    match state {
        "PREPARE_FOR_SUBMISSION"
        | "READY_FOR_REVIEW"
        | "WAITING_FOR_REVIEW"
        | "DEVELOPER_REJECTED"
        | "DEVELOPER_REMOVED_FROM_SALE"
        | "PROCESSING_FOR_APP_STORE"
        | "PROCESSING_FOR_DISTRIBUTION"
        | "REPLACED_WITH_NEW_VERSION"
        | "NOT_APPLICABLE" => EventKind::AppStoreVersionMinor,
        _ => EventKind::AppStoreVersion,
    }
}

fn diff_version(
    live: &VersionSnap,
    known: Option<&VersionSnap>,
) -> (VersionSnap, Option<NotifyEvent>) {
    let next = VersionSnap {
        id: live.id.clone(),
        platform: or_known(&live.platform, known.map(|k| &k.platform)),
        version_string: or_known(&live.version_string, known.map(|k| &k.version_string)),
        state: live.state.clone(),
    };
    // The two sources can name one state differently; switching names is not a move.
    let domain = StatusDomain::AppStore;
    let changed = known.is_none_or(|k| domain.canonical(&k.state) != domain.canonical(&next.state));
    let event = changed.then(|| NotifyEvent::AppStoreVersion {
        kind: version_kind(&next.state),
        version_id: next.id.clone(),
        platform: next.platform.clone(),
        version_string: next.version_string.clone(),
        from_state: known.map(|k| k.state.clone()),
        to_state: next.state.clone(),
    });
    (next, event)
}

fn diff_submission(
    live: &SubmissionSnap,
    known: Option<&SubmissionSnap>,
) -> (SubmissionSnap, Option<NotifyEvent>) {
    let next = SubmissionSnap {
        id: live.id.clone(),
        platform: or_known(&live.platform, known.map(|k| &k.platform)),
        state: live.state.clone(),
        version_id: or_known(&live.version_id, known.map(|k| &k.version_id)),
    };
    let changed = known.is_none_or(|k| k.state != next.state);
    let event = changed.then(|| NotifyEvent::ReviewSubmission {
        kind: if next.state == "UNRESOLVED_ISSUES" {
            EventKind::ReviewSubmissionIssue
        } else {
            EventKind::ReviewSubmission
        },
        submission_id: next.id.clone(),
        platform: next.platform.clone(),
        version_id: next.version_id.clone(),
        from_state: known.map(|k| k.state.clone()),
        to_state: next.state.clone(),
    });
    (next, event)
}

fn fingerprint(message: &ReviewerMessageSnap) -> String {
    // Apple does not promise an order for the codes.
    let codes: BTreeSet<&str> = message.rejection_codes.iter().map(String::as_str).collect();
    let codes: Vec<&str> = codes.into_iter().collect();
    let mut digest = Sha256::new();
    digest.update(message.created_date.as_deref().unwrap_or_default());
    digest.update([0]);
    digest.update(message.body_html.as_deref().unwrap_or_default());
    digest.update([0]);
    digest.update(codes.join(","));
    hex::encode(digest.finalize())
}

fn diff_message(
    live: &ReviewerMessageSnap,
    known: Option<&MessageBaselineEntry>,
    include_body: bool,
) -> (MessageBaselineEntry, Option<NotifyEvent>) {
    let next = MessageBaselineEntry {
        fingerprint: fingerprint(live),
    };
    let event = (known != Some(&next)).then(|| NotifyEvent::ReviewerMessage {
        message_id: live.id.clone(),
        thread_id: live.thread_id.clone(),
        submission_id: live.submission_id.clone(),
        created_date: live.created_date.clone(),
        rejection_codes: live.rejection_codes.clone(),
        body_excerpt: live
            .body_html
            .as_deref()
            .filter(|_| include_body)
            .map(|html| html_to_plain_excerpt(html, MAX_EXCERPT_CHARS))
            .filter(|excerpt| !excerpt.is_empty()),
    });
    (next, event)
}

fn diff_customer_reviews(
    app: &mut AppState,
    live: &[CustomerReviewSnap],
    live_saturated: bool,
    include_body: bool,
    events: &mut Vec<NotifyEvent>,
) {
    let initial = app.customer_reviews.is_none();
    let was_saturated = !initial && app.customer_reviews_saturated;
    app.customer_reviews_saturated = was_saturated || live_saturated;
    let items = app.customer_reviews.get_or_insert_default();
    // A poll reads only the newest reviews. Once that window was full, deleting a review moves an
    // older one into it, which is unknown but not new. Before that the baseline knows every review,
    // so an old date only means that Apple published the review late. The number of known reviews
    // cannot tell the two apart, because overlapping pages fill the window with fewer.
    let floor = was_saturated
        .then(|| {
            let dates = items.values().map(|known| known.created_date.as_deref());
            dates.filter_map(parse_date).min()
        })
        .flatten();
    let mut listed = BTreeSet::new();
    for review in live {
        // Overlapping pages can repeat a review; the first copy counts.
        if !listed.insert(review.id.as_str()) {
            continue;
        }
        let known = items.get(&review.id);
        let next = CustomerReviewBaselineEntry {
            rating: review.rating,
            fingerprint: review_fingerprint(review),
            created_date: or_known(&review.created_date, known.map(|k| &k.created_date)),
        };
        let changed = match known {
            Some(known) => known.fingerprint != next.fingerprint,
            None => {
                let created = parse_date(next.created_date.as_deref());
                created
                    .zip(floor)
                    .is_none_or(|(created, floor)| created >= floor)
            }
        };
        if changed && !initial {
            let previous_rating = known.map(|k| k.rating);
            events.push(customer_review_event(
                review,
                &next,
                previous_rating,
                include_body,
            ));
        }
        items.insert(review.id.clone(), next);
    }
    evict_oldest_reviews(items, &listed);
}

/// Oldest first, so that an evicted review that is listed again is below the floor. An undated
/// one sorts newest because the floor cannot recognize it.
fn evict_oldest_reviews(
    items: &mut BTreeMap<String, CustomerReviewBaselineEntry>,
    listed: &BTreeSet<&str>,
) {
    let excess = items.len().saturating_sub(MAX_ITEMS_PER_DOMAIN);
    if excess == 0 {
        return;
    }
    let mut order: Vec<_> = items
        .iter()
        .filter(|(id, _)| !listed.contains(id.as_str()))
        .map(|(id, review)| {
            let created = parse_date(review.created_date.as_deref());
            (created.unwrap_or(DateTime::<Utc>::MAX_UTC), id.clone())
        })
        .collect();
    order.sort();
    for (_, id) in order.into_iter().take(excess) {
        items.remove(&id);
    }
}

fn review_fingerprint(review: &CustomerReviewSnap) -> String {
    let mut digest = Sha256::new();
    digest.update(review.rating.to_string());
    digest.update([0]);
    digest.update(review.title.as_deref().unwrap_or_default());
    digest.update([0]);
    digest.update(review.body.as_deref().unwrap_or_default());
    hex::encode(digest.finalize())
}

fn customer_review_event(
    review: &CustomerReviewSnap,
    entry: &CustomerReviewBaselineEntry,
    previous_rating: Option<u8>,
    include_body: bool,
) -> NotifyEvent {
    let excerpt = |text: &Option<String>, max_chars| {
        text.as_deref()
            .filter(|_| include_body)
            .map(|text| plain_text_excerpt(text, max_chars))
            .filter(|excerpt| !excerpt.is_empty())
    };
    NotifyEvent::CustomerReview {
        review_id: review.id.clone(),
        rating: review.rating,
        previous_rating,
        territory: review.territory.clone(),
        created_date: entry.created_date.clone(),
        fingerprint: entry.fingerprint.clone(),
        title_excerpt: excerpt(&review.title, MAX_REVIEW_TITLE_CHARS),
        body_excerpt: excerpt(&review.body, MAX_EXCERPT_CHARS),
    }
}

/// Alerts once per session generation until a live read succeeds. A filtered-out alert is not
/// latched, so enabling the event later still reports an ongoing problem.
fn diff_auth(
    latch: &mut ReviewerAuthState,
    outcome: &ReviewerAuthOutcome,
    allowed: bool,
) -> Option<NotifyEvent> {
    match outcome {
        ReviewerAuthOutcome::VerifiedOk => {
            *latch = ReviewerAuthState::default();
            None
        }
        ReviewerAuthOutcome::Transient => None,
        ReviewerAuthOutcome::NeedsUser { generation, reason } => {
            let repeated = latch.alerted && latch.alerted_generation.as_ref() == Some(generation);
            if repeated || !allowed {
                return None;
            }
            *latch = ReviewerAuthState {
                alerted: true,
                alerted_generation: Some(generation.clone()),
                alerted_reason: reason.clone(),
            };
            Some(NotifyEvent::ReviewerAuthRequired {
                reason: reason.clone(),
            })
        }
    }
}

/// Drops login alerts still queued, including failed deliveries waiting for a retry, once the
/// session works again. Returns whether the outbox changed.
fn withdraw_auth_alerts(state: &mut NotifyState) -> bool {
    let mut withdrawn = false;
    state.outbox.retain_mut(|item| {
        let before = item.events.len();
        item.events
            .retain(|event| event.kind() != EventKind::ReviewerAuthRequired);
        let changed = item.events.len() != before;
        withdrawn |= changed;
        !(changed && item.events.is_empty())
    });
    withdrawn
}

fn forget_stale_apps(state: &mut NotifyState, polled: impl Fn(&str) -> bool) -> bool {
    let before = state.apps.len();
    let mut excess = before.saturating_sub(MAX_TRACKED_APPS);
    state.apps.retain(|id, _| {
        let evict = excess > 0 && !polled(id);
        excess -= usize::from(evict);
        !evict
    });
    state.apps.len() != before
}

fn enqueue(
    state: &mut NotifyState,
    config: &NotifyConfig,
    app_id: Option<String>,
    mut events: Vec<NotifyEvent>,
    now: i64,
) -> usize {
    let app = app_id.as_ref().and_then(|id| state.apps.get(id));
    let app_name = app.and_then(|app| app.name.clone());
    let bundle_id = app.and_then(|app| app.bundle_id.clone());
    let dedup_key = |event: &NotifyEvent| event.outbox_dedup_key(app_id.as_deref());
    let mut batch = BTreeSet::new();
    events.retain(|event| {
        config.allows_event(bundle_id.as_deref(), event)
            && dedup_key(event).is_none_or(|key| batch.insert(key))
    });
    if events.is_empty() {
        return 0;
    }
    if events.len() > MAX_EVENTS_PER_ITEM {
        events.sort_by_key(|event| !event.kind().is_important());
        events.truncate(MAX_EVENTS_PER_ITEM);
    }
    let mut enqueued = 0;
    for destination in &config.destinations {
        // The last revision of a review that waits for this destination is not queued again. An
        // earlier one is, because a review edited back must not end on the revision in between.
        let mut latest: BTreeMap<String, String> = BTreeMap::new();
        let waiting = state
            .outbox
            .iter()
            .filter(|item| item.dest_hash == destination.hash && item.app_id == app_id);
        for event in waiting.flat_map(|item| &item.events) {
            if let Some((id, key)) = event.customer_review_id().zip(dedup_key(event)) {
                latest.insert(id.to_owned(), key);
            }
        }
        let mut events = events.clone();
        events.retain(|event| {
            let last = event.customer_review_id().and_then(|id| latest.get(id));
            last.is_none_or(|last| dedup_key(event).as_ref() != Some(last))
        });
        if events.is_empty() {
            continue;
        }
        state.outbox.push(OutboxItem {
            delivery_id: uuid::Uuid::new_v4().to_string(),
            dest_hash: destination.hash.clone(),
            dest_kind: destination.kind,
            app_id: app_id.clone(),
            app_name: app_name.clone(),
            bundle_id: bundle_id.clone(),
            events,
            created_at: now,
            attempts: 0,
            next_attempt_at: now,
        });
        enqueued += 1;
    }
    enqueued
}

#[cfg(test)]
#[path = "diff_build_tests.rs"]
mod build_tests;
#[cfg(test)]
#[path = "diff_rules_tests.rs"]
mod rules_tests;
#[cfg(test)]
#[path = "diff_tests.rs"]
mod tests;
