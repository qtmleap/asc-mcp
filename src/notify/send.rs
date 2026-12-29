//! Outbox delivery. Every attempt re-applies the current settings and is saved
//! before the next one. Webhooks have no idempotency key, so delivery is
//! at-least-once. URLs and response bodies are never logged.
use super::{
    config::{Destination, NotifyConfig},
    render::render_payload,
    state::{NotifyLock, NotifyState, NotifyStore},
};
use anyhow::Result;
use reqwest::{StatusCode, header::RETRY_AFTER};
use std::{collections::BTreeSet, time::Duration};

pub const MAX_ATTEMPTS: u32 = 12;
pub const MAX_OUTBOX_TTL_SECS: i64 = 24 * 3600;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const BASE_BACKOFF_SECS: i64 = 30;
const MAX_BACKOFF_SECS: i64 = 900;
const MAX_RETRY_AFTER_SECS: i64 = 3600;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DrainStats {
    pub sent: usize,
    pub retried: usize,
    pub dropped: usize,
}

enum Outcome {
    Sent,
    /// 429, 408, 5xx, timeout or transport failure.
    Retry {
        rate_limited: bool,
        retry_after: Option<i64>,
    },
    /// Any other status, including a redirect that is never followed.
    Rejected(u16),
}

pub struct WebhookSender {
    client: reqwest::Client,
}

impl WebhookSender {
    pub fn new() -> Result<Self> {
        let builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(REQUEST_TIMEOUT);
        // Tests talk to a local mock, which an ambient proxy must not intercept.
        #[cfg(test)]
        let builder = builder.no_proxy();
        Ok(Self {
            client: builder.build()?,
        })
    }

    /// Prunes items the current settings no longer allow, then sends the due
    /// ones. A destination that asks for a retry is left alone until the next
    /// drain, and a rate-limited one until its saved deadline passes.
    pub async fn drain_outbox(
        &self,
        store: &NotifyStore,
        lock: &NotifyLock,
        state: &mut NotifyState,
        config: &NotifyConfig,
        now: i64,
    ) -> Result<DrainStats> {
        let mut stats = DrainStats::default();
        if prune(state, config, now, &mut stats) {
            store.save(lock, state)?;
        }
        // Looked up by ID each time because `save` may trim the outbox.
        let due: Vec<String> = state
            .outbox
            .iter()
            .filter(|item| item.next_attempt_at <= now)
            .map(|item| item.delivery_id.clone())
            .collect();
        let mut blocked = BTreeSet::new();
        for id in due {
            let Some(index) = state.outbox.iter().position(|i| i.delivery_id == id) else {
                continue;
            };
            let item = &state.outbox[index];
            if blocked.contains(&item.dest_hash)
                || state.rate_limited_until.contains_key(&item.dest_hash)
                || item.next_attempt_at > now
            {
                continue;
            }
            let Some(destination) = config.destination(&item.dest_hash) else {
                continue;
            };
            let payload = render_payload(item, config.locale, config.include_message_body);
            match self.post(destination, &payload, now).await {
                Outcome::Sent => {
                    state.outbox.remove(index);
                    stats.sent += 1;
                }
                Outcome::Rejected(status) => {
                    eprintln!(
                        "asc-mcp notify: dropped a {} notification after HTTP {status}",
                        destination.kind.as_str()
                    );
                    state.outbox.remove(index);
                    stats.dropped += 1;
                }
                Outcome::Retry {
                    rate_limited,
                    retry_after,
                } => {
                    let item = &mut state.outbox[index];
                    item.attempts = item.attempts.saturating_add(1);
                    let delay = retry_after.unwrap_or_else(|| backoff(item.attempts));
                    let resume_at = now.saturating_add(delay);
                    item.next_attempt_at = resume_at;
                    if item.attempts >= MAX_ATTEMPTS {
                        eprintln!(
                            "asc-mcp notify: gave up on a {} notification after {MAX_ATTEMPTS} attempts",
                            destination.kind.as_str()
                        );
                        state.outbox.remove(index);
                        stats.dropped += 1;
                    } else {
                        stats.retried += 1;
                    }
                    // A rate limit covers the whole webhook, not one message.
                    if rate_limited {
                        let hash = destination.hash.clone();
                        state.rate_limited_until.insert(hash, resume_at);
                    }
                    blocked.insert(destination.hash.clone());
                }
            }
            store.save(lock, state)?;
        }
        Ok(stats)
    }

