//! Mid-turn steering of a
//! running chat reply, optionally anchored to a diff file and line range.

use std::fmt::Write as _;

use serde::Serialize;
use serde_json::{Map, json};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::Service;
use super::chat::{ChatTurnOptions, lock_chat, one};
use super::chat_followups::read_own_chat;
use super::chat_interrupt::{LAST_USER_SEQ, interrupt_note, replaced_turn_note, stop_chat_turn};
use super::chat_personas::{relay_limit_in, route_human_message};
use crate::store::chat::{
    self as qc, AppendChatMessageParams, CreateChatSteerParams, SetChatMessageTurnParams,
    SetChatSpeakerParams,
};
use crate::store::models::{ApprovalRequest, ChatMessage, ChatSession, ChatSteer};
use crate::store::runs as q;

const MAX_CHAT_STEER_RUNES: usize = 20_000;
const MAX_CHAT_STEER_FILE_RUNES: usize = 500;
const MAX_CHAT_STEER_HUNK_RUNES: usize = 2000;
const DEFAULT_CHAT_STEERS_LIMIT: i32 = 50;
const MAX_CLAIMED_STEERS_PER_BATCH: usize = 16;

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Binds a mid-turn steer to a specific file path and line range clicked
/// inside the Live Turn Workbench diff view.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SteerAnchor {
    pub file_path: String,
    pub line_number: i32,
    pub end_line_number: i32,
    pub hunk_context: String,
}

/// Cleans a path: the shortest equivalent slash-separated path.
fn clean_path(p: &str) -> String {
    if p.is_empty() {
        return ".".to_owned();
    }
    let rooted = p.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|l| *l != "..") {
                    out.pop();
                } else if !rooted {
                    out.push("..");
                }
            }
            s => out.push(s),
        }
    }
    let joined = out.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_owned(),
        (false, false) => joined,
    }
}

/// Normalizes an anchor; `None` for no anchor or an empty one.
pub(super) fn validate_steer_anchor(
    a: Option<&SteerAnchor>,
) -> Result<Option<SteerAnchor>, AppError> {
    let Some(a) = a else { return Ok(None) };
    let fp = a.file_path.trim();
    let hunk = a.hunk_context.trim();
    if fp.is_empty() && a.line_number == 0 && a.end_line_number == 0 && hunk.is_empty() {
        return Ok(None);
    }
    if fp.is_empty() {
        return Err(AppError::invalid(
            "file_path",
            "required when anchoring a line steer",
        ));
    }
    if fp.chars().count() > MAX_CHAT_STEER_FILE_RUNES || fp.contains('\0') || fp.starts_with('/') {
        return Err(AppError::invalid(
            "file_path",
            "must be a relative path under 500 characters",
        ));
    }
    let cleaned = clean_path(&fp.replace('\\', "/"));
    if cleaned == "." || cleaned == ".." || cleaned.starts_with("../") {
        return Err(AppError::invalid(
            "file_path",
            "path traversal is not allowed",
        ));
    }
    if a.line_number < 0 {
        return Err(AppError::invalid(
            "line_number",
            "must be a positive line number",
        ));
    }
    if a.end_line_number > 0 && a.line_number == 0 {
        return Err(AppError::invalid("end_line_number", "requires line_number"));
    }
    if a.end_line_number > 0 && a.end_line_number < a.line_number {
        return Err(AppError::invalid(
            "end_line_number",
            "must be >= line_number",
        ));
    }
    Ok(Some(SteerAnchor {
        file_path: cleaned,
        line_number: a.line_number,
        end_line_number: a.end_line_number,
        hunk_context: hunk.chars().take(MAX_CHAT_STEER_HUNK_RUNES).collect(),
    }))
}

/// Builds the exact text delivered to any live harness session so
/// file:line-anchored steers carry unambiguous provenance identically across
/// Claude Code, Codex, and Antigravity.
pub fn format_steer_delivery(s: &ChatSteer) -> String {
    let body = s.body.trim();
    let Some(fp) = s
        .file_path
        .as_deref()
        .map(str::trim)
        .filter(|f| !f.is_empty())
    else {
        return body.to_owned();
    };
    let loc = match (s.line_number, s.end_line_number) {
        (Some(ln), Some(end)) if ln > 0 && end > ln => format!("{fp}:{ln}-{end}"),
        (Some(ln), _) if ln > 0 => format!("{fp}:{ln}"),
        _ => fp.to_owned(),
    };
    let mut b = format!("[Mid-turn line steer at {loc}]\n");
    if let Some(h) = s
        .hunk_context
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())
    {
        let _ = write!(b, "```\n{h}\n```\n");
    }
    b.push_str(body);
    b
}

