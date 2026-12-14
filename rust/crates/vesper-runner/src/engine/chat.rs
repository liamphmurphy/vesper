//! A run's chat segment.
//!
//! Ported: the chat lock, idling, the setup script, stopped setups, segment
//! restarts, failures, idle expiry, and settling a turn (`finish_chat_turn`
//! with `harvestChatImages` and `dropImageBlobs`).
//!
//! What `finish_chat_turn` does is complete, including friction skill mining
//! (`enqueue_friction_skill_mining`, `skill_mining.rs`). External domains not
//! ported yet remain behind stand-ins on [`Runner`]:
//! - publishing design drafts (`designs.Service.PublishSettled`) and
//!   pre-voicing a spoken reply (`presynth.rs`'s `pre_synthesize_reply`)
//!   run through the
//!   [`DesignDraftPublisher`] and [`ReplyVoicer`] stand-ins on [`Runner`];
//!   without them they are off.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{OPTION_IMAGE_GENERATION, caps_of, is_eval_spec};
use vesper_harness::core::TurnResult;

use super::chat_images::{
    ChatImages, DirectChatImage, IMAGE_FAIL_ERROR, IMAGE_FOLLOWUP_PROMPT, image_failure_message,
};
use super::execution::{Ctx, db, is_no_rows, one, verify_execution};
use super::outbox::OutboxFile;
use super::pr_gates::plan_pr_gate_remediation;
use super::prepare::{KEEP_OUR_FILES_OUT_OF_GIT, chat_commit_author, ssh_setup};
use super::presynth::pre_synthesize_reply;
use super::runner::usd_micros;
use super::runner_lifecycle::{RunCtx, Runner};
use super::runner_start::allowed_scope;
use crate::personas::repos::MAX_WORK_BRANCHES;
use crate::repositories::setup_script_with_fork;
use crate::runs;
use crate::runs::attachments::{
    MAX_GENERATED_IMAGE_STORAGE_BYTES, chat_attachment_key, chat_attachment_name,
    generated_image_type,
};
use crate::runs::chat::chat_citations;
use crate::runs::chat::end_chat_segment;
use crate::runs::chat_asides::end_aside;
use crate::runs::chat_images::TRIGGER_IMAGE_FOLLOWUP;
use crate::runs::chat_personas::chat_speaker_id;
use crate::runs::chat_suggested_prompts::{
    extract_suggested_prompts, gate_and_extract_suggested_prompts,
};
use crate::runs::chat_svg::gate_svg_fences;
use crate::runs::coordinator::{CoordinatorTurnFinishInput, record_coordinator_child_turn_finish};
use crate::runs::library::library_image_title;
use crate::runs::pr_gates::TRIGGER_PR_GATE_REMEDIATION;
use crate::store::chat::{AppendChatMessageParams, CreateGeneratedChatAttachmentParams};
use crate::store::library::CreateLibraryItemParams;
use crate::store::models::{ChatSession, PushRequest, Run, RunTurn};
use crate::store::{
    chat as qc, chat_audio as qaud, chat_image_jobs as qij, chat_videos as qvid,
    code_review as qcr, library as qlib, repositories as qrepo, runner as qr, runs as qs,
};

