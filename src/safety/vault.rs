//! In-memory preview tokens. A restart forgets them, so it can only refuse a
//! confirmation, never allow a replay.
use anyhow::{Result, anyhow, bail};
use rand::RngCore;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, MutexGuard},
};

pub const TOKEN_TTL_SECONDS: u64 = 900;
pub(super) const MAX_PENDING: usize = 256;
const UNKNOWN: &str =
    "confirmation_token is unknown or already used; nothing was sent. Preview again";

struct Entry {
    binding: String,
    state: String,
    issued_at: u64,
    expires_at: u64,
}

/// Pending previews keyed by token hash; raw tokens are never kept.
#[derive(Default)]
pub struct Vault(Mutex<HashMap<String, Entry>>);

pub fn shared() -> &'static Vault {
    static VAULT: LazyLock<Vault> = LazyLock::new(Vault::default);
    &VAULT
}

fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn well_formed(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Digest that ignores object key order.
pub fn fingerprint(value: &Value) -> String {
    fn write(value: &Value, out: &mut String) {
        match value {
            Value::Object(map) => {
                let mut entries: Vec<_> = map.iter().collect();
                entries.sort_by_key(|(key, _)| *key);
                out.push('{');
                for (key, value) in entries {
                    out.push_str(&Value::from(key.as_str()).to_string());
                    out.push(':');
                    write(value, out);
                    out.push(',');
                }
                out.push('}');
            }
            Value::Array(items) => {
                out.push('[');
                for item in items {
                    write(item, out);
                    out.push(',');
                }
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut text = String::new();
    write(value, &mut text);
    hash(text.as_bytes())
}

/// A clock set back before the issue time also ends the token.
fn verify(entry: &Entry, binding: &str, now: u64) -> Result<()> {
    if now >= entry.expires_at || now < entry.issued_at {
        bail!("confirmation_token expired; nothing was sent. Preview again");
    }
    if entry.binding != binding {
        bail!(
            "confirmation_token belongs to a different tool or different arguments; nothing was sent. Preview again"
        );
    }
    Ok(())
}

impl Vault {
    fn entries(&self) -> Result<MutexGuard<'_, HashMap<String, Entry>>> {
        self.0
            .lock()
            .map_err(|_| anyhow!("confirmation state is unavailable; nothing was sent"))
    }

    pub fn issue(&self, binding: String, state: String, now: u64) -> Result<(String, u64)> {
        let mut bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        let token = hex::encode(bytes);
        let expires_at = now + TOKEN_TTL_SECONDS;
        let mut entries = self.entries()?;
        entries.retain(|_, entry| entry.expires_at > now);
        while entries.len() >= MAX_PENDING {
            let oldest = entries
                .iter()
                .min_by_key(|(_, entry)| entry.issued_at)
                .map(|(key, _)| key.clone());
            entries.remove(&oldest.unwrap_or_default());
        }
        entries.insert(
            hash(token.as_bytes()),
            Entry {
                binding,
                state,
                issued_at: now,
                expires_at,
            },
        );
        Ok((token, expires_at))
    }

    /// Validates without consuming, so a mistyped argument can be corrected.
    pub fn check(&self, token: &str, binding: &str, now: u64) -> Result<()> {
        let entries = self.entries()?;
        let entry = entries
            .get(&hash(token.as_bytes()))
            .ok_or_else(|| anyhow!(UNKNOWN))?;
        verify(entry, binding, now)
    }

    /// Consumes the token, whatever the result.
    pub fn redeem(&self, token: &str, binding: &str, state: &str, now: u64) -> Result<()> {
        let entry = self
            .entries()?
            .remove(&hash(token.as_bytes()))
            .ok_or_else(|| anyhow!(UNKNOWN))?;
        verify(&entry, binding, now)?;
        if entry.state != state {
            bail!(
                "the target or its state changed since the preview; nothing was sent. Preview again and review the new state"
            );
        }
        Ok(())
    }
}