/// A pending mid-turn steer atomically claimed for external delivery through
/// a harness lifecycle hook or Vesper MCP tool response.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ClaimedSteer {
    pub id: Uuid,
    pub body: String,
    pub formatted: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_line_number: Option<i32>,
}

impl Service {
    /// Queues an unanchored mid-turn steering message for an active turn.
    pub async fn steer_chat(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        body: &str,
    ) -> Result<(ChatSteer, ChatMessage), AppError> {
        self.steer_chat_anchored(ws, user, id, body, None).await
    }

    /// Queues a mid-turn steering message for an active chat turn,
    /// optionally anchored to a diff file path and line range. It records
    /// the user message once in `chat_messages` and writes a pending
    /// `chat_steers` row that the runner injects into the live session (or
    /// falls back to an interrupt/next turn if the harness cannot steer
    /// mid-turn).
    pub async fn steer_chat_anchored(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        body: &str,
        anchor: Option<&SteerAnchor>,
    ) -> Result<(ChatSteer, ChatMessage), AppError> {
        let body = body.trim();
        if body.is_empty() || body.chars().count() > MAX_CHAT_STEER_RUNES {
            return Err(AppError::invalid("body", "provide 1–20000 characters"));
        }
        let valid = validate_steer_anchor(anchor)?;
        let mut file_path = None;
        let mut hunk_context = None;
        let mut line_number = None;
        let mut end_line_number = None;
        let mut msg_body = body.to_owned();
        if let Some(a) = &valid {
            file_path = Some(a.file_path.clone());
            line_number = (a.line_number > 0).then_some(a.line_number);
            end_line_number = (a.end_line_number > 0).then_some(a.end_line_number);
            hunk_context = (!a.hunk_context.is_empty()).then(|| a.hunk_context.clone());
            msg_body = format_steer_delivery(&ChatSteer {
                body: body.to_owned(),
                file_path: file_path.clone(),
                line_number,
                end_line_number,
                hunk_context: hunk_context.clone(),
                ..blank_steer()
            });
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, id).await?;
        if chat.archived {
            return Err(AppError::conflict("the chat is archived"));
        }
        if chat.parent_chat_id.is_some() {
            return Err(AppError::conflict(
                "an aside answers one question; ask another aside instead",
            ));
        }
        let Some(run_id) = chat.current_run_id.filter(|_| chat.state == "running") else {
            return Err(AppError::conflict(
                "no reply is running to steer; send it as a normal message",
            ));
        };
        if chat.interrupt_message_id.is_some() {
            return Err(AppError::conflict(
                "still stopping the reply for your last message; send this again in a moment",
            ));
        }
        let msg = one(qc::append_chat_message(
            &mut *tx,
            &AppendChatMessageParams {
                session_id: chat.id,
                role: "user".to_owned(),
                body_md: msg_body,
                context_refs: json!([]),
                citations: json!([]),
                ..AppendChatMessageParams::default()
            },
        )
        .await)?;
        let steer = one(qc::create_chat_steer(
            &mut *tx,
            &CreateChatSteerParams {
                session_id: chat.id,
                run_id,
                message_id: msg.id,
                body: body.to_owned(),
                file_path,
                line_number,
                end_line_number,
                hunk_context,
            },
        )
        .await)?;
        qc::bump_chat_revision(&mut *tx, chat.id)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok((steer, msg))
    }

