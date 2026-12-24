//! Operator commands for reviewer monitoring and reply reconciliation.
use anyhow::Result;
use asc_mcp::reviewer::Reviewer;
use clap::Args;
use serde_json::{Value, json};

#[derive(Args)]
pub struct Check {
    /// Numeric App Store Connect app ID; defaults to ASC_REVIEW_APP_ID.
    #[arg(long)]
    app_id: Option<String>,
    /// Acknowledge this snapshot token locally instead of checking. Pass the
    /// same --app-id as the check that returned it.
    #[arg(long, value_name = "SNAPSHOT_TOKEN")]
    ack: Option<String>,
}

#[derive(Args)]
pub struct Reconcile {
    /// Numeric App Store Connect app ID recorded with the reply.
    #[arg(long)]
    app_id: String,
    #[arg(long)]
    submission_id: String,
    #[arg(long)]
    thread_id: String,
    /// Apply the action of an earlier preview. Without it, nothing is changed.
    #[arg(long, value_name = "CONFIRM_TOKEN")]
    confirm: Option<String>,
}

/// An explicit command opts in even when no session exists: it then reports the
/// missing authentication instead of looking like "no news".
fn reviewer() -> Result<Reviewer> {
    match Reviewer::from_env()? {
        Some(reviewer) => Ok(reviewer),
        None => Reviewer::new_default(),
    }
}

fn print(output: &Value) -> Result<()> {
    println!("{}", serde_json::to_string(output)?);
    Ok(())
}

pub async fn check(args: Check) -> Result<()> {
    let reviewer = reviewer()?;
    if let Some(token) = args.ack {
        return print(&match &args.app_id {
            Some(app) => reviewer.acknowledge_for(app, &token)?,
            None => reviewer.acknowledge(&token)?,
        });
    }
    let result = match &args.app_id {
        Some(app) => reviewer.check_updates_for(app).await,
        None => reviewer.check_updates().await,
    };
    match result {
        Ok(output) => print(&output),
        Err(error) => {
            print(&json!({"status":"blocked","reason":error.to_string()}))?;
            std::process::exit(2)
        }
    }
}

/// Preview and apply are separate runs, so a person sees the evidence first.
pub async fn reconcile(args: Reconcile) -> Result<()> {
    let output = reviewer()?
        .reconcile_reply(
            &args.app_id,
            &args.submission_id,
            &args.thread_id,
            args.confirm.as_deref(),
        )
        .await?;
    print(&output)
}
