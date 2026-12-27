//! Read-only reviewer poll: Apple messages, plus review status when no public API key exists.
use super::model::{AppMeta, MAX_APPS, ReviewerAuthOutcome, ReviewerPollResult};
use crate::{
    renewal::{RenewalAttention, inspect_attention, source_generation},
    reviewer::Reviewer,
};
use anyhow::{Error, Result, anyhow};
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};
use tokio::time::{Instant, timeout_at};

#[derive(Clone, Copy)]
struct Budget {
    app: Duration,
    batch: Duration,
}
const BUDGET: Budget = Budget {
    app: Duration::from_secs(55),
    batch: Duration::from_secs(150),
};
/// Where the next poll starts, so apps past the time budget are not starved forever.
static NEXT_APP: AtomicUsize = AtomicUsize::new(0);

/// Reads that did not complete are absent from the result, never empty. `VerifiedOk` needs a
/// successful Apple read in this poll and no authentication error.
pub async fn poll_reviewer(
    reviewer: &Reviewer,
    configured_app_ids: &[String],
    include_app_status: bool,
) -> ReviewerPollResult {
    poll_within(
        reviewer,
        configured_app_ids,
        include_app_status,
        BUDGET,
        &NEXT_APP,
    )
    .await
}

struct Poll<'a> {
    reviewer: &'a Reviewer,
    include_app_status: bool,
    result: ReviewerPollResult,
    verified: bool,
    partial_messages: usize,
    unknown_actors: usize,
}

async fn poll_within(
    reviewer: &Reviewer,
    configured: &[String],
    include_app_status: bool,
    budget: Budget,
    next: &AtomicUsize,
) -> ReviewerPollResult {
    let batch_end = Instant::now() + budget.batch;
    let mut poll = Poll {
        reviewer,
        include_app_status,
        result: ReviewerPollResult {
            apps: Vec::new(),
            messages: Default::default(),
            app_status: Default::default(),
            auth: ReviewerAuthOutcome::Transient,
        },
        verified: false,
        partial_messages: 0,
        unknown_actors: 0,
    };
    // With configured IDs the list only supplies names, which the public API provides if present.
    let mut listed = Vec::new();
    if configured.is_empty() || include_app_status {
        let observed = generation(reviewer);
        match reviewer.list_apps_readonly().await {
            Ok(apps) => {
                poll.verified = true;
                listed = apps;
            }
            Err(error) => {
                log("app_list", &error);
                if Reviewer::is_auth_error(&error) {
                    poll.result.auth = attention(reviewer, observed, &error);
                    return poll.result;
                }
                if configured.is_empty() || rate_limited(&error) {
                    return poll.result;
                }
            }
        }
    }
    poll.result.apps = if configured.is_empty() {
        listed.truncate(MAX_APPS);
        listed
    } else {
        configured
            .iter()
            .take(MAX_APPS)
            .map(|id| {
                let known = listed.iter().find(|app| &app.id == id).cloned();
                known.unwrap_or_else(|| AppMeta {
                    id: id.clone(),
                    name: None,
                    bundle_id: None,
                })
            })
            .collect()
    };

    let ids: Vec<String> = poll.result.apps.iter().map(|app| app.id.clone()).collect();
    let start = next.load(Ordering::Relaxed) % ids.len().max(1);
    for offset in 0..ids.len() {
        let index = (start + offset) % ids.len();
        if Instant::now() >= batch_end {
            next.store(index, Ordering::Relaxed);
            break;
        }
        let observed = generation(reviewer);
        let deadline = batch_end.min(Instant::now() + budget.app);
        let Err(error) = poll.read_app(&ids[index], deadline).await else {
            continue;
        };
        log("app_read", &error);
        if Reviewer::is_auth_error(&error) {
            next.store(index, Ordering::Relaxed);
            poll.result.auth = attention(reviewer, observed, &error);
            poll.verified = false;
            break;
        }
        if rate_limited(&error) {
            next.store(index, Ordering::Relaxed);
            break;
        }
        if Instant::now() >= batch_end {
            // Cut short by the batch, not by itself: retry it first, unless it had the whole batch.
            next.store(index + usize::from(offset == 0), Ordering::Relaxed);
            break;
        }
    }
    if poll.verified {
        poll.result.auth = ReviewerAuthOutcome::VerifiedOk;
    }
    if poll.partial_messages > 0 {
        eprintln!(
            "reviewer_notify_partial_messages: {} messages without a sender, body or date; their apps' messages were not compared",
            poll.partial_messages
        );
    }
    if poll.unknown_actors > 0 {
        eprintln!(
            "reviewer_notify_unknown_actors: {} messages with an unknown sender type skipped",
            poll.unknown_actors
        );
    }
    poll.result
}

