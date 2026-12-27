//! Operator-only, audited reconciliation of an unfinished reply record.
//!
//! Not an MCP tool. It reads Apple with GETs only and changes nothing but local files. A
//! preview returns the evidence and a token bound to it; applying re-reads everything and
//! refuses when the evidence changed. `delivered` needs a matching developer message. An
//! attempt without that proof can only be archived, which keeps its delivery unknown.
use super::*;

pub(super) const ARCHIVED: &str = "archived";
/// Leaves time for a slow delivery to appear before an attempt can be archived.
const MIN_AGE_SECS: i64 = 86_400;

struct Evidence {
    action: Option<&'static str>,
    message_id: Option<String>,
    blockers: Vec<&'static str>,
    warnings: Vec<&'static str>,
    new_developer_messages: Vec<String>,
}

impl Reviewer {
    async fn reconcile_evidence(&self, pin: &Pinned, record: &Record) -> Result<Evidence> {
        let tid = record.thread_id.as_str();
        self.verify_membership(pin, &record.app_id, &record.submission_id)
            .await?;
        // Unlike a send, reconciliation must also work on a closed thread.
        let threads = self
            .pages_with(
                "/iris/v1/resolutionCenterThreads",
                &[
                    ("filter[reviewSubmission]", record.submission_id.as_str()),
                    ("limit", "200"),
                ],
                Some(pin),
            )
            .await?;
        if !threads["data"]
            .as_array()
            .is_some_and(|d| d.iter().any(|t| t["id"] == tid))
        {
            bail!("reviewer_reply_target_mismatch: thread does not belong to the submission");
        }
        let ctx = self.thread_messages(pin, tid).await?;
        let new_developer_messages: Vec<String> = ctx
            .msgs
            .iter()
            .filter(|m| m.actor == Actor::Developer && !record.prior_message_ids.contains(&m.id))
            .map(|m| m.id.clone())
            .collect();
        if let Some(message_id) = Self::delivered_message(&ctx, record) {
            return Ok(Evidence {
                action: Some("mark_delivered"),
                message_id: Some(message_id),
                blockers: vec![],
                warnings: vec![],
                new_developer_messages,
            });
        }
        let (mut blockers, mut warnings) = (Vec::new(), Vec::new());
        if !self.draft_data(pin, tid).await?.is_null() {
            blockers.push("remote_draft_exists: resume it or discard it in App Store Connect");
        }
        if record.intent_at > Utc::now().timestamp() - MIN_AGE_SECS {
            blockers.push("too_recent: an attempt can be archived 24 hours after it started");
        }
        if matches!(record.state.as_str(), "send_attempted" | "accepted") {
            warnings.push("a send was attempted; Apple may have received this message");
        }
        if !new_developer_messages.is_empty() {
            warnings.push(
                "newer developer messages exist with a different body; one may be this reply",
            );
        }
        Ok(Evidence {
            action: blockers.is_empty().then_some("archive_unresolved"),
            message_id: None,
            blockers,
            warnings,
            new_developer_messages,
        })
    }

    /// Preview with `confirm: None`; apply with the token from that preview.
    pub async fn reconcile_reply(
        &self,
        app: &str,
        sid: &str,
        tid: &str,
        confirm: Option<&str>,
    ) -> Result<Value> {
        if ![app, sid, tid].into_iter().all(valid_id) {
            bail!("invalid identifier argument");
        }
        let _lock = ThreadLock::acquire(&self.root, tid)?;
        let Some(mut record) = self.load_record(tid)? else {
            return Ok(json!({"status":"no_record","thread_id":tid,"changed":false}));
        };
        if record.app_id != app || record.submission_id != sid {
            bail!(
                "reviewer_reply_target_mismatch: the recorded attempt targets a different app or submission"
            );
        }
        if matches!(record.state.as_str(), "delivered" | "reset" | ARCHIVED) {
            return Ok(
                json!({"status":"nothing_to_reconcile","phase":record.state,"thread_id":tid,"changed":false}),
            );
        }
        let pin = self.pin().await?;
        let evidence = self.reconcile_evidence(&pin, &record).await?;
        let mut summary = json!({"thread_id":tid,"phase":record.state,"action":evidence.action,"message_id":evidence.message_id,
            "blockers":evidence.blockers,"warnings":evidence.warnings,"new_developer_message_ids":evidence.new_developer_messages});
        let previous = serde_json::to_value(&record)?;
        let token = digest(&serde_json::to_vec(
            &json!({"record":previous,"evidence":summary}),
        )?);
        let Some(confirm) = confirm else {
            summary["status"] = json!("preview");
            summary["changed"] = json!(false);
            summary["confirm_token"] = json!(evidence.action.map(|_| token));
            return Ok(summary);
        };
        let Some(action) = evidence.action else {
            bail!(
                "reviewer_reconcile_refused: this attempt cannot be reconciled yet; run a preview"
            );
        };
        if confirm != token {
            bail!(
                "reviewer_reconcile_stale: evidence changed or the token is wrong; run a preview"
            );
        }
        self.check_pin(&pin).await?;
        // The audit copy is saved first, so a crash can lose the change but not the history.
        let audit = self.root.join(format!(
            "reply-{tid}.audit-{}.json",
            Utc::now().timestamp_millis()
        ));
        atomic_json(
            &audit,
            &json!({"reconciled_at":Utc::now().to_rfc3339(),"evidence":summary,"previous_record":previous}),
        )?;
        record.state = if action == "mark_delivered" {
            record.response_message_id = evidence.message_id;
            "delivered".into()
        } else {
            ARCHIVED.into()
        };
        self.save_record(&record)?;
        summary["status"] = json!(record.state);
        summary["changed"] = json!(true);
        summary["audit_path"] = json!(audit);
        Ok(summary)
    }
}

#[cfg(test)]
mod tests;