    async fn post(
        &self,
        destination: &Destination,
        payload: &serde_json::Value,
        now: i64,
    ) -> Outcome {
        // The error is discarded: it carries the webhook URL.
        let Ok(mut response) = self
            .client
            .post(destination.url().clone())
            .json(payload)
            .send()
            .await
        else {
            return Outcome::Retry {
                rate_limited: false,
                retry_after: None,
            };
        };
        let status = response.status();
        let rate_limited = status == StatusCode::TOO_MANY_REQUESTS;
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .filter(|_| rate_limited)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| parse_retry_after(value, now));
        // Read a bounded amount so the connection can be reused.
        let mut read = 0;
        while read <= MAX_RESPONSE_BYTES {
            match response.chunk().await {
                Ok(Some(chunk)) => read += chunk.len(),
                _ => break,
            }
        }
        if status.is_success() {
            Outcome::Sent
        } else if rate_limited || status == StatusCode::REQUEST_TIMEOUT || status.is_server_error()
        {
            Outcome::Retry {
                rate_limited,
                retry_after,
            }
        } else {
            Outcome::Rejected(status.as_u16())
        }
    }
}

/// Forgets expired rate limits, then applies the current destinations, app
/// filter, event and status filters, disclosure setting and retry limits. Returns whether
/// the state changed.
fn prune(state: &mut NotifyState, config: &NotifyConfig, now: i64, stats: &mut DrainStats) -> bool {
    let limits = state.rate_limited_until.len();
    state.rate_limited_until.retain(|_, until| *until > now);
    let mut changed = state.rate_limited_until.len() != limits;
    let apps = &state.apps;
    state.outbox.retain_mut(|item| {
        let destination_current = config
            .destination(&item.dest_hash)
            .is_some_and(|d| d.kind == item.dest_kind);
        let app_selected = config.app_ids.is_empty()
            || item
                .app_id
                .as_ref()
                .is_none_or(|id| config.app_ids.contains(id));
        let alive = item.attempts < MAX_ATTEMPTS
            && now.saturating_sub(item.created_at) < MAX_OUTBOX_TTL_SECS;

        let before = item.events.len();
        // The baseline goes first, as in `diff`, so queued and new events follow the same rule.
        let app = item.app_id.as_ref().and_then(|id| apps.get(id));
        let bundle_id = app
            .and_then(|app| app.bundle_id.as_deref())
            .or(item.bundle_id.as_deref());
        item.events
            .retain(|event| config.allows_event(bundle_id, event));
        changed |= item.events.len() != before;
        if !config.include_message_body {
            for event in &mut item.events {
                let original = event.clone();
                event.strip_body();
                changed |= *event != original;
            }
        }

        let keep = destination_current && app_selected && alive && !item.events.is_empty();
        if !keep {
            stats.dropped += 1;
            changed = true;
        }
        keep
    });
    changed
}

/// `30s * 2^(attempt - 1)`, capped at 900s.
fn backoff(attempt: u32) -> i64 {
    let doublings = attempt.saturating_sub(1).min(5);
    (BASE_BACKOFF_SECS << doublings).min(MAX_BACKOFF_SECS)
}

/// Seconds (possibly fractional) or an HTTP date, clamped to 1..=3600.
fn parse_retry_after(value: &str, now: i64) -> Option<i64> {
    let value = value.trim();
    let seconds = match value.parse::<f64>() {
        Ok(seconds) if seconds.is_finite() => seconds.ceil() as i64,
        Ok(_) => return None,
        Err(_) => chrono::DateTime::parse_from_rfc2822(value)
            .ok()?
            .timestamp()
            .saturating_sub(now),
    };
    Some(seconds.clamp(1, MAX_RETRY_AFTER_SECS))
}

#[cfg(test)]
#[path = "send_tests.rs"]
mod tests;
