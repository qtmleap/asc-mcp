//! Opt-in tool enabling INCREASED_MEMORY_LIMIT for one operator-pinned App ID.
//! The environment selects the only resource it can touch; callers cannot.
use super::{DeveloperPortal, groups, state::Transaction, validate_team};
use anyhow::{Result, bail};
use reqwest::Url;
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};

mod snapshot;
mod wire;
use wire::{Call, Reply};

pub(super) const NAME: &str = "enable_increased_memory_limit";
pub(super) const ENV: &str = "ASC_INCREASED_MEMORY_LIMIT_TARGET";
const CAPABILITY: &str = "INCREASED_MEMORY_LIMIT";

/// The PATCH may only start this early, leaving room for it and the readback
/// (30s each) inside the 120s operation timeout.
const DISPATCH_DEADLINE: Duration = Duration::from_secs(50);

/// The single App ID this server may modify.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Target {
    team: String,
    bundle: String,
    app: String,
}

pub(super) fn target_from_env() -> Result<Option<Target>> {
    match std::env::var(ENV) {
        Err(std::env::VarError::NotPresent) => Ok(None),
        Ok(value) => Target::parse(&value).map(Some),
        Err(_) => bail!("developer_configuration_invalid"),
    }
}

impl Target {
    /// Parses exactly `TEAM_ID/bundle.id/APP_ID`; nothing is trimmed or folded.
    pub(super) fn parse(value: &str) -> Result<Self> {
        let parts: Vec<_> = value.split('/').collect();
        let [team, bundle, app] = parts[..] else {
            bail!("developer_configuration_invalid");
        };
        // App IDs share the Team ID shape, which also keeps them path-safe.
        if validate_team(team).is_err()
            || groups::identifier(bundle, false).is_err()
            || validate_team(app).is_err()
        {
            bail!("developer_configuration_invalid");
        }
        Ok(Self {
            team: team.into(),
            bundle: bundle.into(),
            app: app.into(),
        })
    }

    fn path(&self) -> String {
        format!("/services-account/v1/bundleIds/{}", self.app)
    }

    fn confirmation(&self) -> String {
        format!(
            "ENABLE {CAPABILITY} FOR {}/{}/{}",
            self.team, self.bundle, self.app
        )
    }

    fn is_capability(&self, id: &str) -> bool {
        id.strip_prefix(self.app.as_str())
            .and_then(|rest| rest.strip_prefix('_'))
            == Some(CAPABILITY)
    }

    pub(super) fn tool(&self) -> Value {
        json!({"name":NAME,
        "description":"Experimental undocumented Developer Portal write, limited to the single App ID pinned by the operator. Without confirm it only reads and reports the current state. With the exact confirm string it sends one PATCH enabling INCREASED_MEMORY_LIMIT and reads the App ID back. It never retries; do not repeat it after an unknown delivery without a fresh read-only call.",
        "inputSchema":{"type":"object","properties":{
            "team_id":{"type":"string","enum":[self.team]},
            "bundle_id":{"type":"string","enum":[self.bundle]},
            "app_id":{"type":"string","enum":[self.app]},
            "confirm":{"type":"string","enum":[self.confirmation()]}},
            "required":["team_id","bundle_id","app_id"],"additionalProperties":false},
        "annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":true}})
    }

    /// Returns whether the write is confirmed; every argument must match exactly.
    fn confirmed(&self, args: &Value) -> Result<bool> {
        let fields = args
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("developer_arguments_invalid"))?;
        let exact = |key: &str, value: &str| args[key].as_str() == Some(value);
        if fields
            .keys()
            .any(|key| !["team_id", "bundle_id", "app_id", "confirm"].contains(&key.as_str()))
            || !exact("team_id", &self.team)
            || !exact("bundle_id", &self.bundle)
            || !exact("app_id", &self.app)
        {
            bail!("developer_arguments_invalid");
        }
        if !fields.contains_key("confirm") {
            return Ok(false);
        }
        if !exact("confirm", &self.confirmation()) {
            bail!("developer_confirmation_invalid");
        }
        Ok(true)
    }
}

