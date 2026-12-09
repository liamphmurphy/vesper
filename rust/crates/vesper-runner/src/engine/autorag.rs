//! Automatic retrieval for chat turns. Port of
//! `server/internal/runner/autorag.go`.
//!
//! The recall itself (Go's `semantic.Service.RecallForTurn` and
//! `semantic.FormatAutoRAGPrompt`) and the always-loaded memory index
//! (`memory.Service.Index`) belong to domains not ported yet: they are
//! reached through the [`TurnRecall`] stand-in on [`Runner::recall`].
//! Without one Auto-RAG is off, as in Go when `Runner.Semantic` is nil.

use std::collections::HashSet;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::HARNESS_LOCAL;

use super::execution::{Ctx, db};
use super::runner_lifecycle::{RunCtx, Runner};
use crate::runs::chat_images::TRIGGER_IMAGE_FOLLOWUP;
use crate::runs::chat_personas::{chat_request_text, chat_speaker_id};
use crate::runs::is_chat_purpose;
use crate::runs::pr_gates::TRIGGER_PR_GATE_REMEDIATION;
use crate::runs::spaces::chat_memory_space;
use crate::store::chat as qc;
use crate::store::models::RunTurn;

/// Bounds the local semantic pre-pass so a cold-mmap or busy embedder can
/// never noticeably delay turn startup (typical local recall is <15ms).
pub const AUTO_RAG_TIMEOUT: Duration = Duration::from_millis(500);

/// Whose memories are indexed (Go `memory.Owner`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryOwner {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub space_id: Option<Uuid>,
}

/// What to recall for a turn (Go `semantic.RecallQuery`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecallQuery {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub chat_id: Uuid,
    pub persona_id: Option<Uuid>,
    pub space_id: Option<Uuid>,
    /// The person's own message for the turn ("" for system-made turns).
    pub prompt: String,
    /// Memories already in the always-loaded index, so recall prefers the
    /// long tail (`None`: none known).
    pub already_indexed_memory_ids: Option<HashSet<Uuid>>,
    pub is_local_model: bool,
}

/// What a recall found (Go `semantic.RecallResult`), with the turn's prompt
/// suffix already formatted (`semantic.FormatAutoRAGPrompt`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Recall {
    /// The recalled items as the `context_recalled` event carries them.
    pub items: Vec<Value>,
    pub elapsed_ms: i64,
    pub model: String,
    /// The compact `<relevant_context>` suffix for the turn's prompt.
    pub prompt: String,
}

/// Recalls context for a chat turn (a stand-in for Go's semantic service
/// and memory index until they are ported).
pub trait TurnRecall: Send + Sync {
    /// The IDs in the owner's always-loaded memory index (Go
    /// `memory.Service.Index`).
    fn indexed_memory_ids<'a>(
        &'a self,
        owner: MemoryOwner,
    ) -> BoxFuture<'a, Result<Vec<Uuid>, AppError>>;
    /// Go `semantic.Service.RecallForTurn`.
    fn recall_for_turn<'a>(&'a self, q: RecallQuery) -> BoxFuture<'a, Result<Recall, AppError>>;
}

impl Runner {
    /// Runs a local on-device semantic recall pre-pass for a non-temporary
    /// chat turn, emits a `context_recalled` lifecycle event so the UI
    /// renders clickable provenance pills, and returns the compact per-turn
    /// `<relevant_context>` suffix to append to the turn's prompt (`None`
    /// is Go's "").
    pub async fn chat_auto_rag_prompt(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        turn: &RunTurn,
    ) -> Option<String> {
        let recall = self.recall.as_ref()?;
        if !is_chat_purpose(&c.run.purpose)
            || turn.trigger == TRIGGER_IMAGE_FOLLOWUP
            || turn.trigger == TRIGGER_PR_GATE_REMEDIATION
        {
            return None;
        }
        let mut conn = self.pool.acquire().await.ok()?;
        let chat = qc::chat_session_for_run(&mut *conn, Some(c.run.id))
            .await
            .ok()
            .flatten()?;
        if chat.temporary {
            return None;
        }

        let deadline = Instant::now() + AUTO_RAG_TIMEOUT;
        let space = match timeout_at(deadline, chat_memory_space(&mut conn, &chat)).await {
            Ok(Ok(s)) => s,
            _ => None,
        };
        // Collect IDs already present in the 50-item always-loaded index so
        // Auto-RAG prioritizes long-tail memories beyond the static cap.
        let owner = MemoryOwner {
            workspace_id: chat.workspace_id,
            user_id: chat.created_by,
            space_id: space,
        };
        let indexed_ids = match timeout_at(deadline, recall.indexed_memory_ids(owner)).await {
            Ok(Ok(ids)) if !ids.is_empty() => Some(ids.into_iter().collect::<HashSet<_>>()),
            _ => None,
        };

        // Embed only the clean human-authored chat message for this turn —
        // never turn.input_message, which includes Vesper scaffolding
        // (first-turn notes, capability/tool notices, interrupt quotes,
        // compacted handoff transcripts, or dock context markers).
        // System-generated turns without a user message (persona relays,
        // intros, ticket news, approval resumes) pass an empty prompt so
        // explicit pins still apply without triggering semantic recall.
        let prompt = match timeout_at(
            deadline,
            qc::chat_message_for_turn(&mut *conn, Some(turn.id)),
        )
        .await
        {
            Ok(Ok(Some(msg))) => chat_request_text(&msg.body_md).trim().to_string(),
            Ok(Ok(None)) => String::new(),
            Ok(Err(err)) => {
                tracing::debug!(run = %c.run.id, turn = %turn.id, err = %db(err), "auto-rag message lookup failed");
                return None;
            }
            Err(_) => {
                tracing::debug!(run = %c.run.id, turn = %turn.id, "auto-rag message lookup failed: context deadline exceeded");
                return None;
            }
        };
        drop(conn);

        let q = RecallQuery {
            workspace_id: chat.workspace_id,
            user_id: chat.created_by,
            chat_id: chat.id,
            persona_id: chat_speaker_id(&chat),
            space_id: space,
            prompt,
            already_indexed_memory_ids: indexed_ids,
            is_local_model: c.run.harness == HARNESS_LOCAL,
        };
        let res = match timeout_at(deadline, recall.recall_for_turn(q)).await {
            Ok(Ok(res)) => res,
            Ok(Err(err)) => {
                tracing::debug!(run = %c.run.id, %err, "auto-rag recall skipped");
                return None;
            }
            Err(_) => {
                tracing::debug!(run = %c.run.id, "auto-rag recall skipped: context deadline exceeded");
                return None;
            }
        };
        if res.items.is_empty() {
            return None;
        }
        let payload = json!({
            "state": "context_recalled",
            "items": res.items,
            "elapsed_ms": res.elapsed_ms,
            "model": res.model,
        });
        if let Ok(b) = serde_json::to_vec(&payload) {
            self.event_json(ctx, c.run.id, "lifecycle", &b).await;
            self.publish_run_event(c, "lifecycle", &b);
        }
        Some(res.prompt)
    }
}

#[cfg(test)]
#[path = "autorag_tests.rs"]
mod tests;