/// Locks the chat a run belongs to (session lock before run lock, like
/// every chat mutation). A run without one is a no-rows error.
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
    ///
    /// Reports whether the setup was stopped, even when releasing the chat
    /// then fails: the caller must not treat a stopped setup as a failed one.
    pub async fn finish_stopped_chat_setup(&self, ctx: &Ctx, c: &RunCtx) -> bool {
        let mut stopped = false;
        if let Err(err) = self.release_stopped_setup(ctx, c, &mut stopped).await {
            tracing::error!(run = %c.run.id, %err, "finish stopped chat setup");
        }
        stopped
    }

    async fn release_stopped_setup(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        stopped: &mut bool,
    ) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_run_chat(&mut tx, c.run.id, c.run.workspace_id).await?;
        let run = one(qs::lock_run(&mut *tx, c.run.id).await)?;
        if run.state != "paused" {
            return Ok(());
        }
        verify_execution(ctx, &mut tx, run.id).await?;
        *stopped = true;
        // Setup may have been killed halfway through a clone or the Space's
        // package install. Setup only runs when a run starts, and a waiting
        // run takes the next message as it is, so end this segment: the next
        // turn gets a fresh run whose setup starts over.
        qc::finish_unfinished_chat_turns(&mut *tx, run.id)
            .await
            .map_err(db)?;
        let chat_id = chat.id;
        let chat = ChatSession {
            state: "idle".into(),
            ..chat
        };
        end_chat_segment(
            &mut tx,
            chat,
            "Workspace setup was stopped before it finished.",
            "setup_stopped",
        )
        .await?;
        self.runs_service()
            .resume_interrupted_chat(&mut tx, chat_id, run.id, None, 0)
            .await?;
        tx.commit().await.map_err(db)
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
        let chat = lock_run_chat(&mut tx, c.run.id, c.run.workspace_id).await?;
        let run = one(qs::lock_run(&mut *tx, c.run.id).await)?;
        if run.state != "running" {
            return Ok(false);
        }
        verify_execution(ctx, &mut tx, run.id).await?;
        let restarted = self
            .runs_service()
            .restart_chat_segment(&mut tx, chat, &run, turn)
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
                    let chat = lock_run_chat(&mut *tx, run_id, workspace_id).await?;
                    let run = one(qs::lock_run(&mut **tx, run_id).await)?;
                    if !matches!(run.state.as_str(), "running" | "paused" | "starting") {
                        return Ok(());
                    }
                    verify_execution(&ctx, &mut *tx, run.id).await?;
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
                    idle_chat(&mut *tx, &chat, &run, "failed").await?;
                    qc::expire_run_chat_steers(&mut **tx, run.id)
                        .await
                        .map_err(db)?;
                    if runs::spec(&run).is_ok_and(|s| is_eval_spec(&s)) {
                        let mut failed_chat = chat;
                        failed_chat.state = "failed".into();
                        end_chat_segment(tx, failed_chat, "Eval turn failed.", "eval_failed")
                            .await?;
                        return Ok(());
                    }
                    svc.resume_interrupted_chat(&mut *tx, chat.id, run.id, None, 0)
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

    pub(crate) async fn expire_idle_chat(
        &self,
        id: Uuid,
        workspace_id: Uuid,
    ) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        // Session lock before run lock, like every chat mutation.
        let chat = match lock_run_chat(&mut tx, id, workspace_id).await {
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
        runs::recompute_agent_status(&mut tx, run.agent_id)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)
    }

    /// Stores the images an image-generating chat copied into its outbox,
    /// plus any produced directly in-process (e.g. Gemini API). It runs
    /// before the turn's transaction so no blob I/O happens under row locks;
    /// a failure is logged as a run event and never fails the turn.
    async fn harvest_chat_images(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        direct: Vec<DirectChatImage>,
    ) -> Vec<GeneratedImage> {
        let run_id = c.run.id;
        let Some(blobs) = self
            .blobs
            .as_ref()
            .filter(|_| !self.cfg.attachment_bucket.is_empty())
        else {
            self.image_warning(
                ctx,
                run_id,
                "chat_images_skipped",
                json!("no attachment storage is configured"),
            )
            .await;
            return Vec::new();
        };
        let chat = match one(qc::chat_session_for_run(&self.pool, Some(run_id)).await) {
            Ok(chat) => chat,
            Err(err) => {
                tracing::warn!(run = %run_id, %err, "harvest chat images");
                return Vec::new();
            }
        };
        let mut stored =
            match qc::chat_generated_image_bytes(&self.pool, chat.workspace_id, chat.created_by)
                .await
            {
                Ok(n) => n.unwrap_or(0),
                Err(err) => {
                    tracing::warn!(run = %run_id, %err, "generated image usage");
                    return Vec::new();
                }
            };
        if stored >= MAX_GENERATED_IMAGE_STORAGE_BYTES {
            self.image_warning(ctx, run_id, "chat_images_skipped", json!("quota"))
                .await;
            return Vec::new();
        }
        let (mut files, mut skipped) = match self
            .backend
            .read_outbox(&ctx.cancel, &run_id.to_string())
            .await
        {
            Ok(read) => read,
            Err(err) => {
                tracing::warn!(run = %run_id, %err, "read chat outbox");
                if direct.is_empty() {
                    self.image_warning(ctx, run_id, "chat_images_failed", json!(err.to_string()))
                        .await;
                    return Vec::new();
                }
                (Vec::new(), Vec::new())
            }
        };
        files.extend(direct.into_iter().map(|d| OutboxFile {
            name: d.name,
            data: d.data,
        }));
        let mut out = Vec::new();
        for f in files {
            let name = chat_attachment_name(&f.name);
            let Some(ct) =
                generated_image_type(&f.data).filter(|_| !name.is_empty() && !f.data.is_empty())
            else {
                skipped.push(format!("{}: not a png, jpeg, webp or gif image", f.name));
                continue;
            };
            let size = i64::try_from(f.data.len()).unwrap_or(i64::MAX);
            if stored.saturating_add(size) > MAX_GENERATED_IMAGE_STORAGE_BYTES {
                skipped.push(format!("{}: quota", f.name));
                continue;
            }
            stored += size;
            let key = chat_attachment_key(chat.workspace_id, chat.created_by);
            if let Err(err) = blobs
                .put(&self.cfg.attachment_bucket, &key, f.data, ct)
                .await
            {
                tracing::warn!(run = %run_id, %err, "store generated image");
                skipped.push(format!("{}: couldn't be stored", f.name));
                continue;
            }
            out.push(GeneratedImage {
                outbox: f.name,
                name,
                content_type: ct.to_string(),
                key,
                size,
            });
        }
        if !skipped.is_empty() {
            self.image_warning(ctx, run_id, "chat_images_skipped", json!(skipped))
                .await;
        }
        out
    }

    async fn image_warning(&self, ctx: &Ctx, run_id: Uuid, state: &str, detail: Value) {
        self.event(
            ctx,
            run_id,
            "lifecycle",
            json!({"state": state, "detail": detail}),
        )
        .await;
    }

    /// Removes stored images that never got a row, through the store they
    /// were written to. A runner crash between the put and the turn's commit
    /// can still orphan blobs; a sweep for those is a follow-up.
    pub(super) async fn drop_image_blobs(&self, imgs: &[GeneratedImage]) {
        let Some(blobs) = &self.blobs else {
            return;
        };
        for im in imgs {
            if let Err(err) = blobs.delete(&self.cfg.attachment_bucket, &im.key).await {
                tracing::warn!(key = %im.key, %err, "remove unbound generated image");
            }
        }
    }

    /// Settles a chat turn the harness answered (or that was stopped): stores
    /// its reply or failure, usage and images, then idles the chat or starts
    /// the turn that follows (an image follow-up, a PR gate remediation, a
    /// relay, a steer or a queued follow-up).
    #[allow(clippy::too_many_arguments)]
    pub async fn finish_chat_turn(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        turn: &RunTurn,
        res: &TurnResult,
        code: i32,
        wait_err: Option<&str>,
        log_key: Option<&str>,
        work: ChatTurnCode,
        jobs: ChatImages,
    ) {
        let succeeded = wait_err.is_none() && code == 0 && !res.is_error && !res.usage_limited;
        // A Codex chat copies its pictures to the outbox itself; any other
        // chat's come from the image jobs its generate_image requests ran.
        let mut imgs = Vec::new();
        if (c.spec.option(OPTION_IMAGE_GENERATION) == "true" || jobs.ran) && succeeded {
            imgs = self.harvest_chat_images(ctx, c, jobs.direct).await;
        }
        // The closure hands its future to a `for<'t>` bound, which can't name
        // the lifetime of anything it borrows: each attempt shares owned
        // inputs and reports its outcome through `outcome`.
        let input = Arc::new(TurnFinish {
            run_id: c.run.id,
            workspace_id: c.run.workspace_id,
            execution: ctx.execution,
            turn: turn.clone(),
            res: res.clone(),
            code,
            turn_failed: !succeeded,
            log_key: log_key.map(str::to_string),
            work,
            imgs,
            svc: self.runs_service(),
            voicer: self.reply_voicer.clone(),
        });
        let outcome = Arc::new(Mutex::new(TurnOutcome::default()));
        let r = self
            .retry_chat_transaction(ctx, |tx| {
                let (input, outcome) = (Arc::clone(&input), Arc::clone(&outcome));
                Box::pin(async move {
                    let o = settle_chat_turn(&mut *tx, &input).await?;
                    *outcome.lock().unwrap_or_else(|e| e.into_inner()) = o;
                    Ok(())
                })
            })
            .await;
        let o = outcome.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Err(err) = &r {
            tracing::error!(run = %c.run.id, %err, "finish chat turn");
            if !ctx.is_cancelled() {
                self.fail_chat(
                    ctx,
                    c,
                    "The reply could not be saved. Send another message to retry.",
                )
                .await;
            }
        }
        // What the turn drafted on designs becomes the person's to see now.
        // Best effort: opening the design publishes whatever this misses.
        if let Some(designs) = &self.design_drafts
            && let Err(err) = designs.publish_settled(turn.id).await
        {
            tracing::error!(run = %c.run.id, turn = %turn.id, %err, "publish design drafts");
        }
        if r.is_ok() && code == 0 && !res.is_error && !res.usage_limited && o.replied {
            self.enqueue_friction_skill_mining(
                ctx,
                c,
                turn,
                &o.reply,
                &input.work,
                o.remediation_attempt,
            )
            .await;
        }
        let imgs = &input.imgs;
        if imgs.is_empty() {
            return;
        }
        if r.is_err() || !o.bound {
            self.drop_image_blobs(imgs).await;
            return;
        }
        // Committed: the files must not be attached to a later message too.
        let names: Vec<String> = imgs.iter().map(|im| im.outbox.clone()).collect();
        if let Err(err) = self
            .backend
            .remove_outbox(&ctx.without_cancel().cancel, &c.run.id.to_string(), &names)
            .await
        {
            tracing::warn!(run = %c.run.id, %err, "clear chat outbox");
        }
    }
}

