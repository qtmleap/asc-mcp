//! Legacy (2025-11-25 and older) HTTP sessions and their in-flight calls.
use crate::protocol::Session;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const MAX_SESSIONS: usize = 1024;
const IDLE: Duration = Duration::from_secs(3600);
/// Concurrent tool calls of one session, the same bound as stdio.
pub(super) const MAX_IN_FLIGHT: usize = 16;

/// Cancellation tokens of one session, keyed by the JSON form of the request
/// ID so that `1` and `"1"` stay distinct.
#[derive(Default)]
pub(super) struct InFlight(Mutex<HashMap<String, CancellationToken>>);

/// Removes its request from the table when the call ends, however it ends.
pub(super) struct Registration {
    table: Arc<InFlight>,
    key: String,
    pub(super) token: CancellationToken,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Refused {
    Duplicate,
    TooMany,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every critical section is a single map operation, so a poisoned map is
    // still consistent.
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl InFlight {
    pub(super) fn register(self: &Arc<Self>, id: &Value) -> Result<Registration, Refused> {
        let key = id.to_string();
        let mut table = lock(&self.0);
        if table.contains_key(&key) {
            return Err(Refused::Duplicate);
        }
        if table.len() >= MAX_IN_FLIGHT {
            return Err(Refused::TooMany);
        }
        let token = CancellationToken::new();
        table.insert(key.clone(), token.clone());
        Ok(Registration {
            table: self.clone(),
            key,
            token,
        })
    }
    pub(super) fn cancel(&self, id: &Value) {
        if let Some(token) = lock(&self.0).get(&id.to_string()) {
            token.cancel();
        }
    }
    fn cancel_all(&self) {
        lock(&self.0).values().for_each(CancellationToken::cancel);
    }
    fn is_idle(&self) -> bool {
        lock(&self.0).is_empty()
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        lock(&self.table.0).remove(&self.key);
    }
}

#[derive(Clone)]
pub(super) struct Entry {
    pub(super) session: Arc<Session>,
    pub(super) in_flight: Arc<InFlight>,
}

#[derive(Clone, Default)]
pub(super) struct Store(Arc<Mutex<HashMap<String, (Entry, Instant)>>>);

impl Store {
    fn live(&self) -> MutexGuard<'_, HashMap<String, (Entry, Instant)>> {
        let mut sessions = lock(&self.0);
        sessions.retain(|_, (entry, last)| last.elapsed() < IDLE || !entry.in_flight.is_idle());
        sessions
    }
    /// A new session with its ID, or `None` when the table is full.
    pub(super) fn create(&self) -> Option<(String, Entry)> {
        let mut sessions = self.live();
        if sessions.len() >= MAX_SESSIONS {
            return None;
        }
        let id = uuid::Uuid::new_v4().to_string();
        let entry = Entry {
            session: Arc::default(),
            in_flight: Arc::default(),
        };
        sessions.insert(id.clone(), (entry.clone(), Instant::now()));
        Some((id, entry))
    }
    pub(super) fn get(&self, id: &str) -> Option<Entry> {
        let mut sessions = self.live();
        let (entry, last) = sessions.get_mut(id)?;
        *last = Instant::now();
        Some(entry.clone())
    }
    /// Ends a session and cancels its calls.
    pub(super) fn remove(&self, id: &str) -> bool {
        let removed = lock(&self.0).remove(id);
        if let Some((entry, _)) = &removed {
            entry.in_flight.cancel_all();
        }
        removed.is_some()
    }
}
