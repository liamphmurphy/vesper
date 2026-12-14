//! Automatic retrieval for chat turns.
//!
//! The recall itself lives in `vesper-knowledge`, which this crate doesn't depend on: the binary
//! wires it in through [`TurnRecall`] (on [`Runner::recall`] and
//! [`super::turn_compiler::TurnCompiler::with_recall`]). Without one Auto-RAG is off.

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

/// Whose memories are indexed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryOwner {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub space_id: Option<Uuid>,
}

/// What to recall for a turn.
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

/// What a recall found, with the turn's prompt suffix already formatted
/// (`semantic.FormatAutoRAGPrompt`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Recall {
    /// The recalled items as the `context_recalled` event carries them.
    pub items: Vec<Value>,
    pub elapsed_ms: i64,
    pub model: String,
    /// The compact `<relevant_context>` suffix for the turn's prompt.
    pub prompt: String,
}

/// Recalls context for a chat turn, implemented by the binary over
/// `vesper-knowledge`'s semantic service and memory index.
pub trait TurnRecall: Send + Sync {
    /// The IDs in the owner's always-loaded memory index.
    fn indexed_memory_ids<'a>(
        &'a self,
        owner: MemoryOwner,
    ) -> BoxFuture<'a, Result<Vec<Uuid>, AppError>>;
    /// Recalls context for one turn.
    fn recall_for_turn<'a>(&'a self, q: RecallQuery) -> BoxFuture<'a, Result<Recall, AppError>>;
}

/// The prompt suffix an Auto-RAG pass adds to a turn, and the
/// `context_recalled` lifecycle payload that renders its provenance pills.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnRecallResult {
    pub prompt: String,
    pub event: Value,
}

/// The parts of a turn Auto-RAG looks at.
#[derive(Debug, Clone, Copy)]
pub struct AutoRagTurn<'a> {
    pub run_id: Uuid,
    pub turn_id: Uuid,
    pub purpose: &'a str,
    pub harness: &'a str,
    pub trigger: &'a str,
}

/// Runs a local on-device semantic recall pre-pass for a non-temporary chat
/// turn and returns the compact per-turn `<relevant_context>` suffix with its
/// `context_recalled` event (`None`: nothing to add). Shared by the legacy
/// runner and the Node Link [`super::turn_compiler::TurnCompiler`]; never
/// fails a turn, and is bounded by [`AUTO_RAG_TIMEOUT`].
pub async fn auto_rag_for_turn(
    pool: &sqlx::PgPool,
    recall: &dyn TurnRecall,
    turn: AutoRagTurn<'_>,
) -> Option<TurnRecallResult> {
    if !is_chat_purpose(turn.purpose)
        || turn.trigger == TRIGGER_IMAGE_FOLLOWUP
        || turn.trigger == TRIGGER_PR_GATE_REMEDIATION
    {
        return None;
    }
    let mut conn = pool.acquire().await.ok()?;
    let chat = qc::chat_session_for_run(&mut *conn, Some(turn.run_id))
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
        qc::chat_message_for_turn(&mut *conn, Some(turn.turn_id)),
    )
    .await
    {
        Ok(Ok(Some(msg))) => chat_request_text(&msg.body_md).trim().to_string(),
        Ok(Ok(None)) => String::new(),
        Ok(Err(err)) => {
            tracing::debug!(run = %turn.run_id, turn = %turn.turn_id, err = %db(err), "auto-rag message lookup failed");
            return None;
        }
        Err(_) => {
            tracing::debug!(run = %turn.run_id, turn = %turn.turn_id, "auto-rag message lookup failed: context deadline exceeded");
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
        is_local_model: turn.harness == HARNESS_LOCAL,
    };
    let res = match timeout_at(deadline, recall.recall_for_turn(q)).await {
        Ok(Ok(res)) => res,
        Ok(Err(err)) => {
            tracing::debug!(run = %turn.run_id, %err, "auto-rag recall skipped");
            return None;
        }
        Err(_) => {
            tracing::debug!(run = %turn.run_id, "auto-rag recall skipped: context deadline exceeded");
            return None;
        }
    };
    if res.items.is_empty() {
        return None;
    }
    Some(TurnRecallResult {
        event: json!({
            "state": "context_recalled",
            "items": res.items,
            "elapsed_ms": res.elapsed_ms,
            "model": res.model,
        }),
        prompt: res.prompt,
    })
}

impl Runner {
    /// [`auto_rag_for_turn`] for the legacy runner: also records and
    /// publishes the `context_recalled` lifecycle event.
    pub async fn chat_auto_rag_prompt(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        turn: &RunTurn,
    ) -> Option<String> {
        let recall = self.recall.as_ref()?;
        let res = auto_rag_for_turn(
            &self.pool,
            recall.as_ref(),
            AutoRagTurn {
                run_id: c.run.id,
                turn_id: turn.id,
                purpose: &c.run.purpose,
                harness: &c.run.harness,
                trigger: &turn.trigger,
            },
        )
        .await?;
        if let Ok(b) = serde_json::to_vec(&res.event) {
            self.event_json(ctx, c.run.id, "lifecycle", &b).await;
            self.publish_run_event(c, "lifecycle", &b);
        }
        Some(res.prompt)
    }
}

#[cfg(test)]
#[path = "autorag_tests.rs"]
mod tests;