/// The `lifecycle` event states a node reports a coding turn's changes and
/// pushed work branches with, stored with its events before it ends so
/// [`settle_node_chat_turn`] puts them on the reply and the chat.
pub use vesper_proto::runner_node::{TURN_CODE_CHANGES_STATE, TURN_REPOSITORY_BRANCHES_STATE};

/// How a Node Link node reported a chat turn's end, for
/// [`settle_node_chat_turn`].
#[derive(Debug, Clone, Default)]
pub struct NodeChatTurn {
    pub run_id: Uuid,
    pub workspace_id: Uuid,
    pub turn_id: Uuid,
    pub final_text: String,
    /// Why the turn failed, if it did.
    pub error: Option<String>,
    pub exit_code: i32,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    pub cost_usd: f64,
    pub log_key: Option<String>,
}

/// What [`settle_node_chat_turn`] may use besides the database. Each is
/// optional: without one, that part of the legacy settlement is skipped.
#[derive(Clone, Copy, Default)]
pub struct NodeSettleDeps<'a> {
    /// Where the images the node staged go.
    pub images: Option<NodeImageStore<'a>>,
    /// Records which skills the turn read, for Skill Curator.
    pub skill_usage: Option<&'a dyn super::skill_telemetry::SkillUsageRecorder>,
}

/// Where [`settle_node_chat_turn`] keeps the images a node staged for the
/// turn: the blob store and the chat attachment bucket.
#[derive(Clone, Copy)]
pub struct NodeImageStore<'a> {
    pub blobs: &'a vesper_core::blob::Store,
    pub bucket: &'a str,
}

/// What [`settle_node_chat_turn`] committed.
#[derive(Debug, Clone, Default)]
pub struct NodeChatTurnOutcome {
    pub replied: bool,
    pub reply: String,
}

