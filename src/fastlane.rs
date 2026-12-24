//! Opt-in, readonly `fastlane match` on the operator's own Mac.
//!
//! Disabled unless `ASC_FASTLANE_MATCH_ENABLED=true`, and never available over
//! HTTP. The operator's Matchfile and optional Appfile are Ruby code that
//! Fastlane evaluates with the match credentials. Their bytes are pinned at
//! startup and staged alone in a private directory for each run, so a
//! Fastfile, `.env`, plugin or later edit is never used. Fastlane output is
//! classified while it streams and is never stored, logged or returned.
use anyhow::Result;
use serde_json::Value;
use std::sync::Arc;

mod command;
mod config;
mod error;
mod pin;
mod runner;
mod scan;
mod staging;
mod state;
mod sync;
#[cfg(all(test, unix))]
mod tests;
mod tools;

pub use command::{CommandOutcome, CommandRunner, CommandSpec};
pub use config::Config;
pub use error::ErrorCode;
pub use scan::Signals;

const STATUS: &str = "get_fastlane_match_status";
const SYNC: &str = "sync_fastlane_match";

/// Tools of the default, disabled configuration: none.
pub fn tools() -> Vec<Value> {
    tools_for(&Config::default(), false)
}

/// `local_exec` is true only for stdio, whose client already runs as the
/// operator.
pub fn tools_for(cfg: &Config, local_exec: bool) -> Vec<Value> {
    if local_exec && cfg.is_enabled() {
        tools::descriptors()
    } else {
        Vec::new()
    }
}

/// Handles nothing: the default configuration is disabled.
pub async fn handle(name: &str, args: &Value) -> Result<Option<Value>> {
    handle_with(&Config::default(), false, name, args).await
}

/// `None` means that the tool is not one of ours or the feature is disabled.
/// Failures of a run are [`ErrorCode`] values.
pub async fn handle_with(
    cfg: &Config,
    local_exec: bool,
    name: &str,
    args: &Value,
) -> Result<Option<Value>> {
    dispatch(cfg, local_exec, Arc::new(runner::SystemRunner), name, args).await
}

async fn dispatch<R: CommandRunner + 'static>(
    cfg: &Config,
    local_exec: bool,
    runner: Arc<R>,
    name: &str,
    args: &Value,
) -> Result<Option<Value>> {
    let Some(settings) = cfg.settings() else {
        return Ok(None);
    };
    if !matches!(name, STATUS | SYNC) {
        return Ok(None);
    }
    if !local_exec {
        return Err(ErrorCode::StdioOnly.into());
    }
    let value = if name == STATUS {
        tools::parse_status(args)?;
        sync::status(settings, runner).await?
    } else {
        let request = tools::parse_sync(settings, args)?;
        sync::sync(settings, runner, request).await?
    };
    Ok(Some(value))
}
