//! Turns the trigger-fed `automation_outbox` (migration 00278) into
//! automation events. Postgres queues a row id whenever a person saves a
//! Knowledge page, Mail Butler records a triage decision, a recording reaches
//! 'ready' or the approval poller sees a fresh PR approval; this worker loads
//! each row, builds the event its trigger kind expects and hands it to
//! [`Service::emit_event`].
//!
//! Delivery is at least once: rows are deleted only after their events were
//! emitted, and every event carries a stable dedup key so a retry after a
//! crash fires nothing twice.

use std::time::Duration;

use chrono::SecondsFormat;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;
use vesper_core::error::AppError;

use super::Service;
use super::automations::{
    AutomationEventInput, TRIGGER_KNOWLEDGE_UPDATED, TRIGGER_MAIL_MATCHED, TRIGGER_PR_EVENT,
    TRIGGER_RECORDING_FINISHED,
};
use crate::store::automations::{
    self as qa, AutomationOutboxRow, KnowledgeEventSourceRow, MailTriageEventSourceRow,
    PrApprovalEventSourceRow, RecordingEventSourceRow,
};

/// Queue rows one drain handles before it checks for cancellation again.
const OUTBOX_BATCH: i64 = 100;

/// How often the worker checks the queue. Mail syncs every 15s, so a few
/// seconds here adds little to the time from a write to its workflow.
const OUTBOX_POLL: Duration = Duration::from_secs(5);

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

impl Service {
    /// Drains `automation_outbox` every few seconds until `cancel` fires.
    pub async fn run_automation_outbox(&self, cancel: CancellationToken) {
        let mut ticker = tokio::time::interval(OUTBOX_POLL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = cancel.cancelled() => return,
                _ = ticker.tick() => {}
            }
            loop {
                match self.drain_automation_outbox().await {
                    // A full batch means more may be waiting.
                    Ok(handled) if handled == OUTBOX_BATCH as usize && !cancel.is_cancelled() => {}
                    Ok(_) => break,
                    Err(e) => {
                        if !cancel.is_cancelled() {
                            tracing::debug!(err = %e, "automation outbox drain error");
                        }
                        break;
                    }
                }
            }
        }
    }

    /// Emits the events for up to one batch of queued rows and deletes the
    /// rows it handled. Returns how many rows it handled.
    ///
    /// A row whose source is gone (or no longer qualifies, like a recording
    /// that left 'ready') is dropped. A database error stops the batch and
    /// leaves the remaining rows queued for the next drain.
    pub async fn drain_automation_outbox(&self) -> Result<usize, AppError> {
        let rows = qa::list_automation_outbox(&self.pool, OUTBOX_BATCH)
            .await
            .map_err(db)?;
        let mut handled = Vec::with_capacity(rows.len());
        let mut failure = None;
        for row in &rows {
            let emitted = match self.outbox_event(row).await {
                Ok(Some(ev)) => self.emit_event(ev).await.map(|_| ()),
                Ok(None) => Ok(()),
                Err(e) => Err(e),
            };
            match emitted {
                Ok(()) => handled.push(row.id),
                Err(e) => {
                    failure = Some(e);
                    break;
                }
            }
        }
        if !handled.is_empty() {
            qa::delete_automation_outbox(&self.pool, &handled)
                .await
                .map_err(db)?;
        }
        match failure {
            Some(e) => Err(e),
            None => Ok(handled.len()),
        }
    }

    /// Loads a queued row's source and builds its event; `None` drops it.
    async fn outbox_event(
        &self,
        row: &AutomationOutboxRow,
    ) -> Result<Option<AutomationEventInput>, AppError> {
        let ev = match row.kind.as_str() {
            TRIGGER_KNOWLEDGE_UPDATED => qa::get_knowledge_event_source(&self.pool, row.source_id)
                .await
                .map_err(db)?
                .map(|s| knowledge_event(&s)),
            TRIGGER_MAIL_MATCHED => qa::get_mail_triage_event_source(&self.pool, row.source_id)
                .await
                .map_err(db)?
                .map(|s| mail_event(&s)),
            TRIGGER_RECORDING_FINISHED => qa::get_recording_event_source(&self.pool, row.source_id)
                .await
                .map_err(db)?
                .map(|s| recording_event(&s)),
            TRIGGER_PR_EVENT => qa::get_pr_approval_event_source(&self.pool, row.source_id)
                .await
                .map_err(db)?
                .map(|s| pr_approval_event(&s)),
            // The table's CHECK constraint rules this out; drop rather than
            // wedge the queue if it ever changes without this match.
            other => {
                tracing::warn!(kind = other, "unknown automation outbox kind");
                None
            }
        };
        Ok(ev)
    }
}

