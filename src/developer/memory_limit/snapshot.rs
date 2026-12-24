use super::Target;
use crate::developer::validate_team;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) struct Snapshot {
    target: Target,
    pub(super) seed: String,
    pub(super) capabilities: BTreeSet<String>,
    complete: bool,
}

impl Snapshot {
    pub(super) fn has_target(&self) -> bool {
        self.capabilities
            .iter()
            .any(|id| self.target.is_capability(id))
    }

    /// Opaque ids would hide an already enabled target, so they block the write.
    pub(super) fn recognized(&self) -> bool {
        self.capabilities.iter().all(|id| {
            id.strip_prefix(self.target.app.as_str())
                .is_some_and(|rest| rest.starts_with('_'))
        })
    }

    /// Only identifiers whose charset was validated are ever reported.
    pub(super) fn report(&self) -> Value {
        json!({"increased_memory_limit":self.has_target(),"capability_ids":self.capabilities,"list_complete":self.complete})
    }
}

pub(super) fn token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-.".contains(&byte))
}

pub(super) fn snapshot(target: &Target, body: &Value) -> Result<Snapshot> {
    let data = &body["data"];
    if data["type"].as_str() != Some("bundleIds")
        || data["id"].as_str() != Some(target.app.as_str())
        || data["attributes"]["identifier"].as_str() != Some(target.bundle.as_str())
    {
        bail!("developer_app_identity_invalid");
    }
    let seed = data["attributes"]["seedId"]
        .as_str()
        .filter(|value| validate_team(value).is_ok())
        .ok_or_else(|| anyhow::anyhow!("developer_seed_invalid"))?;
    let relation = &data["relationships"]["bundleIdCapabilities"];
    let links = relation["data"]
        .as_array()
        .filter(|links| links.len() <= 1000)
        .ok_or_else(|| anyhow::anyhow!("developer_capabilities_unknown"))?;
    let mut capabilities = BTreeSet::new();
    for link in links {
        let id = link["id"]
            .as_str()
            .filter(|id| token(id) && link["type"].as_str() == Some("bundleIdCapabilities"))
            .ok_or_else(|| anyhow::anyhow!("developer_capabilities_unknown"))?;
        capabilities.insert(id.to_owned());
    }
    // A resource explicitly marked disabled is not an enabled capability.
    for item in body["included"].as_array().into_iter().flatten() {
        if item["type"].as_str() == Some("bundleIdCapabilities")
            && item["attributes"]["enabled"].as_bool() == Some(false)
            && let Some(id) = item["id"].as_str()
        {
            capabilities.remove(id);
        }
    }
    let paging = &relation["meta"]["paging"];
    let count = links.len() as u64;
    // The Portal also returns total=0 with an unbounded limit for populated relationships.
    let total = paging["total"].as_u64();
    let unbounded = total == Some(0) && paging["limit"].as_u64() == Some(i32::MAX as u64);
    let complete = (total == Some(count) || unbounded) && relation["links"]["next"].is_null();
    if !complete {
        bail!("developer_capabilities_incomplete");
    }
    Ok(Snapshot {
        target: target.clone(),
        seed: seed.into(),
        capabilities,
        complete,
    })
}