impl Poll<'_> {
    /// Stores each complete read as it finishes, so a later failure cannot discard it.
    async fn read_app(&mut self, id: &str, deadline: Instant) -> Result<()> {
        let (mut submissions, mut status_error) = (None, None);
        if self.include_app_status {
            let read = self.reviewer.fetch_app_status_readonly(id);
            match timeout_at(deadline, read).await.unwrap_or_else(timed_out) {
                Ok(status) => {
                    self.verified = true;
                    submissions = Some(status.1.iter().map(|s| s.id.clone()).collect::<Vec<_>>());
                    self.result.app_status.insert(id.to_owned(), status);
                }
                Err(error)
                    if Reviewer::is_auth_error(&error)
                        || rate_limited(&error)
                        || not_visible(&error)
                        || Instant::now() >= deadline =>
                {
                    return Err(error);
                }
                // One unreadable resource must not hide the reviewer's messages.
                Err(error) => status_error = Some(error),
            }
        }
        let read = async {
            match &submissions {
                Some(ids) => self.reviewer.fetch_submission_messages_readonly(ids).await,
                None => self.reviewer.fetch_apple_messages_readonly(id).await,
            }
        };
        let read = timeout_at(deadline, read).await.unwrap_or_else(timed_out)?;
        // Even a partial answer proves that the session works.
        self.verified = true;
        self.partial_messages += read.partial_messages;
        self.unknown_actors += read.skipped_unknown_actors;
        if let Some(messages) = read.messages {
            self.result.messages.insert(id.to_owned(), messages);
        }
        status_error.map_or(Ok(()), Err)
    }
}

/// Decide whether an authentication error needs a person. `observed` is the source generation
/// before the failed read: a source replaced meanwhile has not been tried yet.
fn attention(reviewer: &Reviewer, observed: String, error: &Error) -> ReviewerAuthOutcome {
    if !reviewer.renewal_wait().is_zero() {
        return match inspect_attention(reviewer.cookie_path(), reviewer.state_root_path()) {
            Ok(RenewalAttention::NeedsUser { generation, reason }) => {
                ReviewerAuthOutcome::NeedsUser { generation, reason }
            }
            Ok(RenewalAttention::None | RenewalAttention::Transient) | Err(_) => {
                ReviewerAuthOutcome::Transient
            }
        };
    }
    if generation(reviewer) != observed {
        return ReviewerAuthOutcome::Transient;
    }
    let reason = if error.to_string().contains("reviewer_auth_required") {
        "Apple rejected the saved session"
    } else {
        "saved Apple session missing, expired or unreadable"
    };
    ReviewerAuthOutcome::NeedsUser {
        generation: observed,
        reason: Some(reason.into()),
    }
}

fn generation(reviewer: &Reviewer) -> String {
    source_generation(reviewer.cookie_path()).unwrap_or_else(|_| "unreadable".into())
}
fn timed_out<T>(_: tokio::time::error::Elapsed) -> Result<T> {
    Err(anyhow!("reviewer_item_timeout"))
}
fn rate_limited(error: &Error) -> bool {
    error.to_string().ends_with("HTTP 429")
}
fn not_visible(error: &Error) -> bool {
    let message = error.to_string();
    message.starts_with("reviewer_forbidden") || message.ends_with("HTTP 404")
}
/// Only the fixed error code: details could carry response-derived text.
fn log(stage: &str, error: &Error) {
    let message = error.to_string();
    let code = message.split(':').next().unwrap_or_default();
    eprintln!("reviewer_notify_{stage}_failed: {code}");
}

#[cfg(test)]
#[path = "poll_reviewer_tests.rs"]
mod tests;
