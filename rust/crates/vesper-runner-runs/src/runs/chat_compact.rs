//! Compacting a chat onto a fresh context window: the person's compaction
//! request, the rollover thresholds, the repository git brief and the
//! compact/fork prompt a turn needs.

use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::chat::{lock_chat, one};
use super::chat_asides::short_sha;
use super::chat_checklists::{apply_checklist_state, parse_checklist_state};
use crate::runs::handoff::{HandoffMessage, HandoffOptions, render_handoff_with};
use crate::runs::{Service, event};
use crate::store::chat::{
    self as qc, AppendChatMessageParams, list_bookmarked_chat_messages, list_recent_chat_messages,
};
use crate::store::models::ChatSession;
use crate::store::{code_review, goals as qg, runner, runs as q};

/// The longest focus note a compaction takes, in characters.
const MAX_COMPACT_FOCUS_CHARS: usize = 500;
/// The most changed files the git brief lists across repositories.
const MAX_GIT_BRIEF_FILES: usize = 30;
/// The most bookmarked messages a compacted prompt pins.
const MAX_PINNED_COMPACT_ROWS: i32 = 20;

/// The context-token threshold at which a persona chat automatically
/// compacts onto a fresh context window when neither the chat nor
/// `ROLLOVER_CONTEXT_TOKENS` sets one.
pub const DEFAULT_CHAT_AUTO_ROLLOVER_TOKENS: i64 = 160_000;

/// The rows and the per-row clip of a handoff's history .
pub(super) const HANDOFF_ROWS: i32 = 40;
pub(super) const HANDOFF_FETCH_CHARS: i32 = 200_000;

/// Inactivity threshold (4 hours) before a continuous Persona Stream rolls
/// onto a fresh harness context window.
pub const DEFAULT_STREAM_IDLE_ROLLOVER_SECS: i64 = 4 * 3600;
/// Recent messages carried into a Persona Stream rollover brief (tighter than
/// a full 40-message coding handoff; older history stays searchable via tools).
pub(super) const STREAM_ROLLOVER_ROWS: i32 = 8;

/// Returns the rollover reason when a continuous Persona Stream should start a
/// fresh harness context window (`day_boundary` or `idle_timeout`).
pub fn stream_needs_session_rollover(
    chat: &ChatSession,
    now: DateTime<Utc>,
) -> Option<&'static str> {
    if !chat.is_stream {
        return None;
    }
    let last = chat.last_message_at?;
    if now <= last {
        return None;
    }
    if now.date_naive() > last.date_naive() {
        return Some("day_boundary");
    }
    if (now - last).num_seconds() >= DEFAULT_STREAM_IDLE_ROLLOVER_SECS {
        return Some("idle_timeout");
    }
    None
}

/// The workspace default (0 disables), else the server's
/// `ROLLOVER_CONTEXT_TOKENS` when set, else
/// [`DEFAULT_CHAT_AUTO_ROLLOVER_TOKENS`].
pub fn effective_workspace_auto_rollover(
    workspace_default: Option<i64>,
    server_default: i64,
) -> i64 {
    match workspace_default {
        Some(n) => n,
        None if server_default > 0 => server_default,
        None => DEFAULT_CHAT_AUTO_ROLLOVER_TOKENS,
    }
}

/// The active auto-compaction token threshold for a chat: its own override
/// (0 disables), else [`effective_workspace_auto_rollover`].
pub fn effective_chat_auto_rollover_with_workspace(
    chat: &ChatSession,
    workspace_default: Option<i64>,
    server_default: i64,
) -> i64 {
    chat.auto_rollover_tokens
        .unwrap_or_else(|| effective_workspace_auto_rollover(workspace_default, server_default))
}

#[derive(Deserialize)]
struct BriefCommit {
    #[serde(default)]
    sha: String,
    #[serde(default)]
    subject: String,
}

#[derive(Deserialize)]
struct BriefFile {
    #[serde(default)]
    path: String,
    #[serde(default)]
    old_path: String,
    #[serde(default)]
    status: String,
}

/// The length of a JSON column: its encoded bytes. `[]` and
/// `null` both count as empty (at most two bytes).
fn raw_len(v: &Value) -> usize {
    serde_json::to_string(v).map_or(0, |s| s.len())
}

/// Decodes a JSON array column, treating anything else as empty
/// (the unmarshal error is ignored).
fn decode_list<T: serde::de::DeserializeOwned>(v: &Value) -> Vec<T> {
    serde_json::from_value(v.clone()).unwrap_or_default()
}

