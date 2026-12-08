//! Pre-turn snapshots of a chat's workspace for /rollback. Port of
//! `server/internal/runner/turn_checkpoint.go`.
//!
//! The capture itself belongs to the unported `checkpoints` package; it
//! joins through [`PreTurnCheckpoints`]. Go lazily builds a
//! `checkpoints.Service` from the pool when none is set; here a runner
//! without one captures nothing.

use std::path::Path;

use futures_util::future::BoxFuture;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::execution::Ctx;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::runs::PURPOSE_CHAT;
use crate::store::chat as qc;
use crate::store::models::RunTurn;

/// One pre-turn capture (Go `checkpoints.CaptureRequest`, without the
/// knowledge pages and the test-only size override the runner never sets).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureRequest {
    pub workspace_id: Uuid,
    pub chat_id: Uuid,
    pub turn_index: i32,
    /// The workspace on the host; "" records a knowledge-only checkpoint.
    pub workspace_path: String,
}

/// Captures pre-turn checkpoints (Go `checkpoints.Service.CapturePreTurn`).
pub trait PreTurnCheckpoints: Send + Sync {
    fn capture_pre_turn<'a>(&'a self, req: CaptureRequest) -> BoxFuture<'a, Result<(), AppError>>;
}

impl Runner {
    /// Records a pre-turn snapshot for a chat turn before the harness runs.
    /// A host-accessible workspace is captured as is; an isolated microVM
    /// workspace, whose directory lives inside the guest, gets a
    /// knowledge-only checkpoint so /rollback stays wired without failing
    /// the turn.
    pub async fn capture_pre_turn_checkpoint(
        &self,
        _ctx: &Ctx,
        c: &RunCtx,
        turn: &RunTurn,
        ws_dir: &str,
    ) {
        if c.run.purpose != PURPOSE_CHAT {
            return;
        }
        let Ok(Some(chat)) = qc::chat_session_for_run(&self.pool, Some(c.run.id)).await else {
            return;
        };
        self.capture_pre_turn_checkpoint_for_chat(c.run.workspace_id, chat.id, turn.seq, ws_dir)
            .await;
    }

    pub async fn capture_pre_turn_checkpoint_for_chat(
        &self,
        workspace_id: Uuid,
        chat_id: Uuid,
        turn_index: i32,
        ws_dir: &str,
    ) {
        let Some(svc) = &self.checkpoints else { return };
        let mut host_path = String::new();
        if !ws_dir.is_empty() && !self.backend.isolates() && Path::new(ws_dir).is_dir() {
            host_path = ws_dir.to_string();
        }
        let req = CaptureRequest {
            workspace_id,
            chat_id,
            turn_index,
            workspace_path: host_path,
        };
        if let Err(err) = svc.capture_pre_turn(req).await {
            tracing::warn!(chat = %chat_id, turn = turn_index, %err, "pre-turn checkpoint capture failed");
        }
    }
}