    /// Queued and recent mid-turn steers for the caller's chat.
    pub async fn list_chat_steers(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<Vec<ChatSteer>, AppError> {
        let chat = read_own_chat(&self.pool, ws, user, id).await?;
        qc::list_chat_steers(&self.pool, chat.id, DEFAULT_CHAT_STEERS_LIMIT)
            .await
            .map_err(db)
    }

    /// Withdraws a still-pending mid-turn steer and deletes its uncommitted
    /// `chat_messages` row before delivery. Conflict if the steer has
    /// already been delivered or expired.
    pub async fn delete_chat_steer(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        steer_id: Uuid,
    ) -> Result<(), AppError> {
        let settled = || AppError::conflict("steer has already been delivered or settled");
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, chat_id).await?;
        let existing = qc::get_chat_steer(&mut *tx, steer_id, chat.id)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        if existing.state != "pending" {
            return Err(settled());
        }
        let deleted = qc::delete_pending_chat_steer(&mut *tx, steer_id, chat.id)
            .await
            .map_err(db)?
            .ok_or_else(settled)?;
        qc::delete_chat_message_by_id(&mut *tx, deleted.message_id, chat.id)
            .await
            .map_err(db)?;
        qc::bump_chat_revision(&mut *tx, chat.id)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(())
    }

