//! Slack and Discord notifications for `serve-http`. One background task polls
//! Apple read-only, compares with the stored baseline and delivers through a
//! persistent outbox. See `docs/notifications.md`.
mod config;
mod diff;
pub(crate) mod model;
mod plain_text;
mod poll_api;
mod poll_reviewer;
mod render;
mod rules;
mod send;
mod state;

#[cfg(test)]
mod model_tests;
#[cfg(test)]
mod rules_contract_tests;
#[cfg(test)]
mod tests;

pub use config::NotifyConfig;
pub use model::{DestinationKind, EventFilter, EventKind, Locale};

use crate::protocol::Server;
use anyhow::{Result, bail};
use model::{AppMeta, PollBundle, scrub};
use std::{future::Future, sync::Arc, time::Duration};
use tokio::{sync::watch, task::JoinHandle, time::MissedTickBehavior};

/// How long shutdown waits for a running tick to finish and save its state.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Fail before the listener binds when notifications could never work.
pub(crate) fn preflight(server: &Server) -> Result<()> {
    if server.api.is_none() && server.reviewer.is_none() {
        bail!(
            "notifications require App Store Connect API credentials or a reviewer session; configure one, or unset the ASC_NOTIFY_* webhook URLs"
        )
    }
    state::NotifyStore::default_root()?;
    send::WebhookSender::new()?;
    Ok(())
}

/// Poll until `shutdown` becomes true or its sender is dropped. A tick that has
/// started is finished first, so a sent notification is also recorded as sent.
pub async fn run(server: Arc<Server>, config: NotifyConfig, mut shutdown: watch::Receiver<bool>) {
    let (store, sender) = match (
        state::NotifyStore::default_root(),
        send::WebhookSender::new(),
    ) {
        (Ok(store), Ok(sender)) => (store, sender),
        (Err(error), _) | (_, Err(error)) => {
            log_failure("notify_start_failed", &error);
            return;
        }
    };
    let mut ticks = tokio::time::interval(config.poll_interval);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            () = stopped(&mut shutdown) => return,
            _ = ticks.tick() => {}
        }
        let now = chrono::Utc::now().timestamp();
        if let Err(error) = tick_once(&server, &config, &store, &sender, now).await {
            log_failure("notify_tick_failed", &error);
        }
    }
}

async fn stopped(shutdown: &mut watch::Receiver<bool>) {
    // An error means that the server side is gone, which also ends the task.
    let _ = shutdown.wait_for(|stop| *stop).await;
}

fn log_failure(code: &str, error: &anyhow::Error) {
    eprintln!("{code}: {}", scrub(error.to_string()));
}

/// One poll, diff and delivery under the state lock. The baseline and the
/// outbox are saved together before anything is sent.
pub(crate) async fn tick_once(
    server: &Server,
    config: &NotifyConfig,
    store: &state::NotifyStore,
    sender: &send::WebhookSender,
    now: i64,
) -> Result<()> {
    let Some(lock) = store.try_lock()? else {
        // Another process that shares this state is running its tick.
        return Ok(());
    };
    let mut state = store.load(&lock)?;
    let poll = poll(server, config, &state).await;
    let changes = diff::apply_poll(&mut state, &poll, config, now);
    if changes.dirty {
        store.save(&lock, &mut state)?;
    }
    let delivery = sender
        .drain_outbox(store, &lock, &mut state, config, now)
        .await?;
    if changes.enqueued + delivery.sent + delivery.retried + delivery.dropped > 0 {
        eprintln!(
            "notify: queued={} sent={} retried={} dropped={}",
            changes.enqueued, delivery.sent, delivery.retried, delivery.dropped
        );
    }
    Ok(())
}

async fn poll(server: &Server, config: &NotifyConfig, state: &state::NotifyState) -> PollBundle {
    let api = match &server.api {
        Some(client) => {
            let unresolved = state.unresolved_build_ids();
            let poll_reviews = config.events.allows(EventKind::CustomerReview);
            Some(
                poll_api::poll_public_api(client, &config.app_ids, &unresolved, poll_reviews).await,
            )
        }
        None => None,
    };
    let visible = api.as_ref().map(|result| result.apps.as_slice());
    let reviewer = match (&server.reviewer, reviewer_targets(&config.app_ids, visible)) {
        (Some(reviewer), Some(ids)) => {
            Some(poll_reviewer::poll_reviewer(reviewer, &ids, api.is_none()).await)
        }
        _ => None,
    };
    PollBundle { api, reviewer }
}

/// App IDs for the reviewer poll, where an empty list means every app of the
/// Apple ID. That account can see other teams' apps, so with an API key only
/// apps visible to the key are polled, and `None` (no such app) skips the poll.
fn reviewer_targets(configured: &[String], visible: Option<&[AppMeta]>) -> Option<Vec<String>> {
    let Some(visible) = visible else {
        return Some(configured.to_vec());
    };
    let ids: Vec<String> = visible
        .iter()
        .map(|app| &app.id)
        .filter(|id| configured.is_empty() || configured.contains(id))
        .cloned()
        .collect();
    (!ids.is_empty()).then_some(ids)
}

/// The notification task of one HTTP listener. Dropping it also stops the task,
/// without waiting.
pub(crate) struct Background {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}
impl Background {
    /// Start polling once `ready` resolves to true; false means that the
    /// listener failed, and nothing is polled or sent.
    pub(crate) fn spawn(
        server: Arc<Server>,
        config: NotifyConfig,
        ready: impl Future<Output = bool> + Send + 'static,
    ) -> Self {
        let (stop, mut shutdown) = watch::channel(false);
        let task = tokio::spawn(async move {
            let started = tokio::select! {
                biased;
                () = stopped(&mut shutdown) => false,
                started = ready => started,
            };
            if started {
                run(server, config, shutdown).await;
            }
        });
        Self { stop, task }
    }

    pub(crate) async fn stop(mut self) {
        let _ = self.stop.send(true);
        if tokio::time::timeout(STOP_TIMEOUT, &mut self.task)
            .await
            .is_err()
        {
            self.task.abort();
        }
    }
}