fn object(v: Value) -> Option<Map<String, Value>> {
    match v {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

/// A page's `tags` property as the comma-separated text trigger filters match.
fn page_tags(properties: &Value) -> String {
    match properties.get("tags") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        _ => String::new(),
    }
}

fn knowledge_event(s: &KnowledgeEventSourceRow) -> AutomationEventInput {
    AutomationEventInput {
        workspace_id: s.workspace_id,
        user_id: Some(s.user_id),
        kind: TRIGGER_KNOWLEDGE_UPDATED.to_owned(),
        dedup_key: format!("page:{}:{}", s.page_id, s.version_id),
        summary: format!("Knowledge page saved: {} ({})", s.title, s.path),
        payload: object(json!({
            "page_id": s.page_id.to_string(),
            "version_id": s.version_id.to_string(),
            "path": s.path,
            "title": s.title,
            "tags": page_tags(&s.properties),
            "note": s.note,
        })),
        ..AutomationEventInput::default()
    }
}

fn mail_event(s: &MailTriageEventSourceRow) -> AutomationEventInput {
    AutomationEventInput {
        workspace_id: s.workspace_id,
        user_id: Some(s.user_id),
        kind: TRIGGER_MAIL_MATCHED.to_owned(),
        dedup_key: format!("mail:{}", s.log_id),
        // Sender, subject and the triage reason come from an outside email.
        untrusted: true,
        summary: format!(
            "Mail triaged ({} -> {}): {}",
            s.action, s.target_folder, s.subject
        ),
        payload: object(json!({
            "log_id": s.log_id.to_string(),
            "account_id": s.account_id.to_string(),
            "from_email": s.from_email,
            "from_name": s.from_name,
            "subject": s.subject,
            "source_folder": s.source_folder,
            "target_folder": s.target_folder,
            "action": s.action,
            "tier": s.tier,
            "reason": s.reason,
            "dry_run": s.dry_run,
        })),
        ..AutomationEventInput::default()
    }
}

fn recording_event(s: &RecordingEventSourceRow) -> AutomationEventInput {
    AutomationEventInput {
        workspace_id: s.workspace_id,
        user_id: Some(s.user_id),
        kind: TRIGGER_RECORDING_FINISHED.to_owned(),
        dedup_key: format!("recording:{}", s.id),
        summary: format!(
            "Meeting recording ready: {} ({}m)",
            s.title,
            (s.duration_ms / 60_000).max(1)
        ),
        payload: object(json!({
            "recording_id": s.id.to_string(),
            "title": s.title,
            "source_kind": s.source_kind,
            "duration_ms": s.duration_ms,
            "duration_sec": s.duration_ms / 1000,
            "summary": s.summary_md,
            "transcript": s.transcript_text,
        })),
        ..AutomationEventInput::default()
    }
}

fn pr_approval_event(s: &PrApprovalEventSourceRow) -> AutomationEventInput {
    let approved_at = s.approved_at.to_rfc3339_opts(SecondsFormat::Secs, true);
    let approver = if s.approver.is_empty() {
        "a reviewer"
    } else {
        s.approver.as_str()
    };
    AutomationEventInput {
        workspace_id: s.workspace_id,
        // Approvals are tracked per workspace, not per person.
        user_id: None,
        kind: TRIGGER_PR_EVENT.to_owned(),
        // A newer approving review on the same PR is a new event.
        dedup_key: format!("pr_approved:{}:{approved_at}", s.id),
        // The title and approver come from GitHub.
        untrusted: true,
        summary: format!(
            "PR approved by {approver}: {}#{} {}",
            s.repository, s.number, s.title
        ),
        payload: object(json!({
            "event_type": "approved",
            "repo": s.repository,
            "pr_number": s.number,
            "title": s.title,
            "url": s.url,
            "approver": s.approver,
            "approved_at": approved_at,
        })),
        ..AutomationEventInput::default()
    }
}
