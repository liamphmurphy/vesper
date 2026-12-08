//! Approval decisions and pause/resume/cancel controls from people.
//! Port of `server/internal/runs/approvals.go`.

use std::time::Duration;

use regex::Regex;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::{Service, TERMINAL, event, is_chat_purpose, recompute_agent_status};
use crate::store::models::{ApprovalRequest, Run};
use crate::store::{chat, runner, runs as q};

/// How often waits re-check state when [`Service::poll`] is unset.
pub const DEFAULT_POLL: Duration = Duration::from_millis(500);

/// Bounds long-polls below typical MCP tool-call timeouts; agents call again
/// on timeout.
pub const MAX_WAIT: Duration = Duration::from_secs(50);

impl Service {
    /// How often waits re-check state (Go `poll`).
    pub fn poll_interval(&self) -> Duration {
        self.poll.filter(|d| !d.is_zero()).unwrap_or(DEFAULT_POLL)
    }

    /// Approves or denies a pending approval request.
    pub async fn decide(
        &self,
        ws: Uuid,
        user_id: Uuid,
        approval_id: Uuid,
        approve: bool,
        note: &str,
    ) -> Result<ApprovalRequest, AppError> {
        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
        let cur = q::lock_approval(&mut *tx, approval_id, ws)
            .await
            .map_err(AppError::internal)?
            .ok_or_else(AppError::not_found)?;
        if cur.state != "pending" {
            return Err(AppError::conflict(format!(
                "this request was already {}",
                cur.state
            )));
        }
        let mut chat_bump = None;
        if let Some(chat_id) = cur.chat_id {
            match chat::get_chat_session(&mut *tx, chat_id, ws)
                .await
                .map_err(AppError::internal)?
            {
                Some(c) if c.created_by == user_id => chat_bump = Some(c.id),
                _ => return Err(AppError::not_found()),
            }
        }
        let state = if approve { "approved" } else { "denied" };
        let ap = q::decide_approval(&mut *tx, cur.id, state, Some(user_id), note.trim())
            .await
            .map_err(AppError::internal)?
            .ok_or_else(|| AppError::internal(sqlx::Error::RowNotFound))?;
        tx.commit().await.map_err(AppError::internal)?;
        if let Some(id) = chat_bump {
            // Bump after releasing the approval lock so chat_sessions and
            // approval_requests locks never invert with deleteChat
            // (chat_sessions -> approval_requests). Best effort, as in Go.
            let _ = chat::bump_chat_revision(&self.pool, id).await;
        }
        Ok(ap)
    }

