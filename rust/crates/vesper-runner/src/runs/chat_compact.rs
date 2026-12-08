//! Compacting a chat onto a fresh context window. Partial port of
//! `server/internal/runs/chat_compact.go`: the
//! rollover thresholds and the compact/fork prompt a turn needs. The
//! compaction request itself and the git brief (`buildChatGitBrief`, reached
//! through [`super::chat::HandoffArtifacts`]) aren't ported yet.

use sqlx::PgConnection;
use vesper_core::error::AppError;

use super::chat_checklists::{apply_checklist_state, parse_checklist_state};
use crate::runs::Service;
use crate::runs::handoff::{HandoffMessage, HandoffOptions, render_handoff_with};
use crate::store::chat::{list_bookmarked_chat_messages, list_recent_chat_messages};
use crate::store::models::ChatSession;

/// The most bookmarked messages a compacted prompt pins.
const MAX_PINNED_COMPACT_ROWS: i32 = 20;

/// The context-token threshold at which a persona chat automatically
/// compacts onto a fresh context window when neither the chat nor
/// `ROLLOVER_CONTEXT_TOKENS` sets one.
pub const DEFAULT_CHAT_AUTO_ROLLOVER_TOKENS: i64 = 160_000;

/// The rows and the per-row clip of a handoff's history (Go `handoffRows`,
/// `handoff.go`, and `handoffFetchChars`, `handoff_artifacts.go`).
pub(super) const HANDOFF_ROWS: i32 = 40;
pub(super) const HANDOFF_FETCH_CHARS: i32 = 200_000;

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
}
