//! Read-only App Review access for notifications. Never takes the monitor lock and never reads
//! or writes monitor state or snapshots, so acknowledgements are unaffected by polling.
use super::{MAX_BODY, Reviewer, identifier, monitor, status};
use crate::notify::model::{AppMeta, ReviewerMessageSnap, SubmissionSnap, VersionSnap};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashSet},
    path::Path,
    time::Duration,
};

const SCHEMA: &str = "reviewer_api_error_response";

pub(crate) struct AppleMessagesRead {
    /// Every Apple message, or `None` when Apple left out part of any message: comparing such a
    /// read would report the message as new or edited once the missing part returns.
    pub messages: Option<Vec<ReviewerMessageSnap>>,
    /// Messages without sender information, or Apple messages without a body or date.
    pub partial_messages: usize,
    /// Messages whose stated sender type is not a known one. They are not treated as Apple's.
    pub skipped_unknown_actors: usize,
}

enum Sender {
    Apple,
    Other,
    /// Apple stated a type that is not a known one.
    Unknown,
    /// The response does not say who sent the message.
    Missing,
}

fn sender(response: &Value, message: &Value) -> Sender {
    let Some(actor) = message
        .pointer("/relationships/fromActor/data")
        .and_then(|reference| status::find_included(response, reference))
        .filter(|actor| actor["type"] == "actors")
        .map(|actor| &actor["attributes"])
    else {
        return Sender::Missing;
    };
    match actor["actorType"].as_str() {
        Some("APPLE") => Sender::Apple,
        Some("DEVELOPER" | "USER") => Sender::Other,
        _ if ["userEmail", "userFirstName", "apiKeyId"]
            .iter()
            .any(|key| actor[*key].is_string()) =>
        {
            Sender::Other
        }
        Some(kind) if !kind.is_empty() => Sender::Unknown,
        _ => Sender::Missing,
    }
}

/// Sorted codes. A linked rejection that Apple did not include makes the read partial: reporting
/// it without codes would look like an edited message now and again once it resolves.
fn rejection_codes(response: &Value, message: &Value) -> Result<Vec<String>> {
    let references = match message.pointer("/relationships/rejections/data") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(references)) => references,
        Some(_) => bail!("{SCHEMA}: malformed rejection references"),
    };
    let mut codes = BTreeSet::new();
    for reference in references {
        let reasons = status::find_included(response, reference)
            .and_then(|item| item.pointer("/attributes/reasons"))
            .and_then(Value::as_array)
            .context("reviewer_api_error_response: unresolved rejection")?;
        for reason in reasons {
            codes.insert(reason["reasonCode"].as_str().context(SCHEMA)?.to_owned());
        }
    }
    Ok(codes.into_iter().collect())
}

/// Absent is `None`; a present value of another type is not a readable message.
fn optional_text(attributes: &Value, key: &str) -> Result<Option<String>> {
    match &attributes[key] {
        Value::Null => Ok(None),
        Value::String(text) => Ok(Some(text.clone())),
        _ => bail!("{SCHEMA}: malformed message"),
    }
}

fn items(response: &Value) -> Result<&Vec<Value>> {
    response["data"].as_array().context(SCHEMA)
}

fn id(value: &Value) -> Result<&str> {
    value["id"]
        .as_str()
        .filter(|id| identifier(id))
        .context(SCHEMA)
}

fn owned(value: &Value, key: &str) -> Option<String> {
    value[key].as_str().map(str::to_owned)
}

fn check_app(app_id: &str) -> Result<()> {
    if !monitor::valid_app(app_id) {
        bail!("invalid app_id: digits only");
    }
    Ok(())
}

impl Reviewer {
    pub(crate) fn cookie_path(&self) -> &Path {
        &self.cookie_path
    }
    pub(crate) fn state_root_path(&self) -> &Path {
        &self.root
    }
    pub(crate) fn renewal_wait(&self) -> Duration {
        self.recovery_wait
    }
    #[cfg(test)]
    pub(crate) fn set_renewal_wait(&mut self, wait: Duration) {
        self.recovery_wait = wait;
    }
    pub(crate) fn is_auth_error(error: &anyhow::Error) -> bool {
        status::authentication_error(error)
    }

    /// Every Apple message of one app; a partial list is never returned as `messages`.
    pub(crate) async fn fetch_apple_messages_readonly(
        &self,
        app_id: &str,
    ) -> Result<AppleMessagesRead> {
        check_app(app_id)?;
        self.within(self.limits.item, async {
            let path = format!("/iris/v1/apps/{app_id}/reviewSubmissions");
            let submissions = self.pages(&path, &[("limit", "200")]).await?;
            let ids = items(&submissions)?
                .iter()
                .map(|submission| id(submission).map(str::to_owned))
                .collect::<Result<Vec<_>>>()?;
            self.apple_messages(&ids).await
        })
        .await
    }

