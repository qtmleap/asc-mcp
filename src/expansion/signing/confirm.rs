//! Preview and confirmation for destructive signing writes. Tokens live only in
//! this process, are single-use, expire, and are bound to the credential
//! profile, the tool, its arguments and the remote state seen at preview time.
use super::{args, response::strip_content};
use crate::client::{ApiClient, KeyType};
use anyhow::{Result, anyhow, bail};
use rand::RngCore;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

pub const TOKEN_TTL_SECONDS: u64 = 900;
const MAX_PENDING: usize = 256;

struct Pending {
    binding: String,
    expires_at: u64,
}

static PENDING: LazyLock<Mutex<HashMap<String, Pending>>> = LazyLock::new(Mutex::default);

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
fn digest(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}
fn pending() -> Result<std::sync::MutexGuard<'static, HashMap<String, Pending>>> {
    PENDING
        .lock()
        .map_err(|_| anyhow!("confirmation state unavailable"))
}

/// Stable text for a resource: links and paging data are dropped and resource
/// lists are ordered, so only real changes alter it. Lists must already be
/// complete (`response::list_all`), because nothing here reveals a cut one.
fn canonical(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<_> = map
                .keys()
                .filter(|k| !matches!(k.as_str(), "links" | "meta"))
                .collect();
            keys.sort();
            let fields: Vec<_> = keys
                .into_iter()
                .map(|k| format!("{}:{}", json!(k), canonical(&map[k])))
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        Value::Array(items) => {
            let mut items: Vec<_> = items.iter().map(canonical).collect();
            items.sort();
            format!("[{}]", items.join(","))
        }
        other => other.to_string(),
    }
}

/// What a guarded tool is about to do.
pub struct Plan {
    pub tool: &'static str,
    /// Exact arguments of the change, excluding the confirmation controls.
    pub target: Value,
    /// Freshly read remote state.
    pub current: Value,
    pub method: &'static str,
    pub path: String,
    pub body: Option<Value>,
    pub warning: &'static str,
}

/// What a token approves. A token previewed under one credential profile or key
/// type does not match under another, even for identical remote state.
pub(super) fn binding(profile: Option<&str>, key_type: Option<&str>, plan: &Plan) -> String {
    digest(&canonical(&json!([
        {"profile":profile},
        {"key_type":key_type},
        {"tool":plan.tool},
        {"target":plan.target},
        {"current":plan.current},
        {"method":plan.method},
        {"path":plan.path},
        {"body":plan.body}
    ])))
}

/// Preview the plan, or execute it once if the token still matches.
pub async fn run(client: &ApiClient, arguments: &Value, plan: Plan) -> Result<Value> {
    let dry_run = arguments["dry_run"].as_bool().unwrap_or(true);
    let token = arguments["confirmation_token"].as_str();
    let binding = binding(
        client.profile_name(),
        client.key_type().map(KeyType::as_str),
        &plan,
    );
    match (dry_run, token) {
        (true, None) => preview(plan, binding),
        (false, Some(_)) => {
            let token = args::string(arguments, "confirmation_token")?;
            // Removing under the lock makes concurrent replays fail.
            let entry = pending()?.remove(&digest(token)).ok_or_else(|| {
                anyhow!("confirmation_token is unknown, expired or already used; preview again")
            })?;
            if now() >= entry.expires_at {
                bail!("confirmation_token expired; preview again");
            }
            if entry.binding != binding {
                bail!("profile, target or remote state changed since the preview; preview again");
            }
            let response = client
                .request(plan.method, &plan.path, Vec::new(), plan.body)
                .await?;
            let mut out = json!({"status":"success","tool":plan.tool,"target":plan.target,"warning":plan.warning});
            if response.get("data").is_some() {
                let mut response = response;
                strip_content(&mut response);
                out["response"] = response;
            }
            Ok(out)
        }
        _ => bail!("use dry_run=true without a token, or dry_run=false with confirmation_token"),
    }
}

/// Test hook: move one token's expiry into the past.
#[cfg(test)]
pub fn expire(token: &str) {
    if let Some(entry) = PENDING.lock().unwrap().get_mut(&digest(token)) {
        entry.expires_at = 0;
    }
}

fn preview(plan: Plan, binding: String) -> Result<Value> {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let token = hex::encode(bytes);
    let expires_at = now() + TOKEN_TTL_SECONDS;
    {
        let mut entries = pending()?;
        let time = now();
        entries.retain(|_, entry| entry.expires_at > time);
        if entries.len() >= MAX_PENDING
            && let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, entry)| entry.expires_at)
                .map(|(key, _)| key.clone())
        {
            entries.remove(&oldest);
        }
        entries.insert(
            digest(&token),
            Pending {
                binding,
                expires_at,
            },
        );
    }
    let mut current = plan.current;
    strip_content(&mut current);
    Ok(json!({
        "status":"preview",
        "tool":plan.tool,
        "target":plan.target,
        "current_state":current,
        "request":{"method":plan.method,"path":plan.path,"body":plan.body},
        "warning":plan.warning,
        "confirmation_token":token,
        "expires_at":expires_at,
        "human_approval_attested":false,
    }))
}