/// Settles a chat turn a Node Link node ran through the legacy runner's own
/// settlement transaction ([`settle_chat_turn`]): its reply (with the
/// opening line, citations, SVG gating and suggested prompts), usage, video,
/// audio and push-request links, image and PR-gate remediation follow-up
/// turns, persona relays, coordinator child bookkeeping, asides, Eval Lab
/// segments, pending steers and queued follow-ups.
///
/// The opening line and tool-call count come from the turn's stored
/// `run_events`; pending push requests staged in the turn drive PR-gate
/// remediation. With `deps.images`, a successful turn of a run that may
/// generate images gets the images its node staged attached to the reply;
/// every other turn's staged images are deleted. With `deps.skill_usage`, the
/// SKILL.md playbooks its tool calls opened are recorded (the legacy
/// `flush_skill_usage`).
pub async fn settle_node_chat_turn(
    pool: &sqlx::PgPool,
    svc: runs::Service,
    t: NodeChatTurn,
    deps: NodeSettleDeps<'_>,
) -> Result<NodeChatTurnOutcome, AppError> {
    let images = deps.images;
    let turn = one(qr::get_turn(pool, t.turn_id).await)?;
    let turn_seq = turn.seq;

    let events: Vec<(String, Value)> = sqlx::query_as(
        "SELECT type, payload FROM run_events WHERE run_id = $1 AND at >= $2 ORDER BY at, seq",
    )
    .bind(t.run_id)
    .bind(turn.started_at)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let mut opening = super::opening::OpeningLine::default();
    let mut tool_calls = 0i64;
    let mut subagent_tool_calls = 0i64;
    let mut changes = Vec::new();
    let mut reported_branches: HashMap<String, Vec<String>> = HashMap::new();
    let skill_reads = super::skill_telemetry::SkillReadTracker::default();
    for (typ, payload) in &events {
        // Helpers' reads count too, as they did when the legacy runner
        // watched the harness's whole stream.
        if let Some(p) = payload.as_object() {
            skill_reads.observe(typ, p);
        }
        // Keep helper usage separate from main-agent activity and opening text.
        if payload.get("subagent").and_then(Value::as_bool) == Some(true) {
            if typ == "tool_call" {
                subagent_tool_calls += 1;
            }
            continue;
        }
        if typ == "lifecycle"
            && payload.get("state").and_then(Value::as_str) == Some(TURN_CODE_CHANGES_STATE)
        {
            if let Some(list) = payload.get("changes") {
                changes = serde_json::to_vec(list).unwrap_or_default();
            }
            continue;
        }
        if typ == "lifecycle"
            && payload.get("state").and_then(Value::as_str) == Some(TURN_REPOSITORY_BRANCHES_STATE)
        {
            if let Some(map) = payload.get("branches") {
                reported_branches = serde_json::from_value(map.clone()).unwrap_or_default();
            }
            continue;
        }
        if typ == "tool_call" {
            tool_calls += 1;
        }
        if let Some(p) = payload.as_object() {
            opening.see(typ, p);
        }
    }

    let mut staged_pushes = Vec::new();
    let chat = qc::chat_session_for_run(pool, Some(t.run_id))
        .await
        .map_err(db)?;
    if let Some(chat) = &chat {
        staged_pushes = qcr::chat_push_requests(pool, chat.id)
            .await
            .map_err(db)?
            .into_iter()
            .filter(|pr| pr.turn_id == Some(t.turn_id) && pr.state == "pending")
            .collect();
    }

    let error = t.error.clone().filter(|e| !e.trim().is_empty());
    let res = TurnResult {
        is_error: error.is_some(),
        error: error.clone().unwrap_or_default(),
        final_text: t.final_text.clone(),
        opening: opening.line,
        usage: vesper_harness::core::Usage {
            input_tokens: t.input_tokens,
            output_tokens: t.output_tokens,
            cached_tokens: t.cached_tokens,
            tool_calls,
            subagent_tool_calls,
            cost_usd: t.cost_usd,
            cost_source: if t.cost_usd > 0.0 {
                "harness".into()
            } else {
                String::new()
            },
            ..Default::default()
        },
        ..TurnResult::default()
    };
    let turn_failed = error.is_some() || t.exit_code != 0;
    let run = qs::get_run(pool, t.run_id, t.workspace_id)
        .await
        .ok()
        .flatten();
    let spec = run.as_ref().and_then(|run| runs::spec(run).ok());
    let repository_branches = match (&run, &spec) {
        (Some(run), Some(spec)) => node_repository_branches(run, spec, reported_branches),
        _ => HashMap::new(),
    };
    let mut imgs = Vec::new();
    if let Some(store) = images {
        // The node's own check isn't trusted: only a successful turn of a run
        // frozen with image generation on keeps what it staged.
        let generates = !turn_failed
            && spec
                .as_ref()
                .is_some_and(|spec| spec.option(OPTION_IMAGE_GENERATION) == "true");
        match &chat {
            Some(chat) if generates => {
                imgs = super::node_images::collect(
                    pool,
                    store.blobs,
                    store.bucket,
                    t.run_id,
                    t.turn_id,
                    (chat.workspace_id, chat.created_by),
                )
                .await;
            }
            _ => super::node_images::clear_slots(store.blobs, t.run_id, t.turn_id).await,
        }
    }
    let f = TurnFinish {
        run_id: t.run_id,
        workspace_id: t.workspace_id,
        execution: None,
        turn,
        res,
        code: t.exit_code,
        turn_failed,
        // Where the node uploads the turn's transcript (as the legacy
        // runner's session did).
        log_key: t
            .log_key
            .or_else(|| Some(format!("runs/{}/turn-{:03}.jsonl", t.run_id, turn_seq))),
        work: ChatTurnCode {
            changes,
            repository_branches,
            staged_pushes,
            ..ChatTurnCode::default()
        },
        imgs,
        svc,
        voicer: None,
    };
    let mut last = Err(AppError::internal("settle node chat turn"));
    for attempt in 0..3u64 {
        let once = async {
            let mut tx = pool.begin().await.map_err(db)?;
            let out = settle_chat_turn(&mut tx, &f).await?;
            tx.commit().await.map_err(db)?;
            Ok::<_, AppError>(out)
        };
        last = once.await;
        if last.is_ok() {
            break;
        }
        if attempt < 2 {
            tokio::time::sleep(std::time::Duration::from_millis((attempt + 1) * 100)).await;
        }
    }
    let bound = last.as_ref().is_ok_and(|out| out.bound);
    if !bound && let Some(store) = images {
        super::node_images::discard(store.blobs, store.bucket, &f.imgs).await;
    }
    let out = last?;
    // Like the legacy `flush_skill_usage`, with its own deadline.
    let read = skill_reads.snapshot();
    if let Some(recorder) = deps.skill_usage
        && !read.is_empty()
        && tokio::time::timeout(
            super::process::CONTROL_TIMEOUT,
            super::skill_telemetry::record_chat_skill_reads(
                pool,
                recorder,
                t.run_id,
                t.workspace_id,
                &read,
            ),
        )
        .await
        .is_err()
    {
        tracing::warn!(run = %t.run_id, "record skill usage: deadline exceeded");
    }
    // A clean reply may teach a skill (the legacy runner's
    // enqueue_friction_skill_mining after finish_chat_turn).
    if out.replied
        && !f.turn_failed
        && let Ok(Some(run)) = qs::get_run(pool, t.run_id, t.workspace_id).await
        && let Ok(spec) = runs::spec(&run)
    {
        let _ = tokio::time::timeout(
            super::process::CONTROL_TIMEOUT,
            super::skill_mining::enqueue_friction_skill_mining_for(
                pool,
                t.run_id,
                &spec,
                &f.turn,
                &out.reply,
                &f.work,
                out.remediation_attempt,
            ),
        )
        .await;
    }
    Ok(NodeChatTurnOutcome {
        replied: out.replied,
        reply: out.reply,
    })
}

