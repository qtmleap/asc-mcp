//! Host-private bookkeeping for container-reported read refusals. The advisory marker can only
//! delay the next unattended login; it never selects credentials or forces a password attempt.
use super::{READ_REFUSED, Reason, State, read_status};
use crate::reviewer::{Reusable, atomic_json, private_read};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs, path::Path, time::UNIX_EPOCH};

pub(super) const HOST_REFUSAL: &str = "renewal.host-refusal.json";
pub(super) const BASE_DELAY: i64 = 300;
const MAX_DELAY: i64 = 3600;
const QUIET: i64 = 3600;
const MAX_RECORD: usize = 16 * 1024;

/// The effective session at one instant. Cookie pairs are stored as short digests; expiry
/// timestamps and ordering are excluded so only a new cookie value counts as a rotation.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Session {
    generation: String,
    /// `None` when the container-written overlay could not be read.
    cookies: Option<BTreeSet<String>>,
}
impl Session {
    pub(super) async fn observe(source: &Path, shared: &Path, generation: &str) -> Self {
        let cookies = match Reusable::from_paths(source.to_owned(), shared.to_owned()).await {
            Ok(session) => Some(session.map_or_else(BTreeSet::new, |session| {
                session
                    .cookie_header()
                    .split("; ")
                    .map(|pair| hex::encode(&Sha256::digest(pair)[..8]))
                    .collect()
            })),
            Err(_) => None,
        };
        Self {
            generation: generation.to_owned(),
            cookies,
        }
    }
    fn replaces(&self, refused: &Self) -> bool {
        self.generation != refused.generation
            || match (&self.cookies, &refused.cookies) {
                (Some(now), Some(then)) => !now.is_subset(then),
                (Some(_), None) => true,
                (None, _) => false,
            }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Refusal {
    streak: u32,
    /// End of the latest refusal cooldown (host clock); the quiet period starts here.
    retry_after: i64,
    /// Modification stamp of the last consumed marker, so it cannot re-arm after a rotation.
    marker: Option<u64>,
    session: Option<Session>,
}
impl Refusal {
    pub(super) fn load(host: &Path) -> Result<Self> {
        let path = host.join(HOST_REFUSAL);
        if matches!(fs::symlink_metadata(&path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            return Ok(Self::default());
        }
        let Ok(record) = serde_json::from_slice(&private_read(&path, MAX_RECORD)?) else {
            bail!("reviewer_renewal_storage_invalid");
        };
        Ok(record)
    }
    pub(super) fn save(&self, host: &Path) -> Result<()> {
        atomic_json(&host.join(HOST_REFUSAL), &serde_json::to_value(self)?)?;
        Ok(())
    }
    /// The same Apple session that was refused, with no new source or cookie value since.
    pub(super) fn still_refused(&self, session: &Session) -> bool {
        self.session
            .as_ref()
            .is_some_and(|refused| !session.replaces(refused))
    }
    pub(super) fn has_consumed(&self, marker: u64) -> bool {
        self.marker == Some(marker)
    }
    /// Remember a duplicate marker for an already refused session without extending the cooldown.
    pub(super) fn absorb(&mut self, marker: u64) {
        self.marker = Some(marker);
    }
    /// Consume a new refusal and return the end of its cooldown.
    pub(super) fn consume(&mut self, marker: u64, session: Session, now: i64) -> i64 {
        if now.saturating_sub(self.retry_after) >= QUIET {
            self.streak = 0;
        }
        self.marker = Some(marker);
        self.session = Some(session);
        self.extend(now)
    }
    /// Adopt a refusal latched by an older version, keeping its original cooldown.
    pub(super) fn adopt(&mut self, marker: Option<u64>, session: Session, retry_after: i64) {
        self.streak = self.streak.max(1);
        self.marker = marker.or(self.marker);
        self.session = Some(session);
        self.retry_after = retry_after;
    }
    /// Back off both new refusals and probes that return the same refused session.
    pub(super) fn extend(&mut self, now: i64) -> i64 {
        self.streak = self.streak.saturating_add(1);
        let doublings = self.streak.saturating_sub(1).min(4);
        self.retry_after = now.saturating_add((BASE_DELAY << doublings).min(MAX_DELAY));
        self.retry_after
    }
}

/// Stamp of a well-formed refusal marker for `generation`. Anything else is ignored: the
/// container-written file is advisory and must not stop the host checking its own session.
pub(super) fn pending_marker(shared: &Path, generation: &str) -> Option<u64> {
    let path = shared.join(READ_REFUSED);
    let modified = fs::symlink_metadata(&path).ok()?.modified().ok()?;
    let refused = read_status(&path).ok()??;
    if refused.generation != generation
        || refused.state != State::NeedsUser
        || !matches!(refused.reason, Some(Reason::ReadRefused))
    {
        return None;
    }
    let stamp = modified.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    stamp.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::super::{HOST_STATE, mark_read_refused, run_with, source_generation};
    use super::*;
    use serde_json::{Value, json};

    fn cookies(value: &str, expires: &str) -> Value {
        json!([{"name":"session","value":value,"domain":"apple.com","path":"/","expires":expires}])
    }

    #[tokio::test]
    async fn consumed_marker_stays_consumed_after_an_overlay_only_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("credentials/session.cookie");
        let (shared, host) = (dir.path().join("state"), dir.path().join("host"));
        atomic_json(
            &source,
            &json!({"cookies":cookies("first", "2099-01-01T00:00:00Z")}),
        )
        .unwrap();
        let generation = source_generation(&source).unwrap();
        let overlay = |value: &str, expires: &str| {
            let state = json!({"generation":generation,"cookies":cookies(value, expires)});
            atomic_json(&shared.join("session.state.json"), &state).unwrap();
        };
        let expire = || {
            let path = host.join(HOST_STATE);
            let mut state: Value =
                serde_json::from_slice(&private_read(&path, MAX_RECORD).unwrap()).unwrap();
            state["retry_after"] = json!(0);
            atomic_json(&path, &state).unwrap();
        };
        let ok = || async { Ok(source.clone()) };

        mark_read_refused(&source, &shared, &generation).unwrap();
        let state = run_with(&source, &shared, &host, ok).await.unwrap();
        assert_eq!(state, State::RetryLater);
        expire();
        // A new expiry on the same cookie value is not a rotation.
        overlay("first", "2098-01-01T00:00:00Z");
        let state = run_with(&source, &shared, &host, ok).await.unwrap();
        assert_eq!(state, State::RetryLater);
        expire();
        overlay("rotated", "2099-01-01T00:00:00Z");
        for _ in 0..2 {
            let state = run_with(&source, &shared, &host, ok).await.unwrap();
            assert_eq!(state, State::Ready);
        }
        // A later refusal of the rotated session is new and continues the backoff.
        mark_read_refused(&source, &shared, &generation).unwrap();
        let state = run_with(&source, &shared, &host, ok).await.unwrap();
        assert_eq!(state, State::RetryLater);
        assert_eq!(Refusal::load(&host).unwrap().streak, 3);
    }
}
