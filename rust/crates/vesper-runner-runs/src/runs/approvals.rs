//! Approval decisions and pause/resume/cancel controls from people.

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
    /// How often waits re-check state.
    pub fn poll_interval(&self) -> Duration {
        self.poll.filter(|d| !d.is_zero()).unwrap_or(DEFAULT_POLL)
    }

    /// Approves or denies a pending approval request. `allow_in_chat` with
    /// an approval of a host chat's tool call also allows the same tool and
    /// program for the rest of the chat (`chat_sessions.host_tool_allows`).
    pub async fn decide(
        &self,
        ws: Uuid,
        user_id: Uuid,
        approval_id: Uuid,
        approve: bool,
        note: &str,
        allow_in_chat: bool,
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
            // (chat_sessions -> approval_requests). Best effort.
            let _ = chat::bump_chat_revision(&self.pool, id).await;
            if approve && allow_in_chat {
                allow_host_tool_in_chat(&self.pool, id, &ap.action_detail).await?;
            }
        }
        Ok(ap)
    }

    /// "Allow all in this chat" on a host tool card: approves it and every
    /// other host card in the chat still waiting (except `sudo` ones, which
    /// always ask), and switches the chat's host approval mode to `yolo`
    /// so its later tool calls run without asking. The policy reads the
    /// mode live, so it applies to the running turn's next call. Refused on
    /// a `sudo` card and on cards that aren't a host chat's live tool call.
    pub async fn decide_allow_all(
        &self,
        ws: Uuid,
        user_id: Uuid,
        approval_id: Uuid,
        note: &str,
    ) -> Result<ApprovalRequest, AppError> {
        use crate::execution::{APPROVAL_YOLO, is_host_class, run_isolation};
        use crate::policy::host_command::HostCommandKind;
        use crate::policy::tool::{LIVE_TOOL_APPROVAL_RISK, host_approval_kind};
        use crate::store::execution as qexec;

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
        let Some(chat_id) = cur.chat_id else {
            return Err(AppError::invalid(
                "allow_all_in_chat",
                "only a chat's host tool requests can be allowed for the whole chat",
            ));
        };
        match chat::get_chat_session(&mut *tx, chat_id, ws)
            .await
            .map_err(AppError::internal)?
        {
            Some(c) if c.created_by == user_id => {}
            _ => return Err(AppError::not_found()),
        }
        let run = q::get_run(&mut *tx, cur.run_id, ws)
            .await
            .map_err(AppError::internal)?
            .ok_or_else(AppError::not_found)?;
        if cur.risk_summary != LIVE_TOOL_APPROVAL_RISK
            || !is_host_class(run_isolation(&run.resolved_spec))
        {
            return Err(AppError::invalid(
                "allow_all_in_chat",
                "only a chat's host tool requests can be allowed for the whole chat",
            ));
        }
        if host_approval_kind(&cur.action_summary) == HostCommandKind::Sudo {
            return Err(AppError::invalid(
                "allow_all_in_chat",
                "a command that needs your admin password always asks",
            ));
        }
        let note = note.trim();
        let ap = q::decide_approval(&mut *tx, cur.id, "approved", Some(user_id), note)
            .await
            .map_err(AppError::internal)?
            .ok_or_else(|| AppError::internal(sqlx::Error::RowNotFound))?;
        approve_waiting_host_cards(&mut tx, chat_id, user_id).await?;
        tx.commit().await.map_err(AppError::internal)?;

        // Chat after approvals, never both locked in the other order (see
        // `decide`). A card created between the two is caught by the sweep
        // that follows; from then on the policy sees yolo and asks no more.
        qexec::set_chat_host_approval_mode(&self.pool, chat_id, APPROVAL_YOLO)
            .await
            .map_err(AppError::internal)?;
        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
        approve_waiting_host_cards(&mut tx, chat_id, user_id).await?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(ap)
    }

    /// Handles pause, resume and cancel from people.
    ///
    /// Chat runs cancel through `CancelChat`, which isn't ported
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

/// Most host tool allowances a chat keeps (the oldest drop off).
pub const MAX_HOST_TOOL_ALLOWS: usize = 50;

/// Adds `{tool, program, subcommand}` from an approval's action detail to
/// the chat's host tool allowances (deduplicated, newest last, capped).
/// Details without a tool name, and calls no allowance may cover (installs,
/// `sudo`, chained commands), are ignored: those always ask.
/// The note on cards approved along with the one "Allow all in this
/// chat" was clicked on.
pub const ALLOW_ALL_NOTE: &str = "Allowed with Allow all in this chat";

/// Approves the chat's other live host cards still waiting (not `sudo`).
async fn approve_waiting_host_cards(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    chat_id: Uuid,
    user_id: Uuid,
) -> Result<(), AppError> {
    let ids = crate::store::execution::lock_pending_host_cards_in_chat(
        &mut **tx,
        chat_id,
        crate::policy::tool::LIVE_TOOL_APPROVAL_RISK,
    )
    .await
    .map_err(AppError::internal)?;
    for id in ids {
        q::decide_approval(&mut **tx, id, "approved", Some(user_id), ALLOW_ALL_NOTE)
            .await
            .map_err(AppError::internal)?;
    }
    Ok(())
}

async fn allow_host_tool_in_chat(
    pool: &sqlx::PgPool,
    chat_id: Uuid,
    detail: &serde_json::Value,
) -> Result<(), AppError> {
    let Some(tool) = detail
        .get("tool_name")
        .and_then(serde_json::Value::as_str)
        .filter(|t| !t.is_empty())
    else {
        return Ok(());
    };
    let input = detail
        .get("tool_input")
        .and_then(serde_json::Value::as_object)
        .cloned()
        .unwrap_or_default();
    let Some(key) = crate::policy::tool::host_allow_key(tool, &input) else {
        return Ok(());
    };
    let mut tx = pool.begin().await.map_err(AppError::internal)?;
    let cur: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT host_tool_allows FROM chat_sessions WHERE id = $1 FOR UPDATE")
            .bind(chat_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(AppError::internal)?;
    let Some(cur) = cur else { return Ok(()) };
    let entry = json!({"tool": key.tool, "program": key.program, "subcommand": key.subcommand});
    let next = add_host_tool_allow(&cur, entry);
    crate::store::execution::set_chat_host_tool_allows(&mut *tx, chat_id, &next)
        .await
        .map_err(AppError::internal)?;
    chat::bump_chat_revision(&mut *tx, chat_id)
        .await
        .map_err(AppError::internal)?;
    tx.commit().await.map_err(AppError::internal)
}

/// `allows` with `entry` appended (moved to the end if present), keeping
/// the newest [`MAX_HOST_TOOL_ALLOWS`].
pub fn add_host_tool_allow(
    allows: &serde_json::Value,
    entry: serde_json::Value,
) -> serde_json::Value {
    let mut list: Vec<serde_json::Value> = allows
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|a| *a != entry)
        .collect();
    list.push(entry);
    if list.len() > MAX_HOST_TOOL_ALLOWS {
        let drop = list.len() - MAX_HOST_TOOL_ALLOWS;
        list.drain(..drop);
    }
    serde_json::Value::Array(list)
}

/// Puts a paused run back to running with a new turn.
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
    // `(?-u:…)` keeps `\w` and `\b` ASCII.
    let pattern = format!(r"(?i)(^|[^0-9A-Za-z_@])@{}(?-u:\b)", regex::escape(handle));
    Regex::new(&pattern).is_ok_and(|re| re.is_match(text))
}

#[cfg(test)]
#[path = "approvals_tests.rs"]
mod tests;