    /// Handles pause, resume and cancel from people.
    ///
    /// Chat runs cancel through `CancelChat` (`chat.go`), which isn't ported
    /// yet: cancelling one returns an internal error rather than a half
    /// cancellation.
    pub async fn set_run_control(
        &self,
        ws: Uuid,
        user_id: Uuid,
        run_id: Uuid,
        action: &str,
    ) -> Result<Run, AppError> {
        // Chat cancellation is turn-scoped and uses session-before-run lock order.
        let run = q::get_run(&self.pool, run_id, ws)
            .await
            .map_err(AppError::internal)?
            .ok_or_else(AppError::not_found)?;
        if is_chat_purpose(&run.purpose) {
            if action != "cancel" {
                return Err(AppError::conflict(
                    "chat runs resume through messages; only cancel is supported",
                ));
            }
            return Err(AppError::internal(
                "cancelling a chat run needs CancelChat, which isn't ported yet",
            ));
        }
        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
        let run = match q::lock_run(&mut *tx, run_id)
            .await
            .map_err(|_| AppError::not_found())?
        {
            Some(r) if r.workspace_id == ws => r,
            _ => return Err(AppError::not_found()),
        };
        let out = match action {
            "pause" => {
                if run.state != "running" && run.state != "waiting" {
                    return Err(AppError::conflict(
                        "only a running or waiting run can be paused",
                    ));
                }
                let out = q::set_run_state(&mut *tx, run.id, "paused", Some("pause"), None)
                    .await
                    .map_err(AppError::internal)?;
                let _ = q::end_open_turn(&mut *tx, run.id, Some(130)).await;
                recompute_agent_status(&mut tx, run.agent_id)
                    .await
                    .map_err(AppError::internal)?;
                out
            }
            "resume" => {
                if run.state == "waiting_for_quota" {
                    runner::request_hold_resume(&mut *tx, run.id)
                        .await
                        .map_err(AppError::internal)?;
                    event(
                        &mut tx,
                        run.id,
                        "lifecycle",
                        json!({"state": "quota_resume_requested", "user_id": user_id}),
                    )
                    .await
                    .map_err(AppError::internal)?;
                } else {
                    if run.state != "paused" {
                        return Err(AppError::conflict("only a paused run can be resumed"));
                    }
                    resume(&mut tx, &run, "resume", "You were paused; continue.")
                        .await
                        .map_err(AppError::internal)?;
                }
                q::get_run(&mut *tx, run.id, ws)
                    .await
                    .map_err(AppError::internal)?
            }
            "cancel" => {
                if TERMINAL.contains(&run.state.as_str()) {
                    return Err(AppError::conflict("the run already ended"));
                }
                let mut reason = "Cancelled by a person.".to_string();
                if let Ok(Some(name)) = sqlx::query_scalar::<_, String>(
                    "SELECT name FROM users WHERE id = $1 AND workspace_id = $2",
                )
                .bind(user_id)
                .bind(ws)
                .fetch_optional(&mut *tx)
                .await
                    && !name.is_empty()
                {
                    reason = format!("Cancelled by {name}.");
                }
                if run.state == "queued" || run.state == "starting" {
                    reason = format!("{} before it started.", reason.trim_end_matches('.'));
                }
                let out = q::set_run_state(&mut *tx, run.id, "cancelled", None, Some(&reason))
                    .await
                    .map_err(AppError::internal)?;
                let _ = q::end_open_turn(&mut *tx, run.id, Some(143)).await;
                q::expire_run_approvals(&mut *tx, run.id)
                    .await
                    .map_err(AppError::internal)?;
                event(
                    &mut tx,
                    run.id,
                    "lifecycle",
                    json!({"state": "cancelled", "reason": reason, "user_id": user_id}),
                )
                .await
                .map_err(AppError::internal)?;
                recompute_agent_status(&mut tx, run.agent_id)
                    .await
                    .map_err(AppError::internal)?;
                out
            }
            _ => {
                return Err(AppError::invalid(
                    "action",
                    "must be pause, resume or cancel",
                ));
            }
        };
        tx.commit().await.map_err(AppError::internal)?;
        out.ok_or_else(|| AppError::internal(sqlx::Error::RowNotFound))
    }
}

/// Puts a paused run back to running with a new turn (Go `resume`).
async fn resume(conn: &mut PgConnection, run: &Run, trigger: &str, msg: &str) -> sqlx::Result<()> {
    q::set_run_state(&mut *conn, run.id, "running", None, None).await?;
    q::start_turn(&mut *conn, run.id, trigger, msg, None).await?;
    event(
        conn,
        run.id,
        "lifecycle",
        json!({"state": "running", "trigger": trigger, "message": msg}),
    )
    .await?;
    recompute_agent_status(conn, run.agent_id).await
}

/// Reports whether `text` @-mentions `handle` as a whole word.
pub fn mentions(text: &str, handle: &str) -> bool {
    // `(?-u:…)` keeps Go's ASCII `\w` and `\b`.
    let pattern = format!(r"(?i)(^|[^0-9A-Za-z_@])@{}(?-u:\b)", regex::escape(handle));
    Regex::new(&pattern).is_ok_and(|re| re.is_match(text))
}

#[cfg(test)]
#[path = "approvals_tests.rs"]
mod tests;