/// The work branches a node reported for a coding chat's checkouts, kept as
/// the legacy `chat_pushed_branches` did: only for a chat allowed to write
/// repositories, only valid work-branch names, each listed once. The node
/// reports what git recorded; this is where it is trusted or not.
fn node_repository_branches(
    run: &Run,
    spec: &vesper_harness::agentdef::Resolved,
    reported: HashMap<String, Vec<String>>,
) -> HashMap<String, Vec<String>> {
    if run.purpose != runs::PURPOSE_CHAT || !allowed_scope(spec, "repo:write") {
        return HashMap::new();
    }
    reported
        .into_iter()
        .filter(|(url, _)| !url.trim().is_empty())
        .map(|(url, names)| {
            let mut kept: Vec<String> = Vec::new();
            for name in names {
                if crate::personas::repos::valid_work_branch(&name) && !kept.contains(&name) {
                    kept.push(name);
                }
            }
            (url, kept)
        })
        .collect()
}

/// What a coding chat's turn did in its repository: the changes JSON for its reply, the branches it
/// has pushed, and any push requests staged in this turn that remain pending.
#[derive(Debug, Clone, Default)]
pub struct ChatTurnCode {
    pub changes: Vec<u8>,
    pub branches: Vec<String>,
    pub repository_branches: HashMap<String, Vec<String>>,
    pub staged_pushes: Vec<PushRequest>,
}

/// A generated image stored for the turn, which its transaction binds to
/// the turn's assistant message.
#[derive(Debug, Clone)]
pub(super) struct GeneratedImage {
    /// The file's name in the outbox.
    pub(super) outbox: String,
    pub(super) name: String,
    pub(super) content_type: String,
    pub(super) key: String,
    pub(super) size: i64,
}

/// Publishes the design drafts a turn settled. A stand-in until the designs domain is ported:
/// without one, a turn's drafts are published when the design is next opened.
pub trait DesignDraftPublisher: Send + Sync {
    fn publish_settled<'a>(&'a self, turn_id: Uuid) -> BoxFuture<'a, Result<(), AppError>>;
}

/// Starts voicing a Live Voice turn's reply through the speech broker as soon as it is stored. A
/// stand-in until speech and media are ported: without one, a spoken reply is voiced when the
/// client asks. It runs inside the turn's transaction, so it must only start the work.
pub trait ReplyVoicer: Send + Sync {
    fn pre_synthesize(&self, workspace_id: Uuid, user_id: Uuid, persona_id: Uuid, body: &str);
}

/// A turn's settlement inputs, shared by each transaction attempt.
struct TurnFinish {
    run_id: Uuid,
    workspace_id: Uuid,
    execution: Option<Uuid>,
    turn: RunTurn,
    res: TurnResult,
    code: i32,
    turn_failed: bool,
    log_key: Option<String>,
    work: ChatTurnCode,
    imgs: Vec<GeneratedImage>,
    svc: runs::Service,
    voicer: Option<Arc<dyn ReplyVoicer>>,
}

/// What a committed settlement did, for the work after it.
#[derive(Debug, Clone, Default)]
struct TurnOutcome {
    /// The images have attachment rows.
    bound: bool,
    replied: bool,
    reply: String,
    remediation_attempt: i32,
}

