//! Automatic retrieval for chat turns.
//!
//! The recall itself and the always-loaded memory index (`memory.Service.Index`) belong to domains
//! not ported yet: they are reached through the [`TurnRecall`] stand-in on [`Runner::recall`].
//! Without one Auto-RAG is off.

use std::collections::HashSet;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::Value;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::execution::Ctx;
use super::prepare::turn_ref;
use super::runner_lifecycle::{RunCtx, Runner};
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

/// Recalls context for a chat turn (a stand-in for the semantic service
/// and memory index until they are ported).
pub trait TurnRecall: Send + Sync {
    /// The IDs in the owner's always-loaded memory index.
    fn indexed_memory_ids<'a>(
        &'a self,
        owner: MemoryOwner,
    ) -> BoxFuture<'a, Result<Vec<Uuid>, AppError>>;
    /// Recalls context for one turn.
    fn recall_for_turn<'a>(&'a self, q: RecallQuery) -> BoxFuture<'a, Result<Recall, AppError>>;
}

impl Runner {
    /// Runs Auto-RAG's recall for a chat turn
    /// ([`TurnInputBuilder::chat_auto_rag`](super::turn_inputs::TurnInputBuilder::chat_auto_rag)),
    /// emits its `context_recalled` lifecycle event so the UI renders
    /// clickable provenance pills, and returns the prompt suffix (`None` is
    /// the empty suffix).
    pub async fn chat_auto_rag_prompt(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        turn: &RunTurn,
    ) -> Option<String> {
        let refs = crate::runs::chatrefs::ChatRefs::default();
        let (prompt, payload) = self
            .turn_inputs(&refs)
            .chat_auto_rag(&c.run, turn_ref(turn))
            .await?;
        self.emit_recalled(ctx, c, &payload).await;
        Some(prompt)
    }

    /// Records and publishes Auto-RAG's `context_recalled` lifecycle event.
    pub(crate) async fn emit_recalled(&self, ctx: &Ctx, c: &RunCtx, payload: &Value) {
        if let Ok(b) = serde_json::to_vec(payload) {
            self.event_json(ctx, c.run.id, "lifecycle", &b).await;
            self.publish_run_event(c, "lifecycle", &b);
        }
    }
}

#[cfg(test)]
#[path = "autorag_tests.rs"]
mod tests;
