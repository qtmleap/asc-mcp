//! Short-lived, single-use plans held in this process. A restart forgets them,
//! which only means planning again.
use super::fields::{Group, TextField};
use rand::RngCore;
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock, PoisonError},
    time::{Duration, Instant},
};

pub const TTL: Duration = Duration::from_secs(900);
const MAX_PLANS: usize = 32;

pub struct Change {
    pub field: &'static TextField,
    pub old: Option<String>,
    pub new: Option<String>,
}
/// One write to one locale.
pub struct Step {
    pub group: Group,
    pub parent_id: String,
    pub locale: String,
    /// `None` creates the localization.
    pub localization_id: Option<String>,
    pub changes: Vec<Change>,
}
type Plans = HashMap<String, (Instant, Vec<Step>)>;
fn plans() -> std::sync::MutexGuard<'static, Plans> {
    static PLANS: OnceLock<Mutex<Plans>> = OnceLock::new();
    PLANS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

pub fn put(steps: Vec<Step>) -> String {
    let mut bytes = [0; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let id = hex::encode(bytes);
    let mut plans = plans();
    plans.retain(|_, (created, _)| created.elapsed() < TTL);
    if plans.len() >= MAX_PLANS
        && let Some(oldest) = plans
            .iter()
            .min_by_key(|(_, (created, _))| *created)
            .map(|(id, _)| id.clone())
    {
        plans.remove(&oldest);
    }
    plans.insert(id.clone(), (Instant::now(), steps));
    id
}
/// Removes the plan, so it can never be applied twice.
pub fn take(id: &str) -> Option<Vec<Step>> {
    let (created, steps) = plans().remove(id)?;
    (created.elapsed() < TTL).then_some(steps)
}
