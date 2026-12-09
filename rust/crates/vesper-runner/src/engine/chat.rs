//! A run's chat segment. Partial port of `server/internal/runner/chat.go`.
//!
//! Ported: the chat lock, idling, the setup script, stopped setups, segment
//! restarts, failures and idle expiry. `finish_chat_turn` follows.

use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::OPTION_IMAGE_GENERATION;
use vesper_harness::core::TurnResult;

use super::execution::{Ctx, db, is_no_rows, one, verify_execution};
use super::prepare::{KEEP_OUR_FILES_OUT_OF_GIT, chat_commit_author, ssh_setup};
use super::runner::not_ported;
use super::runner_lifecycle::{RunCtx, Runner};
use super::runner_start::allowed_scope;
use crate::repositories::setup_script_with_fork;
use crate::runs;
use crate::store::chat::AppendChatMessageParams;
use crate::store::models::{ChatSession, Run, RunTurn};
use crate::store::{chat as qc, repositories as qrepo, runner as qr, runs as qs};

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

/// How long an idle chat segment keeps its workspace when the runner isn't
/// configured otherwise.
pub const DEFAULT_CHAT_IDLE_TTL: std::time::Duration = std::time::Duration::from_secs(4 * 3600);

impl Runner {
    /// A chat segment's workspace setup: the coding persona's repositories
    /// when the frozen spec grants repo:write, otherwise just the context
    /// directory (and the outbox image-generating chats copy their pictures
    /// to).
    pub async fn chat_setup_script(&self, _ctx: &Ctx, c: &RunCtx) -> Result<String, AppError> {
        let mut script = String::from("mkdir -p .vesper-run/context");
        if c.spec.option(OPTION_IMAGE_GENERATION) == "true" {
            script.push_str(" .vesper-run/outbox");
        }
        if !allowed_scope(&c.spec, "repo:write") {
            return Ok(script);
        }
        let chat = one(qc::chat_session_for_run(&self.pool, Some(c.run.id)).await)?;
        let repos = qrepo::chat_repositories(&self.pool, chat.id)
            .await
            .map_err(db)?;
        let (name, email) = chat_commit_author(&self.pool, &chat).await?;
        // The persona can write the home volume's git config (a credential
        // helper or url.insteadOf there would see the token setup clones
        // with); the checkout's own config only exists once cloned, and setup
        // does nothing on the network with an existing one.
        if self.backend.isolates() {
            script.push_str("\nexport GIT_CONFIG_GLOBAL=/dev/null");
        }
        script.push('\n');
        script.push_str(&ssh_setup());
        for repo in &repos {
            script.push_str(&setup_script_with_fork(
                &repo.repo_url,
                &repo.directory,
                &repo.work_branches,
                repo.checkpoint_branch.as_deref(),
                repo.fork_branch.as_deref(),
                &name,
                &email,
            ));
            if repo.directory == "." {
                script.push_str("if [ ! -f .vesper-run/chat-checkout-ready ]; then\n");
                script.push_str(KEEP_OUR_FILES_OUT_OF_GIT);
                script.push_str("touch .vesper-run/chat-checkout-ready\nfi\n");
            }
        }
        Ok(script)
    }

    /// A stopped setup has no harness result to finalize, but must still
    /// release the chat and deliver any message that interrupted it.
    pub async fn finish_stopped_chat_setup(&self, ctx: &Ctx, c: &RunCtx) -> bool {
        match self.release_stopped_setup(ctx, c).await {
            Ok(stopped) => stopped,
            Err(err) => {
                tracing::error!(run = %c.run.id, %err, "finish stopped chat setup");
                false
            }
        }
    }

