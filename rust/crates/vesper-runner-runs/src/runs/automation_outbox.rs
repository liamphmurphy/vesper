//! Turns the trigger-fed `automation_outbox` (migration 00278) into
//! automation events. Postgres queues a row id whenever a person saves a
//! Knowledge page, Mail Butler records a triage decision, a recording reaches
//! 'ready', the approval poller sees a fresh PR approval or the PR sync poller
//! sees a pushed PR merge, close, fail or pass CI, or gain a review comment
//! (migration 00280); this worker loads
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
    PrApprovalEventSourceRow, PrFeedbackEventSourceRow, PrStateEventSourceRow,
    RecordingEventSourceRow,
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
                Ok(Some(ev)) => self.emit_event_at(ev, row.enqueued_at).await.map(|_| ()),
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
            TRIGGER_PR_EVENT => match row.detail.as_str() {
                "" => qa::get_pr_approval_event_source(&self.pool, row.source_id)
                    .await
                    .map_err(db)?
                    .map(|s| pr_approval_event(&s)),
                "merged" | "closed" => qa::get_pr_state_event_source(&self.pool, row.source_id)
                    .await
                    .map_err(db)?
                    .and_then(|s| pr_state_event(&s, &row.detail)),
                detail => qa::get_pr_feedback_event_source(&self.pool, row.source_id)
                    .await
                    .map_err(db)?
                    .and_then(|s| pr_feedback_event(&s, detail)),
            },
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

/// `owner/repo` from a GitHub PR URL, for the payload's `repo`.
fn repo_of(pr_url: &str) -> String {
    pr_url
        .strip_prefix("https://github.com/")
        .and_then(|rest| rest.split("/pull/").next())
        .unwrap_or_default()
        .to_owned()
}

/// A pushed PR merged or closed. `None` if it has since moved on (reopened).
fn pr_state_event(s: &PrStateEventSourceRow, state: &str) -> Option<AutomationEventInput> {
    if s.pr_state.as_deref() != Some(state) {
        return None;
    }
    let repo = repo_of(&s.pr_url);
    let number = s.pr_number.unwrap_or_default();
    Some(AutomationEventInput {
        workspace_id: s.workspace_id,
        user_id: Some(s.user_id),
        kind: TRIGGER_PR_EVENT.to_owned(),
        dedup_key: format!("pr_{state}:{}", s.id),
        // The title is the agent's, but the state came from GitHub.
        untrusted: true,
        summary: format!("PR {state}: {repo}#{number} {}", s.title),
        payload: object(json!({
            "event_type": state,
            "repo": repo,
            "pr_number": number,
            "title": s.title,
            "url": s.pr_url,
            "branch": s.branch,
            "chat_id": s.chat_id.to_string(),
            "push_request_id": s.id.to_string(),
        })),
        ..AutomationEventInput::default()
    })
}

fn check_names(failed: &Value) -> Vec<String> {
    failed
        .as_array()
        .map(|checks| {
            checks
                .iter()
                .filter_map(|c| c.get("name").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The newest comment across the unresolved threads: (author, body, path).
fn latest_comment(threads: &Value) -> Option<(String, String, String)> {
    let mut best: Option<(&str, (String, String, String))> = None;
    for th in threads.as_array()? {
        let path = th.get("path").and_then(Value::as_str).unwrap_or_default();
        for c in th
            .get("comments")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let at = c
                .get("created_at")
                .and_then(Value::as_str)
                .unwrap_or_default();
            // RFC 3339 UTC timestamps order as text.
            if best.as_ref().is_none_or(|(b, _)| at > *b) {
                let text = |k: &str| {
                    c.get(k)
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                };
                best = Some((at, (text("author"), text("body"), path.to_owned())));
            }
        }
    }
    best.map(|(_, c)| c)
}

/// CI failed or passed, or a review comment arrived, on a pushed PR.
/// `None` when the state has already moved past what queued it (CI fixed
/// before the worker ran, threads resolved).
fn pr_feedback_event(s: &PrFeedbackEventSourceRow, detail: &str) -> Option<AutomationEventInput> {
    let at = |t: Option<chrono::DateTime<chrono::Utc>>| {
        t.map(|t| t.to_rfc3339_opts(SecondsFormat::Secs, true))
            .unwrap_or_default()
    };
    let (dedup_key, headline) = match detail {
        "ci_failed" if s.ci_state == "failing" => (
            format!(
                "pr_ci_failed:{}:{}:{}",
                s.id,
                s.head_sha,
                at(s.ci_failed_at)
            ),
            format!("CI failed ({})", check_names(&s.failed_checks).join(", ")),
        ),
        "ci_passed" if s.ci_state == "passing" => (
            format!("pr_ci_passed:{}:{}", s.id, s.head_sha),
            "CI passed".to_owned(),
        ),
        "review_comment" if s.unresolved_threads > 0 => (
            format!("pr_review:{}:{}", s.id, at(s.review_updated_at)),
            format!("{} unresolved review thread(s)", s.unresolved_threads),
        ),
        _ => return None,
    };
    let repo = repo_of(&s.pr_url);
    let number = s.pr_number.unwrap_or_default();
    let title = s.title.clone().unwrap_or_default();
    let mut payload = json!({
        "event_type": detail,
        "repo": repo,
        "pr_number": number,
        "title": title,
        "url": s.pr_url,
        "branch": s.branch.clone().unwrap_or_default(),
        "head_sha": s.head_sha,
        "ci_state": s.ci_state,
        "failed_checks": check_names(&s.failed_checks),
        "unresolved_threads": s.unresolved_threads,
    });
    if let Some(chat) = s.chat_id {
        payload["chat_id"] = json!(chat.to_string());
    }
    if detail == "review_comment"
        && let Some((author, body, path)) = latest_comment(&s.review_threads)
    {
        payload["reviewer"] = json!(author);
        payload["comment"] = json!(body);
        payload["path"] = json!(path);
    }
    Some(AutomationEventInput {
        workspace_id: s.workspace_id,
        user_id: s.user_id,
        kind: TRIGGER_PR_EVENT.to_owned(),
        dedup_key,
        // Check output and review comments come from GitHub.
        untrusted: true,
        summary: format!("{headline}: {repo}#{number} {title}"),
        payload: object(payload),
        ..AutomationEventInput::default()
    })
}
