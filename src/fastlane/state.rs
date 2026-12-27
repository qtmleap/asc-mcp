//! In-process run state shared by every clone of a configuration.
use super::{error::ErrorCode, scan::Version};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::Notify;

#[derive(Default)]
pub struct RunState {
    slot: Arc<Slot>,
    last_run: Mutex<Option<Value>>,
    /// Result of the latest version probe; the lock serializes probes.
    pub version: tokio::sync::Mutex<Option<Version>>,
}

#[derive(Default)]
struct Slot {
    busy: AtomicBool,
    idle: Notify,
}

/// Held for a whole run, clean-up included.
pub struct BusyGuard(Arc<Slot>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
        self.0.idle.notify_waiters();
    }
}

impl RunState {
    pub fn try_begin(&self) -> Result<BusyGuard, ErrorCode> {
        self.slot
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| BusyGuard(self.slot.clone()))
            .map_err(|_| ErrorCode::MatchBusy)
    }

    pub fn in_progress(&self) -> bool {
        self.slot.busy.load(Ordering::Acquire)
    }

    pub async fn wait_idle(&self) {
        loop {
            // Created before the check, so a release in between still wakes it.
            let idle = self.slot.idle.notified();
            if !self.in_progress() {
                return;
            }
            idle.await;
        }
    }

    pub fn record(&self, kind: &str, platform: &str, error: Option<ErrorCode>) {
        let status = match error {
            None => "completed",
            Some(ErrorCode::Cancelled) => "cancelled",
            Some(ErrorCode::Timeout) => "timed_out",
            Some(_) => "failed",
        };
        let finished_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs());
        *self.last_run.lock().unwrap_or_else(|e| e.into_inner()) = Some(json!({
            "status": status,
            "error_code": error.map(ErrorCode::as_str),
            "type": kind,
            "platform": platform,
            "finished_at": finished_at,
        }));
    }

    pub fn last_run(&self) -> Value {
        self.last_run
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or(Value::Null)
    }
}