impl DeveloperPortal {
    pub(super) async fn enable_memory_limit(
        &self,
        args: &Value,
        reviewer: Option<&crate::reviewer::Reviewer>,
    ) -> Result<Value> {
        let started = std::time::Instant::now();
        let Some(target) = &self.memory_limit else {
            bail!("developer_tool_unknown");
        };
        let confirmed = target.confirmed(args)?;
        // Holds the shared Developer lock until this function returns.
        let mut transaction = Transaction::load_with_shared(
            &self.root,
            &self.source,
            reviewer.map(crate::reviewer::Reviewer::shared_session),
        )?;
        self.verify_team(&mut transaction, &target.team).await?;
        self.groups(&mut transaction).await?; // issues the CSRF pair
        if self.app_id(&mut transaction, &target.bundle).await? != target.app {
            bail!("developer_app_identity_invalid");
        }
        let before = self.memory_snapshot(&mut transaction, target).await?;
        transaction.persist_overlay()?;
        let mut output = json!({"team_id":target.team,"bundle_id":target.bundle,"app_id":target.app,"capability":CAPABILITY,
            "before":before.report(),"patch_sent":false});
        if before.has_target() {
            output["state"] = json!("already_enabled");
            return Ok(output);
        }
        if !confirmed {
            output["state"] = json!("preflight_only");
            output["write_ready"] = json!(before.recognized() && transaction.csrf.is_some());
            output["csrf_ready"] = json!(transaction.csrf.is_some());
            output["confirm_required"] = json!(target.confirmation());
            return Ok(output);
        }
        if !before.recognized() {
            bail!("developer_capability_ids_unrecognized");
        }
        if transaction.csrf.is_none() {
            bail!("developer_csrf_required");
        }
        if started.elapsed() > DISPATCH_DEADLINE {
            bail!("developer_preflight_deadline");
        }
        // Anything that can fail locally must fail before the write is sent.
        transaction.ensure_generation()?;
        transaction.header(&Url::parse(&format!(
            "https://developer.apple.com{}",
            target.path()
        ))?)?;

        output["patch_sent"] = json!(true);
        let accepted = match self
            .memory_request(
                &mut transaction,
                target,
                Call::Enable { seed: &before.seed },
            )
            .await
        {
            Ok(Reply::Success(_)) => {
                output["patch_result"] = json!("accepted");
                true
            }
            Ok(Reply::Refused { status, code }) => {
                output["patch_result"] = json!("apple_rejected");
                output["apple_status"] = json!(status);
                output["apple_error_code"] = json!(code);
                false
            }
            Err(error) => {
                output["patch_result"] = json!("delivery_unknown");
                output["patch_error"] = json!(error.to_string());
                false
            }
        };
        // From here on always return the outcome instead of an error.
        match self.memory_snapshot(&mut transaction, target).await {
            Ok(after) => {
                let expected: BTreeSet<_> = before.capabilities.iter().collect();
                let others: BTreeSet<_> = after
                    .capabilities
                    .iter()
                    .filter(|id| !target.is_capability(id))
                    .collect();
                let preserved = expected == others;
                output["other_capabilities_unchanged"] = json!(preserved);
                output["state"] = json!(match (after.has_target(), preserved, accepted) {
                    (true, true, true) => "verified",
                    (true, true, false) => "enabled_but_delivery_unconfirmed",
                    (_, false, _) => "capabilities_changed_unexpectedly",
                    (false, true, _) => "not_enabled",
                });
                output["after"] = after.report();
            }
            Err(error) => {
                output["state"] = json!("readback_failed");
                output["readback_error"] = json!(error.to_string());
            }
        }
        if transaction.persist_overlay().is_err() {
            output["session_persisted"] = json!(false);
        }
        Ok(output)
    }
}

#[cfg(all(test, unix))]
#[path = "memory_limit_tests.rs"]
mod tests;