/// The persona an appended message is from: the speaker for an assistant
/// reply, none for a system notice.
fn persona_for(role: &str, speaker: Option<Uuid>) -> Option<Uuid> {
    if role == "assistant" { speaker } else { None }
}

/// A run-turn message with no harness, model or persona (a system notice).
fn system_message(
    chat_id: Uuid,
    run_id: Uuid,
    turn_id: Uuid,
    body: String,
) -> AppendChatMessageParams {
    AppendChatMessageParams {
        session_id: chat_id,
        role: "system".into(),
        body_md: body,
        harness: None,
        model: None,
        run_id: Some(run_id),
        run_turn_id: Some(turn_id),
        context_refs: json!([]),
        citations: json!([]),
        usage: None,
        persona_id: None,
    }
}

/// One attempt at `finish_chat_turn`'s transaction.
async fn settle_chat_turn(
    conn: &mut PgConnection,
    f: &TurnFinish,
) -> Result<TurnOutcome, AppError> {
    let (turn, res, code) = (&f.turn, &f.res, f.code);
    let mut out = TurnOutcome::default();
    let chat = lock_run_chat(&mut *conn, f.run_id, f.workspace_id).await?;
    let run = one(qs::lock_run(&mut *conn, f.run_id).await)?;
    let current = one(qr::lock_turn(&mut *conn, turn.id).await)?;
    if current.status == "done" {
        // A commit whose acknowledgement was lost must not duplicate the
        // reply, its usage, or its automatic follow-up turn.
        out.bound = !f.imgs.is_empty();
        return Ok(out);
    }
    if let Some(token) = f.execution
        && (current.execution_token != Some(token)
            || current
                .execution_expires_at
                .is_none_or(|until| until <= Utc::now()))
    {
        return Err(AppError::internal("chat execution lease was lost"));
    }
    // Kept whatever came of the turn: a branch it pushed is on the remote.
    if !f.work.branches.is_empty() {
        qc::add_chat_work_branches(
            &mut *conn,
            &f.work.branches,
            i32::try_from(MAX_WORK_BRANCHES).unwrap_or(i32::MAX),
            chat.id,
        )
        .await
        .map_err(db)?;
    }
    for (url, branches) in &f.work.repository_branches {
        qrepo::save_repository_branches(&mut *conn, branches, chat.id, url)
            .await
            .map_err(db)?;
    }
    if !f.work.repository_branches.is_empty() {
        qrepo::refresh_chat_repository_branches(&mut *conn, chat.id)
            .await
            .map_err(db)?;
    }
    let usage = serde_json::to_value(&res.usage).map_err(AppError::internal)?;
    qr::finish_turn(
        &mut *conn,
        turn.id,
        Some(code),
        f.log_key.as_deref(),
        &usage,
    )
    .await
    .map_err(db)?;
    one(qs::add_run_usage(
        &mut *conn,
        &qs::AddRunUsageParams {
            id: run.id,
            tool_calls: res.usage.tool_calls as i32,
            input_tokens: res.usage.input_tokens,
            output_tokens: res.usage.output_tokens,
            cost_usd_micros: usd_micros(res.usage.cost_usd),
            cost_source: (!res.usage.cost_source.is_empty()).then(|| res.usage.cost_source.clone()),
        },
    )
    .await)?;
    // generate_image requests the turn never got to (its reply failed, or
    // the run was stopped) end as failed rather than staying queued with
    // nothing to show for them.
    let drop_reason = if run.state != "running" {
        "stopped"
    } else if f.turn_failed {
        "the reply failed before the image could be made"
    } else {
        "the image step never ran"
    };
    let dropped = qij::fail_queued_chat_image_jobs(&mut *conn, drop_reason, run.id, turn.id)
        .await
        .map_err(db)?;
    if run.state != "running" && run.state != "paused" {
        return Ok(out);
    }
    let is_eval_turn = runs::spec(&run).is_ok_and(|s| is_eval_spec(&s));
    let mut state = "idle";
    let (mut followup, mut image_followup) = (false, false);
    let (mut remediation_attempt, mut remediation_max) = (0, 0);
    let (mut replied, mut reply) = (false, String::new());
    let mut suggested_prompts: Option<Value> = None;
    let mut saved_msg_id: Option<Uuid> = None;
    let speaker = chat_speaker_id(&chat);
    if run.state == "running" {
        let (mut role, mut body) = ("assistant", res.final_text.clone());
        if f.turn_failed {
            (state, role) = ("failed", "system");
            body = res.error.clone();
            if body.is_empty() {
                body =
                    format!("The chat turn stopped (exit {code}). Send another message to retry.");
            }
        }
        let mut citations = json!([]);
        if role == "assistant" {
            citations = chat_citations(&mut *conn, run.id, turn.started_at).await?;
            body = gate_svg_fences(&mut *conn, &chat, &body).await?;
            (body, suggested_prompts) =
                gate_and_extract_suggested_prompts(&mut *conn, &chat, &body).await?;
        }
        // The opening line the chat showed while the turn worked stays in
        // the conversation, as its own reply ahead of the answer.
        let opening = res.opening.trim();
        if role == "assistant" && !opening.is_empty() {
            let (opening, _) = extract_suggested_prompts(opening);
            let opening = opening.trim();
            if !opening.is_empty() && opening != body.trim() {
                let opening = gate_svg_fences(&mut *conn, &chat, opening).await?;
                one(qc::append_chat_message(
                    &mut *conn,
                    &AppendChatMessageParams {
                        session_id: chat.id,
                        role: role.into(),
                        body_md: opening,
                        harness: Some(run.harness.clone()),
                        model: Some(run.model.clone()),
                        run_id: Some(run.id),
                        run_turn_id: Some(turn.id),
                        context_refs: json!([]),
                        citations: json!([]),
                        usage: None,
                        persona_id: speaker,
                    },
                )
                .await)?;
            }
        }
        let msg = one(qc::append_chat_message(
            &mut *conn,
            &AppendChatMessageParams {
                session_id: chat.id,
                role: role.into(),
                body_md: body.clone(),
                harness: Some(run.harness.clone()),
                model: Some(run.model.clone()),
                run_id: Some(run.id),
                run_turn_id: Some(turn.id),
                context_refs: json!([]),
                citations,
                usage: Some(usage),
                persona_id: persona_for(role, speaker),
            },
        )
        .await)?;
        if role == "assistant" {
            saved_msg_id = Some(msg.id);
            pre_synthesize_reply(
                f.voicer.as_deref(),
                turn,
                speaker,
                run.workspace_id,
                chat.created_by,
                &body,
            );
        }
        // The turn's videos (finished or not) show on the reply it stored.
        qvid::link_chat_video_jobs_to_message(
            &mut *conn,
            Some(msg.id),
            Some(run.id),
            Some(turn.id),
        )
        .await
        .map_err(db)?;
        qaud::link_chat_audio_jobs_to_message(
            &mut *conn,
            Some(msg.id),
            Some(run.id),
            Some(turn.id),
        )
        .await
        .map_err(db)?;
        qcr::link_push_requests_to_message(&mut *conn, Some(msg.id), Some(run.id), Some(turn.id))
            .await
            .map_err(db)?;
        // A failed reply gets no follow-up turn, so the person hears of its
        // image requests here. (A reply's own jobs are reported below.)
        if role == "system" {
            for j in &dropped {
                let body =
                    image_failure_message(IMAGE_FAIL_ERROR, j.error.as_deref().unwrap_or_default());
                one(qc::append_chat_message(
                    &mut *conn,
                    &system_message(chat.id, run.id, turn.id, body),
                )
                .await)?;
            }
        }
        if role == "assistant" {
            (replied, reply) = (true, body);
            if f.work.changes.len() > 2 {
                // more than "[]"
                let changes: Value =
                    serde_json::from_slice(&f.work.changes).map_err(AppError::internal)?;
                qc::set_chat_message_code_changes(&mut *conn, msg.id, &changes)
                    .await
                    .map_err(db)?;
            }
            let reviews = qcr::chat_code_reviews(&mut *conn, chat.id)
                .await
                .map_err(db)?;
            if let Some(first) = reviews.first() {
                let rev = chat
                    .repo_url
                    .as_deref()
                    .and_then(|url| reviews.iter().find(|r| r.repo_url == url))
                    .unwrap_or(first);
                if rev.branch.is_some() || rev.head_sha.is_some() {
                    qc::set_chat_message_git_ref(
                        &mut *conn,
                        msg.id,
                        rev.branch.as_deref(),
                        rev.head_sha.as_deref(),
                    )
                    .await
                    .map_err(db)?;
                }
            }
            // The image jobs this turn ran, by the outbox files they made, so
            // each job is linked to the attachment its image became.
            let job_rows = qij::chat_image_jobs_for_turn(&mut *conn, run.id, turn.id)
                .await
                .map_err(db)?;
            let job_by_file: HashMap<&str, Uuid> = job_rows
                .iter()
                .flat_map(|j| j.outbox_files.iter().map(move |f| (f.as_str(), j.id)))
                .collect();
            let mut linked = HashSet::new();
            for im in &f.imgs {
                let att = one(qc::create_generated_chat_attachment(
                    &mut *conn,
                    &CreateGeneratedChatAttachmentParams {
                        workspace_id: chat.workspace_id,
                        user_id: chat.created_by,
                        message_id: Some(msg.id),
                        filename: im.name.clone(),
                        content_type: im.content_type.clone(),
                        size_bytes: im.size,
                        blob_key: im.key.clone(),
                    },
                )
                .await)?;
                // A step asked for one image; if it left more, the first is its image.
                if let Some(&id) = job_by_file.get(im.outbox.as_str())
                    && !linked.contains(&id)
                {
                    qij::link_chat_image_job_attachment(&mut *conn, id, Some(att.id))
                        .await
                        .map_err(db)?;
                    linked.insert(id);
                }
                // Every generated image is kept in the person's Library too,
                // sharing the attachment's object.
                one(qlib::create_library_item(
                    &mut *conn,
                    &CreateLibraryItemParams {
                        workspace_id: chat.workspace_id,
                        user_id: chat.created_by,
                        kind: "image".into(),
                        title: library_image_title(&chat.title),
                        filename: im.name.clone(),
                        content_type: im.content_type.clone(),
                        size_bytes: im.size,
                        blob_key: im.key.clone(),
                        chat_id: Some(chat.id),
                        message_id: Some(msg.id),
                        persona_id: speaker,
                    },
                )
                .await)?;
            }
            out.bound = !f.imgs.is_empty();
            let mut finished = false;
            for j in &job_rows {
                finished = finished || j.state == "done" || j.state == "failed";
                if j.state != "failed" {
                    continue;
                }
                let (Some(kind), Some(error)) = (&j.failure_kind, &j.error) else {
                    continue;
                };
                let body = image_failure_message(kind, error);
                one(qc::append_chat_message(
                    &mut *conn,
                    &system_message(chat.id, run.id, turn.id, body),
                )
                .await)?;
            }
            // The assistant hasn't seen what came of its generate_image
            // calls: one automatic turn shows it the images and failures to
            // react to, and the chat keeps working until it ends. A Codex
            // chat made its images itself, and a follow-up never gets one.
            if !is_eval_turn
                && finished
                && !caps_of(&run.harness).chat_inline_image_gen
                && turn.trigger != TRIGGER_IMAGE_FOLLOWUP
            {
                let next = one(qs::start_turn(
                    &mut *conn,
                    run.id,
                    TRIGGER_IMAGE_FOLLOWUP,
                    IMAGE_FOLLOWUP_PROMPT,
                    None,
                )
                .await)?;
                qij::set_chat_image_jobs_followup(&mut *conn, Some(next.id), run.id, turn.id)
                    .await
                    .map_err(db)?;
                image_followup = true;
                followup = true;
            }
            if !is_eval_turn
                && !followup
                && !f.work.staged_pushes.is_empty()
                && !(chat.parent_chat_id.is_some() && chat.anchor_message_id.is_none())
                && let Some(plan) =
                    plan_pr_gate_remediation(&mut *conn, &chat, &run, turn, &f.work.staged_pushes)
                        .await?
            {
                one(qs::start_turn(
                    &mut *conn,
                    run.id,
                    TRIGGER_PR_GATE_REMEDIATION,
                    &plan.prompt,
                    None,
                )
                .await)?;
                followup = true;
                remediation_attempt = plan.attempt;
                remediation_max = plan.max_attempts;
            }
        }
    }
    if !followup {
        idle_chat(&mut *conn, &chat, &run, state).await?;
    }
    let mut ended = json!({"state": "turn_ended", "turn": turn.seq, "exit_code": code});
    out.replied = replied;
    out.reply = reply.clone();
    out.remediation_attempt = remediation_attempt;
    if image_followup {
        ended["image_followup"] = json!(true);
    }
    if remediation_attempt > 0 {
        ended["pr_gate_remediation"] = json!(true);
        ended["remediation_attempt"] = json!(remediation_attempt);
        ended["max_remediation_attempts"] = json!(remediation_max);
    }
    qs::add_run_event(&mut *conn, run.id, "lifecycle", &ended)
        .await
        .map_err(db)?;
    if followup {
        // The same persona reacts to its images first; that turn's reply is
        // what hands the conversation on.
        return Ok(out);
    }
    if is_eval_turn {
        // An Eval Lab turn answers one benchmark case: it hands nothing on to
        // other personas and releases its workspace right away.
        let mut settled_chat = chat;
        settled_chat.state = state.to_owned();
        end_chat_segment(&mut *conn, settled_chat, "Eval turn finished.", "eval_done").await?;
        return Ok(out);
    }
    if chat.parent_chat_id.is_some() {
        // A thread waits for the person's next reply, like a chat, but hands
        // nothing on to other personas.
        if chat.anchor_message_id.is_some() {
            if replied && let (Some(prompts), Some(id)) = (&suggested_prompts, saved_msg_id) {
                qc::set_chat_message_suggested_prompts(&mut *conn, id, prompts)
                    .await
                    .map_err(db)?;
            }
            return Ok(out);
        }
        // An aside answers one question: it hands nothing on and keeps no
        // workspace once it has answered (or was stopped).
        end_aside(&mut *conn, chat.id).await?;
        return Ok(out);
    }
    if chat.parent_coordinator_chat_id.is_some() {
        let paused_budget = record_coordinator_child_turn_finish(
            &mut *conn,
            &chat,
            &CoordinatorTurnFinishInput {
                replied,
                reply: reply.clone(),
                error_body: res.error.clone(),
                usage_limited: res.usage_limited,
                code_changes: f.work.changes.clone(),
                branches: f.work.branches.clone(),
            },
        )
        .await?;
        if paused_budget {
            // Never silently auto-resume a budget-paused or rate-limited child thread.
            qc::expire_run_chat_steers(&mut *conn, run.id)
                .await
                .map_err(db)?;
            return Ok(out);
        }
    }
    // A reply that mentions other personas hands the conversation on.
    f.svc
        .relay_chat(&mut *conn, chat.id, &reply, replied)
        .await?;
    // A stopped reply may have been interrupted by a new message.
    f.svc
        .resume_interrupted_chat(&mut *conn, chat.id, run.id, Some(turn.started_at), 0)
        .await?;
    // Only a turn that ended with a reply sends a remaining pending steer or
    // the next queued follow-up; after a stop or a failure, expire pending
    // steers and hold the follow-up queue for the person.
    if !replied {
        qc::expire_run_chat_steers(&mut *conn, run.id)
            .await
            .map_err(db)?;
        return Ok(out);
    }
    f.svc
        .resume_pending_chat_steer(&mut *conn, chat.id, run.id, 0)
        .await?;
    f.svc.send_next_followup(&mut *conn, chat.id, 0).await?;
    // Attach suggested follow-ups only when the chat actually settled to
    // idle (no persona relay, steer, or queued follow-up took over).
    if let (Some(prompts), Some(id)) = (&suggested_prompts, saved_msg_id) {
        let latest = one(qc::get_chat_session(&mut *conn, chat.id, chat.workspace_id).await)?;
        if latest.state == "idle" {
            qc::set_chat_message_suggested_prompts(&mut *conn, id, prompts)
                .await
                .map_err(db)?;
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "chat_tests.rs"]
mod tests;