    /// Same as `fetch_apple_messages_readonly` for an app's already complete submission list,
    /// so a caller that has just read it does not request it twice.
    pub(crate) async fn fetch_submission_messages_readonly(
        &self,
        submission_ids: &[String],
    ) -> Result<AppleMessagesRead> {
        self.within(self.limits.item, self.apple_messages(submission_ids))
            .await
    }

    async fn apple_messages(&self, submission_ids: &[String]) -> Result<AppleMessagesRead> {
        let mut messages = Vec::new();
        let (mut partial_messages, mut skipped_unknown_actors) = (0, 0);
        let (mut seen_threads, mut seen_messages) = (HashSet::new(), HashSet::new());
        let mut size = 0;
        for submission_id in submission_ids {
            if !identifier(submission_id) {
                bail!("{SCHEMA}");
            }
            let query = [
                ("filter[reviewSubmission]", submission_id.as_str()),
                ("limit", "200"),
            ];
            let threads = self
                .pages("/iris/v1/resolutionCenterThreads", &query)
                .await?;
            for thread in items(&threads)? {
                let thread_id = id(thread)?;
                if !seen_threads.insert(thread_id.to_owned()) {
                    continue;
                }
                let path = format!(
                    "/iris/v1/resolutionCenterThreads/{thread_id}/resolutionCenterMessages"
                );
                let query = [("include", "fromActor,rejections"), ("limit", "200")];
                let response = self.pages(&path, &query).await?;
                for message in items(&response)? {
                    let message_id = message["id"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .context(SCHEMA)?;
                    match sender(&response, message) {
                        Sender::Apple => (),
                        Sender::Other => continue,
                        Sender::Unknown => {
                            skipped_unknown_actors += 1;
                            continue;
                        }
                        Sender::Missing => {
                            partial_messages += 1;
                            continue;
                        }
                    }
                    if !seen_messages.insert(message_id.to_owned()) {
                        continue;
                    }
                    let attributes = &message["attributes"];
                    if !attributes.is_object() {
                        bail!("{SCHEMA}: malformed message");
                    }
                    let snap = ReviewerMessageSnap {
                        id: message_id.to_owned(),
                        thread_id: thread_id.to_owned(),
                        submission_id: submission_id.clone(),
                        created_date: optional_text(attributes, "createdDate")?,
                        body_html: optional_text(attributes, "messageBody")?,
                        rejection_codes: rejection_codes(&response, message)?,
                    };
                    // Both are part of what is compared between polls.
                    if snap.body_html.is_none() || snap.created_date.is_none() {
                        partial_messages += 1;
                        continue;
                    }
                    size += snap.body_html.as_ref().map_or(0, String::len) + message_id.len();
                    if size > MAX_BODY {
                        bail!("reviewer_response_invalid: aggregate too large");
                    }
                    messages.push(snap);
                }
            }
        }
        Ok(AppleMessagesRead {
            messages: (partial_messages == 0).then_some(messages),
            partial_messages,
            skipped_unknown_actors,
        })
    }

    pub(crate) async fn list_apps_readonly(&self) -> Result<Vec<AppMeta>> {
        let apps = self.within(self.limits.item, self.list_apps()).await?;
        Ok(apps
            .iter()
            .filter_map(|app| {
                let id = app["id"].as_str().filter(|id| monitor::valid_app(id))?;
                Some(AppMeta {
                    id: id.to_owned(),
                    name: owned(app, "name"),
                    bundle_id: owned(app, "bundle_id"),
                })
            })
            .collect())
    }

    /// Versions and submissions, both complete. A row without a state fails the read.
    pub(crate) async fn fetch_app_status_readonly(
        &self,
        app_id: &str,
    ) -> Result<(Vec<VersionSnap>, Vec<SubmissionSnap>)> {
        check_app(app_id)?;
        let (versions, submissions) = self
            .within(self.limits.item, self.fetch_app(app_id))
            .await?;
        let versions = versions
            .iter()
            .map(|version| {
                Ok(VersionSnap {
                    id: owned(version, "id").context(SCHEMA)?,
                    platform: owned(version, "platform"),
                    version_string: owned(version, "version_string"),
                    state: status::current_state(version).context(SCHEMA)?.to_owned(),
                })
            })
            .collect::<Result<_>>()?;
        let submissions = submissions
            .iter()
            .map(|submission| {
                Ok(SubmissionSnap {
                    id: owned(submission, "id").context(SCHEMA)?,
                    platform: owned(submission, "platform"),
                    state: owned(submission, "state").context(SCHEMA)?,
                    version_id: owned(submission, "version_id"),
                })
            })
            .collect::<Result<_>>()?;
        Ok((versions, submissions))
    }
}