/// Summarizes the persisted branch, commit and changed-file state of a
/// coding chat, so a compacted or forked prompt starts grounded in the
/// repository state without a runner round-trip.
pub(crate) async fn build_chat_git_brief(
    conn: &mut PgConnection,
    chat_id: Uuid,
) -> Result<String, AppError> {
    let reviews = code_review::chat_code_reviews(conn, chat_id)
        .await
        .map_err(AppError::internal)?;
    let mut b = String::new();
    let mut remaining_files = MAX_GIT_BRIEF_FILES;
    for r in &reviews {
        if r.branch.is_none()
            && r.head_sha.is_none()
            && !r.dirty
            && raw_len(&r.files) <= 2
            && raw_len(&r.commits) <= 2
        {
            continue;
        }
        let _ = write!(b, "- Repository: {}", r.repo_url);
        if let Some(branch) = r.branch.as_deref().filter(|s| !s.is_empty()) {
            let _ = write!(b, " (branch: {branch})");
        }
        if let Some(head) = r.head_sha.as_deref().filter(|s| !s.is_empty()) {
            let _ = write!(b, " [HEAD {}]", short_sha(head));
        }
        if r.dirty {
            b.push_str(" [uncommitted working tree changes]");
        }
        b.push('\n');

        let commits: Vec<BriefCommit> = decode_list(&r.commits);
        if let Some(latest) = commits.last() {
            let _ = writeln!(
                b,
                "  commits ahead ({}): latest {} {}",
                commits.len(),
                short_sha(&latest.sha),
                latest.subject.trim()
            );
        }

        let files: Vec<BriefFile> = decode_list(&r.files);
        let mut shown = 0;
        for f in &files {
            if remaining_files == 0 {
                break;
            }
            let label = if !f.old_path.is_empty() && f.old_path != f.path {
                format!("{} -> {}", f.old_path, f.path)
            } else {
                f.path.clone()
            };
            let _ = writeln!(b, "  - {}: {label}", f.status);
            remaining_files -= 1;
            shown += 1;
        }
        if files.len() > shown {
            let _ = writeln!(b, "  - (+{} more files)", files.len() - shown);
        }
    }
    Ok(b.trim().to_owned())
}

/// Applies a message's persisted checklist ticks for a handoff.
pub(super) fn handoff_message(
    seq: i64,
    role: &str,
    harness: Option<&str>,
    model: Option<&str>,
    persona: &str,
    body: &str,
    checklist_state: &serde_json::Value,
) -> HandoffMessage {
    let body = if role == "assistant" {
        apply_checklist_state(body, &parse_checklist_state(checklist_state))
    } else {
        body.to_owned()
    };
    HandoffMessage {
        seq,
        role: role.to_owned(),
        harness: harness.unwrap_or_default().to_owned(),
        model: model.unwrap_or_default().to_owned(),
        persona: persona.to_owned(),
        body,
    }
}

impl Service {
    /// Resets the chat's harness session while keeping its run and
    /// workspace, so the next turn starts a fresh context window with the
    /// conversation compacted into it, plus an optional focus note and the
    /// git brief.
    pub async fn compact_chat(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        focus: &str,
    ) -> Result<ChatSession, AppError> {
        let focus = focus.trim();
        if focus.chars().count() > MAX_COMPACT_FOCUS_CHARS {
            return Err(AppError::invalid(
                "focus",
                format!("must be at most {MAX_COMPACT_FOCUS_CHARS} characters"),
            ));
        }
        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
        let chat = lock_chat(&mut tx, ws, user, id).await?;
        if chat.archived {
            return Err(AppError::conflict("the chat is archived"));
        }
        if chat.state == "running" {
            return Err(AppError::conflict(
                "wait for the current reply to finish before compacting",
            ));
        }
        let total = qc::count_chat_history(&mut *tx, chat.id)
            .await
            .map_err(AppError::internal)?
            .unwrap_or(0);
        if total == 0 && chat.current_run_id.is_none() {
            return Err(AppError::invalid("chat", "nothing to compact yet"));
        }
        if let Some(run_id) = chat.current_run_id {
            let run = one(q::lock_run(&mut *tx, run_id).await)?;
            runner::set_run_session(&mut *tx, run.id, None)
                .await
                .map_err(AppError::internal)?;
            runner::set_run_context_tokens(&mut *tx, run.id, 0)
                .await
                .map_err(AppError::internal)?;
            event(
                &mut tx,
                run.id,
                "lifecycle",
                json!({
                    "state": "chat_compacted",
                    "reason": "manual",
                    "focus": focus,
                    "previous_context_tokens": run.context_tokens,
                }),
            )
            .await
            .map_err(AppError::internal)?;
        }
        let mut chat = one(qc::set_chat_compact_pending(&mut *tx, chat.id, true, focus).await)?;
        let mut note =
            "Context compacted — next turn starts a fresh context window keeping your workspace."
                .to_owned();
        if !focus.is_empty() {
            note.push_str(" Focus: ");
            note.push_str(focus);
        }
        let appended = one(qc::append_chat_message(
            &mut *tx,
            &AppendChatMessageParams {
                session_id: chat.id,
                role: "system".to_owned(),
                body_md: note,
                harness: None,
                model: None,
                run_id: chat.current_run_id,
                run_turn_id: None,
                context_refs: json!([]),
                citations: json!([]),
                usage: None,
                persona_id: None,
            },
        )
        .await)?;
        tx.commit().await.map_err(AppError::internal)?;
        chat.last_message_at = Some(appended.created_at);
        chat.updated_at = appended.created_at;
        Ok(chat)
    }

