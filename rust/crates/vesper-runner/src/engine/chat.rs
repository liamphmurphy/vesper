//! A run's chat segment. Partial port of `server/internal/runner/chat.go`.
//!
//! Only `lockRunChat` and `idleChat` are ported, since reconcile and start
//! can't release a chat without them. The rest is ported with chat.go in a
//! later Phase 1c commit; until then its methods here are stubs.

use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::core::TurnResult;

use super::execution::{Ctx, db, one};
use super::runner::not_ported;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::runs;
use crate::store::models::{ChatSession, Run, RunTurn};
use crate::store::{chat as qc, runs as qs};

/// Locks the chat a run belongs to (session lock before run lock, like
/// every chat mutation). A run without one is Go's `pgx.ErrNoRows`.
pub async fn lock_run_chat(
    conn: &mut PgConnection,
    run_id: Uuid,
    workspace_id: Uuid,
) -> Result<ChatSession, AppError> {
    let chat = one(qc::chat_session_for_run(&mut *conn, Some(run_id)).await)?;
    one(qc::lock_chat_session(&mut *conn, chat.id, workspace_id).await)
}

/// Leaves a chat segment waiting on the person, with the chat in `state`.
pub async fn idle_chat(
    conn: &mut PgConnection,
    chat: &ChatSession,
    run: &Run,
    state: &str,
) -> Result<(), AppError> {
    one(qs::set_run_state(&mut *conn, run.id, "waiting", Some("human_reply"), None).await)?;
    one(qc::set_chat_run_state(&mut *conn, chat.id, Some(run.id), state).await)?;
    runs::recompute_agent_status(&mut *conn, run.agent_id)
        .await
        .map_err(db)
}

impl Runner {
    /// Ported with chat.go in a later Phase 1c commit.
    pub async fn fail_chat(&self, _ctx: &Ctx, c: &RunCtx, outcome: &str) {
        tracing::error!(run = %c.run.id, outcome, err = %not_ported("failChat"), "fail chat turn");
    }

    /// Ported with chat.go in a later Phase 1c commit.
    #[allow(clippy::too_many_arguments)]
    pub async fn finish_chat_turn(
        &self,
        _ctx: &Ctx,
        c: &RunCtx,
        turn: &RunTurn,
        _res: &TurnResult,
        _code: i32,
        _wait_err: Option<&str>,
        _log_key: Option<&str>,
    ) {
        tracing::error!(run = %c.run.id, turn = turn.seq, err = %not_ported("finishChatTurn"), "finish chat turn");
    }

    /// Ported with chat.go in a later Phase 1c commit.
    pub async fn restart_chat_segment(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _turn: &RunTurn,
        _code: i32,
        _log_key: Option<&str>,
    ) -> bool {
        false
    }

    /// Ported with chat.go in a later Phase 1c commit.
    pub async fn expire_idle_chats(&self, _ctx: &Ctx) {}

    /// Ported with chat.go in a later Phase 1c commit.
    pub async fn finish_stopped_chat_setup(&self, _ctx: &Ctx, _c: &RunCtx) -> bool {
        false
    }

    /// Ported with chat.go in a later Phase 1c commit.
    pub async fn chat_setup_script(&self, _ctx: &Ctx, _c: &RunCtx) -> Result<String, AppError> {
        Err(not_ported("chatSetupScript"))
    }
}
