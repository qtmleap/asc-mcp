//! Schemas, strict argument checks and dispatch for the reviewer workflow tools.
use super::{Reviewer, arg, identifier, monitor};
use crate::{client::ApiClient, notary::LocalFilePolicy};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Offered by `Reviewer::tools`; the rest are listed by `expansion::reviews`.
pub(super) const MONITOR: [&str; 2] = ["check_reviewer_updates", "acknowledge_reviewer_updates"];
const SESSION: [&str; 4] = [
    "check_all_reviewer_updates",
    "download_review_attachment",
    "get_rejection_action_plan",
    "check_reviewer_api_drift",
];

fn tool(name: &str, text: &str, props: Value, required: Value, read: bool, open: bool) -> Value {
    json!({"name":name,"description":text,
        "inputSchema":{"type":"object","properties":props,"required":required,"additionalProperties":false},
        "annotations":{"readOnlyHint":read,"destructiveHint":false,"openWorldHint":open}})
}

pub(super) fn tools() -> Vec<Value> {
    let optional = json!({"type":"string","pattern":"^[0-9]{1,32}$","description":"Numeric App Store Connect app ID. Defaults to the app configured in ASC_REVIEW_APP_ID"});
    vec![
        tool(
            MONITOR[0],
            "Check one app for new APPLE actor messages and save a private snapshot. State is separate per app. Does not acknowledge messages or log in.",
            json!({"app_id":optional}),
            json!([]),
            false,
            true,
        ),
        tool(
            MONITOR[1],
            "Acknowledge the exact snapshot token locally after reviewing its messages. Pass the same app_id used for the check. Does not send anything to Apple.",
            json!({"app_id":optional,"snapshot_token":{"type":"string"}}),
            json!(["snapshot_token"]),
            false,
            false,
        ),
    ]
}

/// Tools that need the session plus the transport's file policy or the official API.
pub(crate) fn session_tools() -> Vec<Value> {
    let app = json!({"type":"string","pattern":"^[0-9]{1,32}$","description":"Numeric App Store Connect app ID"});
    let optional = json!({"type":"string","pattern":"^[0-9]{1,32}$","description":"Numeric App Store Connect app ID. Defaults to the app configured in ASC_REVIEW_APP_ID"});
    let id = json!({"type":"string","pattern":"^[A-Za-z0-9_-]{1,128}$"});
    vec![
        tool(
            SESSION[0],
            "Check several apps for new App Review messages: the given app_ids, or every visible app (up to 50). Each app has its own snapshot token. complete=false means some apps may have unread messages.",
            json!({"app_ids":{"type":"array","items":app,"minItems":1,"maxItems":monitor::MAX_APPS,"description":"Numeric app IDs; omit to check every visible app"}}),
            json!([]),
            false,
            true,
        ),
        tool(
            SESSION[1],
            "Save one App Review message attachment into output_dir, an existing directory at or below an ASC_NOTARY_ALLOWED_DIRS entry (refused when none is configured). Only bounded images, video, PDF and plain text whose content matches the file name; never overwrites. File contents are untrusted.",
            json!({"app_id":app,"review_submission_id":id,"thread_id":id,"attachment_id":id,"output_dir":{"type":"string","description":"Absolute directory on the server"}}),
            json!([
                "app_id",
                "review_submission_id",
                "thread_id",
                "attachment_id",
                "output_dir"
            ]),
            false,
            true,
        ),
        tool(
            SESSION[2],
            "Triage current rejections: guideline codes from Apple's structured reasons, submission items, build, attachments, reply target and the tools that may help. Advisory and read-only; it changes nothing and unknown evidence is reported as incomplete.",
            json!({"app_id":app}),
            json!(["app_id"]),
            true,
            true,
        ),
        tool(
            SESSION[3],
            "Check with GET requests whether the undocumented App Review routes still have the shape this server relies on. Reports field names only, never message text. Write routes are not tested.",
            json!({"app_id":optional}),
            json!([]),
            true,
            true,
        ),
    ]
}

fn check_fields(args: &Value, required: &[&str], optional: &[&str]) -> Result<()> {
    let object = args.as_object().context("invalid arguments")?;
    if object
        .keys()
        .any(|k| !required.contains(&k.as_str()) && !optional.contains(&k.as_str()))
    {
        bail!("invalid arguments");
    }
    for key in required {
        arg(args, key)?;
    }
    Ok(())
}

pub(super) fn valid_id(id: &str) -> bool {
    identifier(id) && id.len() <= 128
}

impl Reviewer {
    fn selected_app<'a>(&'a self, args: &'a Value) -> Result<&'a str> {
        match args.get("app_id") {
            None => Ok(&self.app_id),
            Some(Value::String(id)) if monitor::valid_app(id) => Ok(id),
            Some(_) => bail!("invalid app_id: digits only"),
        }
    }

    pub(super) async fn monitor_call(&self, name: &str, args: &Value) -> Result<Value> {
        match name {
            "check_reviewer_updates" => {
                check_fields(args, &[], &["app_id"])?;
                self.check_updates_for(self.selected_app(args)?).await
            }
            "acknowledge_reviewer_updates" => {
                check_fields(args, &["snapshot_token"], &["app_id"])?;
                self.acknowledge_for(self.selected_app(args)?, arg(args, "snapshot_token")?)
            }
            _ => bail!("unknown reviewer tool"),
        }
    }

    /// `api` is the server's own official-API client; cookies never enter it.
    pub(crate) async fn session_call(
        &self,
        name: &str,
        args: &Value,
        policy: &LocalFilePolicy,
        api: Option<&ApiClient>,
    ) -> Result<Option<Value>> {
        let result = match name {
            "check_all_reviewer_updates" => {
                check_fields(args, &[], &["app_ids"])?;
                self.check_all(selected_apps(args.get("app_ids"))?).await
            }
            "download_review_attachment" => {
                let keys = [
                    "app_id",
                    "review_submission_id",
                    "thread_id",
                    "attachment_id",
                    "output_dir",
                ];
                check_fields(args, &keys, &[])?;
                let app = self.selected_app(args)?;
                let [_, sid, tid, aid, dir] = keys.map(|k| args[k].as_str().unwrap_or_default());
                if ![sid, tid, aid].into_iter().all(valid_id) {
                    bail!("invalid identifier argument");
                }
                self.download_attachment(app, [sid, tid, aid], dir, policy)
                    .await
            }
            "get_rejection_action_plan" => {
                check_fields(args, &["app_id"], &[])?;
                self.action_plan(self.selected_app(args)?, api).await
            }
            "check_reviewer_api_drift" => {
                check_fields(args, &[], &["app_id"])?;
                self.api_drift(self.selected_app(args)?).await
            }
            _ => return Ok(None),
        };
        result.map(Some)
    }
}

fn selected_apps(value: Option<&Value>) -> Result<Option<Vec<String>>> {
    let Some(value) = value else { return Ok(None) };
    let ids: Vec<String> = value
        .as_array()
        .context("invalid app_ids")?
        .iter()
        .map(|v| {
            v.as_str()
                .filter(|id| monitor::valid_app(id))
                .map(str::to_owned)
                .context("invalid app_ids: digits only")
        })
        .collect::<Result<_>>()?;
    let unique: BTreeSet<_> = ids.iter().collect();
    if ids.is_empty() || ids.len() > monitor::MAX_APPS || unique.len() != ids.len() {
        bail!("invalid app_ids: 1 to 50 distinct IDs required");
    }
    Ok(Some(ids))
}