    async fn release_stopped_setup(&self, ctx: &Ctx, c: &RunCtx) -> Result<bool, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_run_chat(&mut *tx, c.run.id, c.run.workspace_id).await?;
        let run = one(qs::lock_run(&mut *tx, c.run.id).await)?;
        if run.state != "paused" {
            return Ok(false);
        }
        verify_execution(ctx, &mut *tx, run.id).await?;
        // Setup may have been killed halfway through a clone or install. A
        // new turn must run setup again rather than trusting the partial
        // workspace.
        qc::finish_unfinished_chat_turns(&mut *tx, run.id)
            .await
            .map_err(db)?;
        idle_chat(&mut *tx, &chat, &run, "idle").await?;
        self.runs_service()
            .resume_interrupted_chat(&mut *tx, chat.id, run.id, None, 0)
            .await?;
        tx.commit().await.map_err(db)?;
        Ok(true)
    }

    /// Answers a turn whose segment can't continue here (its session or
    /// workspace is gone, or on the other backend) from a new segment that
    /// gets the conversation so far. Reports `false` when the turn isn't
    /// answering a message, so the caller's normal failure handling applies.
    pub async fn restart_chat_segment(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        turn: &RunTurn,
        code: i32,
        log_key: Option<&str>,
    ) -> bool {
        match self
            .try_restart_chat_segment(ctx, c, turn, code, log_key)
            .await
        {
            Ok(restarted) => restarted,
            Err(err) => {
                tracing::error!(run = %c.run.id, %err, "restart chat segment");
                false
            }
        }
    }

    async fn try_restart_chat_segment(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        turn: &RunTurn,
        code: i32,
        log_key: Option<&str>,
    ) -> Result<bool, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_run_chat(&mut *tx, c.run.id, c.run.workspace_id).await?;
        let run = one(qs::lock_run(&mut *tx, c.run.id).await)?;
        if run.state != "running" {
            return Ok(false);
        }
        verify_execution(ctx, &mut *tx, run.id).await?;
        let restarted = self
            .runs_service()
            .restart_chat_segment(&mut *tx, chat, &run, turn)
            .await?;
        if !restarted {
            return Ok(false);
        }
        qr::finish_turn(
            &mut *tx,
            turn.id,
            Some(code),
            log_key,
            &serde_json::json!({}),
        )
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(true)
    }

    /// Handles setup and invocation failures before a harness result exists.
    /// The segment stays usable; pending and running records can't block its
    /// next turn.
    pub async fn fail_chat(&self, ctx: &Ctx, c: &RunCtx, outcome: &str) {
        // The closure hands its future to a `for<'t>` bound, which can't name
        // the lifetime of anything it borrows: each attempt owns its inputs.
        let (run_id, workspace_id) = (c.run.id, c.run.workspace_id);
        let svc = self.runs_service();
        let r = self
            .retry_chat_transaction(ctx, |tx| {
                let (ctx, svc, outcome) = (ctx.clone(), svc.clone(), outcome.to_string());
                Box::pin(async move {
                    let chat = lock_run_chat(&mut **tx, run_id, workspace_id).await?;
                    let run = one(qs::lock_run(&mut **tx, run_id).await)?;
                    if !matches!(run.state.as_str(), "running" | "paused" | "starting") {
                        return Ok(());
                    }
                    verify_execution(&ctx, &mut **tx, run.id).await?;
                    qc::finish_unfinished_chat_turns(&mut **tx, run.id)
                        .await
                        .map_err(db)?;
                    one(qc::append_chat_message(
                        &mut **tx,
                        &AppendChatMessageParams {
                            session_id: chat.id,
                            role: "system".into(),
                            body_md: outcome,
                            harness: None,
                            model: None,
                            run_id: Some(run.id),
                            run_turn_id: None,
                            context_refs: serde_json::json!([]),
                            citations: serde_json::json!([]),
                            usage: None,
                            persona_id: None,
                        },
                    )
                    .await)?;
                    idle_chat(&mut **tx, &chat, &run, "failed").await?;
                    qc::expire_run_chat_steers(&mut **tx, run.id)
                        .await
                        .map_err(db)?;
                    svc.resume_interrupted_chat(&mut **tx, chat.id, run.id, None, 0)
                        .await
                })
            })
            .await;
        if let Err(err) = r {
            tracing::error!(run = %run_id, %err, "fail chat turn");
        }
    }

    /// Completes chat segments that have waited on the person longer than the
    /// idle TTL, so a runner doesn't keep their workspace forever. The chat
    /// itself stays usable: its next message starts a new segment that gets
    /// the conversation so far as a handoff.
    pub async fn expire_idle_chats(&self, _ctx: &Ctx) {
        let ttl = if self.cfg.chat_idle_ttl.is_zero() {
            DEFAULT_CHAT_IDLE_TTL
        } else {
            self.cfg.chat_idle_ttl
        };
        let cutoff = chrono::Utc::now() - chrono::Duration::from_std(ttl).unwrap_or_default();
        let ids = match qr::idle_chat_runs(&self.pool, cutoff).await {
            Ok(ids) => ids,
            Err(err) => {
                tracing::warn!(%err, "idle chat runs");
                return;
            }
        };
        for row in ids {
            if let Err(err) = self.expire_idle_chat(row.id, row.workspace_id).await {
                tracing::warn!(run = %row.id, %err, "end idle chat");
            }
        }
    }

    async fn expire_idle_chat(&self, id: Uuid, workspace_id: Uuid) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        // Session lock before run lock, like every chat mutation.
        let chat = match lock_run_chat(&mut *tx, id, workspace_id).await {
            Ok(chat) => Some(chat),
            // No chat holds this segment any more; still end it.
            Err(err) if is_no_rows(&err) => None,
            Err(err) => return Err(err),
        };
        let run = one(qs::lock_run(&mut *tx, id).await)?;
        // A message may have arrived since the scan.
        if run.state != "waiting" || chat.as_ref().is_some_and(|c| c.state == "running") {
            return Ok(());
        }
        if one(qc::has_running_chat_turn(&mut *tx, id).await)? {
            return Ok(());
        }
        one(qs::set_run_state(&mut *tx, id, "completed", None, Some("The chat went idle.")).await)?;
        qr::drop_pending_turns(&mut *tx, id).await.map_err(db)?;
        qs::expire_run_approvals(&mut *tx, id).await.map_err(db)?;
        qs::add_run_event(
            &mut *tx,
            id,
            "lifecycle",
            &serde_json::json!({"state": "chat_segment_ended", "reason": "idle"}),
        )
        .await
        .map_err(db)?;
        if let Some(chat) = &chat
            && chat.current_run_id == Some(id)
            && matches!(chat.state.as_str(), "idle" | "failed")
        {
            one(qc::set_chat_run_state(&mut *tx, chat.id, None, &chat.state).await)?;
        }
        runs::recompute_agent_status(&mut *tx, run.agent_id)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)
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
}