    /// The first prompt of a compacted or forked segment: the conversation
    /// so far under `lead` (and the person's `focus`), the chat's git
    /// summary and bookmarked messages, then `footer` and `body`.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn build_compact_or_fork_prompt(
        &self,
        conn: &mut PgConnection,
        chat: &ChatSession,
        total: i64,
        budget: usize,
        lead: &str,
        focus: &str,
        footer: &str,
        body: &str,
    ) -> Result<String, AppError> {
        let rows =
            list_recent_chat_messages(&mut *conn, HANDOFF_FETCH_CHARS, chat.id, HANDOFF_ROWS)
                .await
                .map_err(AppError::internal)?;
        let hist: Vec<HandoffMessage> = rows
            .iter()
            .map(|r| {
                handoff_message(
                    r.seq,
                    &r.role,
                    r.harness.as_deref(),
                    r.model.as_deref(),
                    &r.persona_name,
                    &r.body_md,
                    &r.checklist_state,
                )
            })
            .collect();
        let hc = self.load_handoff_context(conn, chat.id).await?;
        let git_brief = self.chat_git_brief(conn, chat.id).await?;
        let pinned = list_bookmarked_chat_messages(conn, chat.id, MAX_PINNED_COMPACT_ROWS)
            .await
            .map_err(AppError::internal)?;
        let pinned_messages = pinned
            .iter()
            .map(|r| {
                handoff_message(
                    r.seq,
                    &r.role,
                    r.harness.as_deref(),
                    r.model.as_deref(),
                    &r.persona_name,
                    &r.body_md,
                    &r.checklist_state,
                )
            })
            .collect();
        Ok(render_handoff_with(
            &hist,
            usize::try_from(total).unwrap_or(0),
            budget,
            &hc,
            &HandoffOptions {
                lead: lead.to_owned(),
                focus: focus.to_owned(),
                git_brief,
                pinned_messages,
                footer: footer.to_owned(),
            },
            body,
        ))
    }

    /// Compact handoff prompt for an endless Persona Stream rolling onto a
    /// fresh harness context window: carries only the most recent few turns,
    /// pinned bookmarks, and active background task summaries, keeping the
    /// prompt slim and delegating older history to `search_chats` and
    /// `search_memory`.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn build_stream_rollover_prompt(
        &self,
        conn: &mut PgConnection,
        chat: &ChatSession,
        total: i64,
        budget: usize,
        lead: &str,
        focus: &str,
        footer: &str,
        body: &str,
    ) -> Result<String, AppError> {
        let rows = list_recent_chat_messages(
            &mut *conn,
            HANDOFF_FETCH_CHARS,
            chat.id,
            STREAM_ROLLOVER_ROWS,
        )
        .await
        .map_err(AppError::internal)?;
        let hist: Vec<HandoffMessage> = rows
            .iter()
            .map(|r| {
                handoff_message(
                    r.seq,
                    &r.role,
                    r.harness.as_deref(),
                    r.model.as_deref(),
                    &r.persona_name,
                    &r.body_md,
                    &r.checklist_state,
                )
            })
            .collect();
        let hc = self.load_handoff_context(conn, chat.id).await?;
        let pinned = list_bookmarked_chat_messages(&mut *conn, chat.id, MAX_PINNED_COMPACT_ROWS)
            .await
            .map_err(AppError::internal)?;
        let pinned_messages = pinned
            .iter()
            .map(|r| {
                handoff_message(
                    r.seq,
                    &r.role,
                    r.harness.as_deref(),
                    r.model.as_deref(),
                    &r.persona_name,
                    &r.body_md,
                    &r.checklist_state,
                )
            })
            .collect();
        let active_tasks =
            qg::list_stream_goal_runs(&mut *conn, chat.workspace_id, chat.id, false, 20)
                .await
                .map_err(AppError::internal)?;
        let mut stream_brief = String::new();
        if !active_tasks.is_empty() {
            stream_brief.push_str("Active background tasks owned by this persona:\n");
            for t in &active_tasks {
                let _ = writeln!(
                    stream_brief,
                    "- {} [{}] (quiet wakes held back: {}{})",
                    t.title,
                    t.status,
                    t.quiet_wakes,
                    if t.pause_summary.is_empty() {
                        String::new()
                    } else {
                        format!("; {}", t.pause_summary)
                    }
                );
            }
        }
        stream_brief.push_str(
            "Older stream history is intentionally omitted on rollover; use search_chats or search_memory if you need earlier details.",
        );
        let merged_focus = if focus.trim().is_empty() {
            stream_brief
        } else {
            format!("{focus}\n\n{stream_brief}")
        };
        Ok(render_handoff_with(
            &hist,
            usize::try_from(total).unwrap_or(0),
            budget,
            &hc,
            &HandoffOptions {
                lead: lead.to_owned(),
                focus: merged_focus,
                git_brief: String::new(),
                pinned_messages,
                footer: footer.to_owned(),
            },
            body,
        ))
    }
}

#[cfg(test)]
#[path = "chat_compact_tests.rs"]
mod tests;