    /// Open live tool approval requests owned by the caller's chat.
    pub async fn list_pending_chat_approvals(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<Vec<ApprovalRequest>, AppError> {
        let chat = read_own_chat(&self.pool, ws, user, id).await?;
        q::list_pending_approvals_for_chat(&self.pool, chat.id)
            .await
            .map_err(db)
    }

    /// Atomically claims pending mid-turn steers for `run_id`, marks them
    /// delivered, and records `chat_steered` lifecycle events so hooks and
    /// MCP tool responses provide identical provenance to native stdio
    /// steering. Returns the claims and their formatted text joined for one
    /// delivery. (An error carries no partial claims.)
    pub async fn claim_pending_chat_steers(
        &self,
        run_id: Uuid,
        channel: &str,
    ) -> Result<(Vec<ClaimedSteer>, String), AppError> {
        if run_id.is_nil() {
            return Ok((Vec::new(), String::new()));
        }
        let mut claimed = Vec::new();
        let mut parts: Vec<String> = Vec::new();
        while claimed.len() < MAX_CLAIMED_STEERS_PER_BATCH {
            let Some(st) = qc::claim_next_chat_steer(&self.pool, run_id)
                .await
                .map_err(db)?
            else {
                break;
            };
            let formatted = format_steer_delivery(&st);
            let mut payload = Map::new();
            payload.insert("state".into(), json!("chat_steered"));
            payload.insert("steer_id".into(), json!(st.id));
            payload.insert("body".into(), json!(st.body));
            if !channel.is_empty() {
                payload.insert("channel".into(), json!(channel));
            }
            if let Some(fp) = st.file_path.as_deref().filter(|f| !f.is_empty()) {
                payload.insert("file_path".into(), json!(fp));
            }
            if let Some(ln) = st.line_number {
                payload.insert("line_number".into(), json!(ln));
            }
            q::add_run_event(&self.pool, run_id, "lifecycle", &payload.into())
                .await
                .map_err(db)?;
            claimed.push(ClaimedSteer {
                id: st.id,
                body: st.body,
                formatted: formatted.clone(),
                file_path: st.file_path,
                line_number: st.line_number,
                end_line_number: st.end_line_number,
            });
            parts.push(formatted);
        }
        Ok((claimed, parts.join("\n\n---\n\n")))
    }

    /// Converts a steer that the active harness session could not accept
    /// mid-turn into a clean turn interruption while preserving the single
    /// user message already written by `steer_chat`. Reports whether a live
    /// turn was paused so the runner can stop the process immediately. The
    /// caller must NOT hold chat or run locks; this acquires chat before run.
    pub async fn fallback_chat_steer_to_interrupt(
        &self,
        conn: &mut PgConnection,
        chat_id: Uuid,
        run_id: Uuid,
        steer_id: Uuid,
        message_id: Uuid,
        handoff_chars: usize,
    ) -> Result<bool, AppError> {
        let chat = one(qc::lock_chat_session_by_id(&mut *conn, chat_id).await)?;
        qc::mark_chat_steer_state(&mut *conn, steer_id, "fallback")
            .await
            .map_err(db)?;
        if chat.archived || chat.current_run_id != Some(run_id) {
            return Ok(false);
        }
        if chat.state != "running" {
            // The turn already settled while we were failing over; answer
            // the already-saved message on the next turn without
            // duplicating it.
            self.start_turn_for_existing_chat_message(
                conn,
                chat,
                message_id,
                false,
                "",
                handoff_chars,
            )
            .await?;
            return Ok(false);
        }
        if chat.interrupt_message_id.is_some() {
            return Ok(false);
        }
        let (chat, stopped, dropped) = stop_chat_turn(conn, chat).await?;
        if !stopped {
            qc::set_chat_interrupt(&mut *conn, Some(message_id), chat.id)
                .await
                .map_err(db)?;
            return Ok(true);
        }
        let mut note = replaced_turn_note(dropped.as_ref());
        if note.is_empty() {
            note = interrupt_note(conn, &chat, LAST_USER_SEQ, None, None).await?;
        }
        self.start_turn_for_existing_chat_message(
            conn,
            chat,
            message_id,
            true,
            &note,
            handoff_chars,
        )
        .await?;
        Ok(false)
    }

    /// Runs in the runner's transaction at turn completion: if a steer
    /// stayed pending (for example because the turn finished right before
    /// supervise delivered it), it starts a follow-up turn bound to that
    /// steer's already-saved user message without duplicating it.
    pub async fn resume_pending_chat_steer(
        &self,
        conn: &mut PgConnection,
        chat_id: Uuid,
        run_id: Uuid,
        handoff_chars: usize,
    ) -> Result<(), AppError> {
        let chat = one(qc::lock_chat_session_by_id(&mut *conn, chat_id).await)?;
        if chat.archived || chat.state != "idle" || chat.interrupt_message_id.is_some() {
            return Ok(());
        }
        let Some(steer) = qc::take_next_pending_chat_steer(&mut *conn, run_id)
            .await
            .map_err(db)?
        else {
            return Ok(());
        };
        self.start_turn_for_existing_chat_message(
            conn,
            chat,
            steer.message_id,
            false,
            "",
            handoff_chars,
        )
        .await
    }

    async fn start_turn_for_existing_chat_message(
        &self,
        conn: &mut PgConnection,
        chat: ChatSession,
        message_id: Uuid,
        interrupted: bool,
        prefix: &str,
        handoff_chars: usize,
    ) -> Result<(), AppError> {
        if chat.archived || chat.state != "idle" {
            return Ok(());
        }
        let Some(msg) = qc::get_chat_message(&mut *conn, message_id)
            .await
            .map_err(db)?
        else {
            return Ok(());
        };
        let (speaker, queue) = route_human_message(conn, &chat, &msg.body_md).await?;
        let chat = one(qc::set_chat_speaker(
            &mut *conn,
            &SetChatSpeakerParams {
                id: chat.id,
                speaker_persona_id: speaker,
                queued_persona_ids: queue,
                relay_turns: 0,
                relay_limit: relay_limit_in(&msg.body_md),
            },
        )
        .await)?;
        // Coordinator child threads are steered by the coordinator, not the
        // person directly, so only top-level human chats stay eligible for host.
        let person_initiated = chat.parent_coordinator_chat_id.is_none();
        let (_, run, turn) = self
            .start_classified_chat_turn(
                conn,
                chat,
                &format!("{prefix}{}", msg.body_md),
                &msg.body_md,
                interrupted,
                false,
                false,
                handoff_chars,
                0,
                ChatTurnOptions {
                    person_initiated,
                    ..ChatTurnOptions::default()
                },
            )
            .await?;
        qc::set_chat_message_turn(
            &mut *conn,
            &SetChatMessageTurnParams {
                id: msg.id,
                run_id: Some(run.id),
                run_turn_id: Some(turn.id),
                harness: Some(run.harness),
                model: Some(run.model),
            },
        )
        .await
        .map_err(db)
    }
}

/// An empty steer row, for formatting a steer that isn't stored yet.
fn blank_steer() -> ChatSteer {
    ChatSteer {
        id: Uuid::nil(),
        session_id: Uuid::nil(),
        run_id: Uuid::nil(),
        message_id: Uuid::nil(),
        body: String::new(),
        state: String::new(),
        created_at: chrono::DateTime::UNIX_EPOCH,
        delivered_at: None,
        file_path: None,
        line_number: None,
        end_line_number: None,
        hunk_context: None,
    }
}

#[cfg(test)]
#[path = "chat_steer_tests.rs"]
mod tests;
