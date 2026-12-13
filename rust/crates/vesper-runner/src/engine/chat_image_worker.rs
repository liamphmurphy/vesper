//! The control plane's chat image worker: runs the generate_image jobs a chat
//! turn queued once the turn has settled on the Node Link path.
//!
//! On the legacy runner, `Runner::turn` ran a turn's queued jobs itself
//! (`run_chat_image_jobs`) before storing its reply. A Node Link turn is
//! settled by the control plane (`persist_turn_completion` in
//! `vesper-http`'s `runner_nodes.rs`), which stores the reply and leaves the
//! jobs `queued`; this worker picks them up from there:
//!
//! - a Gemini API job is made in-process ([`generate_gemini_chat_image`],
//!   shared with the legacy runner), stored as a generated chat attachment on
//!   the turn's reply (and in the person's Library), and linked to its job;
//! - a job on an engine that needs a harness process in the run's VM (Codex,
//!   Antigravity) fails with a short reason, since the control plane has no
//!   VM to run it in;
//! - each failure is told under the reply, as the legacy settlement did;
//! - once every job of the turn has finished, one `image_followup` turn is
//!   queued so the assistant sees what came of its requests (the node path's
//!   `TurnCompiler` delivers the images and results into that turn).
//!
//! Safety across restarts: a job is claimed with a `queued` → `running`
//! transition marked [`CONTROL_PLANE_IMAGE_SESSION`]; while it works on a
//! turn the worker holds a Postgres advisory lock for it on a connection of
//! its own, so a `running` job whose lock nobody holds was interrupted by a
//! crash and is failed as such ([`ChatImageWorker::recover`]), and a turn
//! whose jobs all finished without a follow-up gets one then.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sqlx::{Connection as _, PgPool};
use tokio::io::AsyncReadExt as _;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::blob;
use vesper_core::error::AppError;
use vesper_harness::agentdef::is_eval_spec;

use super::chat::lock_run_chat;
use super::chat_images::{
    DEFAULT_CHAT_IMAGE_TIMEOUT, DirectChatImage, GeminiChatImageDeps, IMAGE_FAIL_ERROR,
    IMAGE_FOLLOWUP_PROMPT, ImageMedia, engine_label, generate_gemini_chat_image, image_engine,
    image_failure_message,
};
use super::execution::{db, one};
use super::runner_lifecycle::{AttachmentStore, Blobs};
use crate::runs;
use crate::runs::attachments::{MAX_GENERATED_IMAGE_STORAGE_BYTES, chat_attachment_key};
use crate::runs::chat_images::TRIGGER_IMAGE_FOLLOWUP;
use crate::runs::chat_personas::chat_speaker_id;
use crate::runs::image_engine::ENGINE_GEMINI;
use crate::runs::library::library_image_title;
use crate::store::chat::{AppendChatMessageParams, CreateGeneratedChatAttachmentParams};
use crate::store::chat_image_jobs::{
    self as qi, CHAT_IMAGE_TURN_LOCK_CLASS, CONTROL_PLANE_IMAGE_SESSION, FinishChatImageJobParams,
};
use crate::store::library::CreateLibraryItemParams;
use crate::store::models::{ChatImageJob, ChatSession, Run};
use crate::store::{chat as qc, library as qlib, runner as qr, runs as qs};

/// The run states in which a settled turn's run still wants its images: the
/// chat is waiting on the person, or already working on a later turn.
const LIVE_RUN_STATES: [&str; 2] = ["running", "waiting"];

/// How long after a turn ended its jobs wait when its settlement stored no
/// reply or notice (an empty reply), so the worker never races the
/// settlement itself.
pub const SETTLE_GRACE: Duration = Duration::from_secs(30);

/// How far back [`ChatImageWorker::recover`] looks for turns whose jobs all
/// finished without a follow-up.
pub const FOLLOWUP_RECOVERY_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// How often the worker polls when nothing woke it.
pub const POLL_INTERVAL: Duration = Duration::from_secs(5);

/// How often the worker recovers interrupted jobs and missing follow-ups.
pub const RECOVERY_INTERVAL: Duration = Duration::from_secs(60);

/// Turns handled per pass.
const TURN_BATCH: i64 = 16;

/// Why a job on an engine that needs a harness process in the run's VM
/// fails in the control plane: short and safe to show the person.
pub fn engine_unavailable_reason(engine: &str) -> String {
    format!(
        "{} image generation isn't available on this runner yet; use the Gemini API instead",
        engine_label(engine)
    )
}

/// Executes non-Gemini chat image engines (Codex, Antigravity) on a capable
/// runner node over the Node Link.
pub trait NodeChatImageRunner: Send + Sync {
    fn generate_image<'a>(
        &'a self,
        engine: &'a str,
        job: &'a ChatImageJob,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<DirectChatImage, (String, String)>>;
}

/// Runs the queued image jobs of chat turns settled on the Node Link path.
pub struct ChatImageWorker {
    pub pool: PgPool,
    /// The Gemini API; `None` fails Gemini jobs as not configured.
    pub media: Option<Arc<dyn ImageMedia>>,
    /// Where generated images are stored; `None` leaves them unstored.
    pub blobs: Option<Arc<dyn Blobs>>,
    /// Where reference images are read from; `None` sends none.
    pub attachments: Option<Arc<dyn AttachmentStore>>,
    pub attachment_bucket: String,
    /// Bounds one image generation request.
    pub timeout: Duration,
    /// Optional Node Link runner for Codex / Antigravity image generation.
    pub node_image_runner: Option<Arc<dyn NodeChatImageRunner>>,
}

impl ChatImageWorker {
    /// A worker with no media provider or storage; set the fields it needs.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            media: None,
            blobs: None,
            attachments: None,
            attachment_bucket: String::new(),
            timeout: DEFAULT_CHAT_IMAGE_TIMEOUT,
            node_image_runner: None,
        }
    }

    /// Attaches a [`NodeChatImageRunner`] for Codex and Antigravity image jobs.
    #[must_use]
    pub fn with_node_image_runner(mut self, runner: Arc<dyn NodeChatImageRunner>) -> Self {
        self.node_image_runner = Some(runner);
        self
    }

    /// A worker that stores images in `store`'s `bucket` and reaches the
    /// Gemini API through `media`.
    pub fn with_blob_store(
        pool: PgPool,
        media: Option<Arc<dyn ImageMedia>>,
        store: Arc<blob::Store>,
        bucket: String,
    ) -> Self {
        let adapter = Arc::new(BlobStoreAdapter(store));
        let mut w = Self::new(pool);
        w.media = media;
        w.blobs = Some(adapter.clone());
        w.attachments = Some(adapter);
        w.attachment_bucket = bucket;
        w
    }

    /// Runs until `cancel`: recovers first, then handles settled turns
    /// whenever `wake` fires or [`POLL_INTERVAL`] passes, and recovers again
    /// every [`RECOVERY_INTERVAL`].
    pub async fn run(self, mut wake: mpsc::Receiver<()>, cancel: CancellationToken) {
        self.recover().await;
        self.tick(&cancel).await;
        let start = tokio::time::Instant::now();
        let mut poll = tokio::time::interval_at(start + POLL_INTERVAL, POLL_INTERVAL);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut recovery = tokio::time::interval_at(start + RECOVERY_INTERVAL, RECOVERY_INTERVAL);
        recovery.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = cancel.cancelled() => return,
                _ = poll.tick() => {}
                Some(()) = wake.recv() => {}
                _ = recovery.tick() => {
                    self.recover().await;
                }
            }
            if cancel.is_cancelled() {
                return;
            }
            self.tick(&cancel).await;
        }
    }

    /// One pass over the settled turns with queued jobs; the number handled.
    pub async fn tick(&self, cancel: &CancellationToken) -> usize {
        let turns = match qi::settled_turns_with_queued_chat_image_jobs(
            &self.pool,
            SETTLE_GRACE.as_secs_f64(),
            TURN_BATCH,
        )
        .await
        {
            Ok(t) => t,
            Err(err) => {
                tracing::warn!(%err, "list settled chat image turns");
                return 0;
            }
        };
        let mut handled = 0;
        for (run_id, turn_id) in turns {
            if cancel.is_cancelled() {
                break;
            }
            if self.process_turn(cancel, run_id, turn_id).await {
                handled += 1;
            }
        }
        handled
    }

    /// Fails jobs a dead worker left `running` (telling the person, as for
    /// any failed job), then queues the follow-up of every turn whose jobs
    /// all finished without one. Returns how many follow-ups it queued.
    pub async fn recover(&self) -> usize {
        match qi::fail_interrupted_control_plane_chat_image_jobs(&self.pool).await {
            Ok(jobs) => {
                for job in &jobs {
                    tracing::warn!(run = %job.run_id, job = %job.id, "chat image job interrupted");
                    if let Err(err) = self
                        .post_failure_notice(job, IMAGE_FAIL_ERROR, "interrupted")
                        .await
                    {
                        tracing::warn!(job = %job.id, %err, "tell interrupted image job");
                    }
                    self.tool_result(job, Some(IMAGE_FAIL_ERROR)).await;
                }
            }
            Err(err) => tracing::warn!(%err, "recover interrupted chat image jobs"),
        }
        let turns = match qi::settled_turns_awaiting_chat_image_followup(
            &self.pool,
            FOLLOWUP_RECOVERY_MAX_AGE.as_secs_f64(),
            TURN_BATCH * 4,
        )
        .await
        {
            Ok(t) => t,
            Err(err) => {
                tracing::warn!(%err, "list chat image turns awaiting follow-up");
                return 0;
            }
        };
        let mut queued = 0;
        for (run_id, turn_id) in turns {
            match self.ensure_followup(run_id, turn_id).await {
                Ok(true) => queued += 1,
                Ok(false) => {}
                Err(err) => {
                    tracing::warn!(run = %run_id, turn = %turn_id, %err, "queue image follow-up")
                }
            }
        }
        queued
    }

    /// Runs one turn's queued jobs under its advisory lock, then queues its
    /// follow-up. `false` when another worker holds the turn.
    async fn process_turn(&self, cancel: &CancellationToken, run_id: Uuid, turn_id: Uuid) -> bool {
        // The lock lives on a connection of its own, closed when the work is
        // done: a crash (or a dropped future) closes it with the process, so
        // the lock never outlives the worker that took it.
        let mut conn = match self.pool.acquire().await {
            Ok(c) => c.detach(),
            Err(err) => {
                tracing::warn!(%err, "chat image worker connection");
                return false;
            }
        };
        let locked = match try_lock_turn(&mut conn, turn_id).await {
            Ok(l) => l,
            Err(err) => {
                tracing::warn!(turn = %turn_id, %err, "lock chat image turn");
                false
            }
        };
        if locked {
            self.run_turn_jobs(cancel, run_id, turn_id).await;
        }
        // Closing the connection ends its session and so releases the lock.
        if let Err(err) = conn.close().await {
            tracing::debug!(%err, "close chat image worker connection");
        }
        locked
    }

    async fn run_turn_jobs(&self, cancel: &CancellationToken, run_id: Uuid, turn_id: Uuid) {
        let jobs = match qi::chat_image_jobs_for_turn(&self.pool, run_id, turn_id).await {
            Ok(j) => j,
            Err(err) => {
                tracing::warn!(run = %run_id, %err, "image jobs");
                return;
            }
        };
        for job in jobs.iter().filter(|j| j.state == "queued") {
            if cancel.is_cancelled() {
                // Left queued: the next start runs it.
                return;
            }
            match qi::claim_chat_image_job(&self.pool, job.id).await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(err) => {
                    tracing::warn!(job = %job.id, %err, "claim image job");
                    continue;
                }
            }
            self.run_job(cancel, job).await;
        }
        if cancel.is_cancelled() {
            // `recover` queues the follow-up after the restart.
            return;
        }
        if let Err(err) = self.ensure_followup(run_id, turn_id).await {
            tracing::warn!(run = %run_id, turn = %turn_id, %err, "queue image follow-up");
        }
    }

    /// Runs one claimed job and records how it went.
    async fn run_job(&self, cancel: &CancellationToken, job: &ChatImageJob) {
        let run = qs::get_run(&self.pool, job.run_id, job.workspace_id)
            .await
            .ok()
            .flatten();
        let Some(run) = run.filter(|r| LIVE_RUN_STATES.contains(&r.state.as_str())) else {
            // The run was stopped: the job never starts.
            self.finish_failed(job, IMAGE_FAIL_ERROR, "stopped", false)
                .await;
            return;
        };
        // The prompt stays out of the event: it is the person's text, and the
        // run log is read by more people than the chat is.
        self.event(
            job.run_id,
            "tool_call",
            json!({"id": job.id.to_string(), "tool": "image_generation", "input": {}}),
        )
        .await;
        let engine = image_engine(job);
        if engine != ENGINE_GEMINI {
            if let Some(node_runner) = self.node_image_runner.as_ref() {
                match node_runner.generate_image(engine, job, self.timeout).await {
                    Ok(img) => self.finish_done(job, &run, img).await,
                    Err((kind, reason)) => {
                        let events = reason != "stopped";
                        self.finish_failed(job, &kind, &reason, events).await;
                    }
                }
            } else {
                let reason = engine_unavailable_reason(engine);
                self.finish_failed(job, IMAGE_FAIL_ERROR, &reason, true)
                    .await;
            }
            return;
        }
        let deps = GeminiChatImageDeps {
            pool: &self.pool,
            media: self.media.as_deref(),
            attachments: self.attachments.as_deref(),
            attachment_bucket: &self.attachment_bucket,
            timeout: self.timeout,
            live_states: &LIVE_RUN_STATES,
        };
        match generate_gemini_chat_image(&deps, cancel, job).await {
            Ok(img) => self.finish_done(job, &run, img).await,
            Err((kind, reason)) => {
                let events = reason != "stopped";
                self.finish_failed(job, kind, &reason, events).await;
            }
        }
    }

    /// Records a failed job and, unless its run was stopped, tells the person
    /// under the reply. `events` adds its tool_result.
    async fn finish_failed(&self, job: &ChatImageJob, kind: &str, reason: &str, events: bool) {
        let p = FinishChatImageJobParams {
            state: "failed".into(),
            error: Some(reason.to_owned()),
            failure_kind: Some(kind.to_owned()),
            outbox_files: Vec::new(),
            id: job.id,
        };
        let r: Result<(), AppError> = async {
            let mut tx = self.pool.begin().await.map_err(db)?;
            qi::finish_chat_image_job(&mut *tx, &p).await.map_err(db)?;
            if reason != "stopped" {
                let chat =
                    one(qc::lock_chat_session(&mut *tx, job.chat_id, job.workspace_id).await)?;
                append_failure_notice(&mut tx, &chat, job, kind, reason).await?;
            }
            tx.commit().await.map_err(db)
        }
        .await;
        if let Err(err) = r {
            tracing::warn!(job = %job.id, %err, "finish image job");
            // The job must not stay running: record it without the notice.
            if let Err(err) = qi::finish_chat_image_job(&self.pool, &p).await {
                tracing::warn!(job = %job.id, %err, "finish image job");
            }
        }
        if events {
            self.tool_result(job, Some(kind)).await;
        }
    }

    /// Tells the person why a job failed, outside a job update.
    async fn post_failure_notice(
        &self,
        job: &ChatImageJob,
        kind: &str,
        reason: &str,
    ) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = one(qc::lock_chat_session(&mut *tx, job.chat_id, job.workspace_id).await)?;
        append_failure_notice(&mut tx, &chat, job, kind, reason).await?;
        tx.commit().await.map_err(db)
    }

    /// Records a made image: stores it, then (in one transaction) attaches
    /// it to the turn's reply, keeps it in the Library, links the job to it
    /// and finishes the job. An image that can't be stored still finishes
    /// its job as done; the follow-up tells the assistant it was lost.
    async fn finish_done(&self, job: &ChatImageJob, run: &Run, img: DirectChatImage) {
        let done = FinishChatImageJobParams {
            state: "done".into(),
            error: None,
            failure_kind: None,
            outbox_files: vec![img.name.clone()],
            id: job.id,
        };
        match self.store_image(job, &img).await {
            Ok(Some((chat, key, size))) => {
                let r = self
                    .bind_image(job, run, &chat, &img, &key, size, &done)
                    .await;
                if let Err(err) = r {
                    tracing::warn!(job = %job.id, %err, "bind generated image");
                    if let Some(blobs) = &self.blobs
                        && let Err(err) = blobs.delete(&self.attachment_bucket, &key).await
                    {
                        tracing::warn!(%key, %err, "remove unbound generated image");
                    }
                    self.finish_plain(&done).await;
                }
            }
            Ok(None) => self.finish_plain(&done).await,
            Err(err) => {
                tracing::warn!(job = %job.id, %err, "store generated image");
                self.image_warning(
                    job.run_id,
                    "chat_images_skipped",
                    json!([format!("{}: couldn't be stored", img.name)]),
                )
                .await;
                self.finish_plain(&done).await;
            }
        }
        self.tool_result(job, None).await;
    }

    async fn finish_plain(&self, p: &FinishChatImageJobParams) {
        if let Err(err) = qi::finish_chat_image_job(&self.pool, p).await {
            tracing::warn!(job = %p.id, %err, "finish image job");
        }
    }

    /// Puts the image in the attachment bucket: its chat, key and size, or
    /// `None` when there is no storage or the person's image storage is full
    /// (each logged as a run event, like the legacy harvest).
    async fn store_image(
        &self,
        job: &ChatImageJob,
        img: &DirectChatImage,
    ) -> Result<Option<(ChatSession, String, i64)>, AppError> {
        let Some(blobs) = self
            .blobs
            .as_ref()
            .filter(|_| !self.attachment_bucket.is_empty())
        else {
            self.image_warning(
                job.run_id,
                "chat_images_skipped",
                json!("no attachment storage is configured"),
            )
            .await;
            return Ok(None);
        };
        let chat = one(qc::get_chat_session(&self.pool, job.chat_id, job.workspace_id).await)?;
        let stored = qc::chat_generated_image_bytes(&self.pool, chat.workspace_id, chat.created_by)
            .await
            .map_err(db)?
            .unwrap_or(0);
        let size = i64::try_from(img.data.len()).unwrap_or(i64::MAX);
        if stored.saturating_add(size) > MAX_GENERATED_IMAGE_STORAGE_BYTES {
            self.image_warning(
                job.run_id,
                "chat_images_skipped",
                json!([format!("{}: quota", img.name)]),
            )
            .await;
            return Ok(None);
        }
        let key = chat_attachment_key(chat.workspace_id, chat.created_by);
        blobs
            .put(
                &self.attachment_bucket,
                &key,
                img.data.clone(),
                &img.content_type,
            )
            .await?;
        Ok(Some((chat, key, size)))
    }

    #[allow(clippy::too_many_arguments)]
    async fn bind_image(
        &self,
        job: &ChatImageJob,
        run: &Run,
        chat: &ChatSession,
        img: &DirectChatImage,
        key: &str,
        size: i64,
        done: &FinishChatImageJobParams,
    ) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = one(qc::lock_chat_session(&mut *tx, chat.id, chat.workspace_id).await)?;
        let speaker = chat_speaker_id(&chat);
        // The reply the turn stored; a turn that replied with nothing gets an
        // empty reply to carry its images, as the legacy settlement stored.
        let msg_id = match qi::turn_assistant_message_id(&mut *tx, chat.id, job.turn_id)
            .await
            .map_err(db)?
        {
            Some(id) => id,
            None => {
                one(qc::append_chat_message(
                    &mut *tx,
                    &AppendChatMessageParams {
                        session_id: chat.id,
                        role: "assistant".into(),
                        body_md: String::new(),
                        harness: Some(run.harness.clone()),
                        model: Some(run.model.clone()),
                        run_id: Some(run.id),
                        run_turn_id: Some(job.turn_id),
                        context_refs: json!([]),
                        citations: json!([]),
                        usage: None,
                        persona_id: speaker,
                    },
                )
                .await)?
                .id
            }
        };
        let att = one(qc::create_generated_chat_attachment(
            &mut *tx,
            &CreateGeneratedChatAttachmentParams {
                workspace_id: chat.workspace_id,
                user_id: chat.created_by,
                message_id: Some(msg_id),
                filename: img.name.clone(),
                content_type: img.content_type.clone(),
                size_bytes: size,
                blob_key: key.to_owned(),
            },
        )
        .await)?;
        qi::link_chat_image_job_attachment(&mut *tx, job.id, Some(att.id))
            .await
            .map_err(db)?;
        // Every generated image is kept in the person's Library too, sharing
        // the attachment's object.
        one(qlib::create_library_item(
            &mut *tx,
            &CreateLibraryItemParams {
                workspace_id: chat.workspace_id,
                user_id: chat.created_by,
                kind: "image".into(),
                title: library_image_title(&chat.title),
                filename: img.name.clone(),
                content_type: img.content_type.clone(),
                size_bytes: size,
                blob_key: key.to_owned(),
                chat_id: Some(chat.id),
                message_id: Some(msg_id),
                persona_id: speaker,
            },
        )
        .await)?;
        qi::finish_chat_image_job(&mut *tx, done)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)
    }

    /// Queues the turn's image_followup once every job it asked for has
    /// finished (Go `finishChatTurn`'s follow-up): one automatic turn that
    /// shows the assistant what came of its generate_image calls. A no-op
    /// (`false`) while a job is unfinished, when the follow-up exists, when
    /// none of the jobs was the control plane's, when the run was stopped or
    /// moved on, and for follow-ups, eval turns and inline-image harnesses.
    pub async fn ensure_followup(&self, run_id: Uuid, turn_id: Uuid) -> Result<bool, AppError> {
        let Some(ws) = qi::chat_image_jobs_for_turn(&self.pool, run_id, turn_id)
            .await
            .map_err(db)?
            .first()
            .map(|j| j.workspace_id)
        else {
            return Ok(false);
        };
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_run_chat(&mut tx, run_id, ws).await?;
        let run = one(qs::lock_run(&mut *tx, run_id).await)?;
        let jobs = qi::chat_image_jobs_for_turn(&mut *tx, run_id, turn_id)
            .await
            .map_err(db)?;
        let finished = !jobs.is_empty()
            && jobs
                .iter()
                .all(|j| j.state == "done" || j.state == "failed")
            && jobs.iter().all(|j| j.followup_turn_id.is_none())
            && jobs
                .iter()
                .any(|j| j.codex_session_id.as_deref() == Some(CONTROL_PLANE_IMAGE_SESSION));
        if !finished
            || !LIVE_RUN_STATES.contains(&run.state.as_str())
            || chat.current_run_id != Some(run.id)
            || runs::spec(&run).is_ok_and(|s| is_eval_spec(&s))
        {
            return Ok(false);
        }
        let turn = one(qr::get_turn(&mut *tx, turn_id).await)?;
        if turn.trigger == TRIGGER_IMAGE_FOLLOWUP || turn.status != "done" {
            return Ok(false);
        }
        let next = one(qs::start_turn(
            &mut *tx,
            run.id,
            TRIGGER_IMAGE_FOLLOWUP,
            IMAGE_FOLLOWUP_PROMPT,
            None,
        )
        .await)?;
        qi::set_chat_image_jobs_followup(&mut *tx, Some(next.id), run.id, turn_id)
            .await
            .map_err(db)?;
        if run.state != "running" {
            one(qs::set_run_state(&mut *tx, run.id, "running", None, None).await)?;
            one(qc::set_chat_run_state(&mut *tx, chat.id, Some(run.id), "running").await)?;
            runs::recompute_agent_status(&mut tx, run.agent_id)
                .await
                .map_err(db)?;
        }
        let ended = json!({
            "state": "turn_ended",
            "turn": turn.seq,
            "exit_code": turn.exit_code,
            "image_followup": true,
        });
        qs::add_run_event(&mut *tx, run.id, "lifecycle", &ended)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(true)
    }

    async fn tool_result(&self, job: &ChatImageJob, failure_kind: Option<&str>) {
        let mut payload = json!({
            "id": job.id.to_string(),
            "tool": "image_generation",
            "is_error": failure_kind.is_some(),
        });
        if let Some(kind) = failure_kind {
            payload["failure_kind"] = json!(kind);
        }
        self.event(job.run_id, "tool_result", payload).await;
    }

    async fn image_warning(&self, run_id: Uuid, state: &str, detail: Value) {
        self.event(
            run_id,
            "lifecycle",
            json!({"state": state, "detail": detail}),
        )
        .await;
    }

    async fn event(&self, run_id: Uuid, typ: &str, payload: Value) {
        if let Err(err) = qs::add_run_event(&self.pool, run_id, typ, &payload).await {
            tracing::warn!(run = %run_id, %err, typ, "chat image run event");
        }
    }
}

/// Takes the turn's advisory lock on `conn`'s session; `false` when another
/// session holds it.
async fn try_lock_turn(conn: &mut sqlx::PgConnection, turn_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT pg_try_advisory_lock($1, hashtext(($2::uuid)::text))")
        .bind(CHAT_IMAGE_TURN_LOCK_CLASS)
        .bind(turn_id)
        .fetch_one(conn)
        .await
}

/// Appends the system notice for a failed job under its turn's reply.
async fn append_failure_notice(
    tx: &mut sqlx::PgConnection,
    chat: &ChatSession,
    job: &ChatImageJob,
    kind: &str,
    reason: &str,
) -> Result<(), AppError> {
    one(qc::append_chat_message(
        &mut *tx,
        &AppendChatMessageParams {
            session_id: chat.id,
            role: "system".into(),
            body_md: image_failure_message(kind, reason),
            harness: None,
            model: None,
            run_id: Some(job.run_id),
            run_turn_id: Some(job.turn_id),
            context_refs: json!([]),
            citations: json!([]),
            usage: None,
            persona_id: None,
        },
    )
    .await)?;
    Ok(())
}

/// Adapts a [`blob::Store`] to the runner's [`Blobs`] and
/// [`AttachmentStore`] seams.
pub struct BlobStoreAdapter(pub Arc<blob::Store>);

fn map_blob_err(err: blob::BlobError) -> AppError {
    match err {
        blob::BlobError::NotFound => AppError::NotFound,
        other => AppError::internal(other),
    }
}

impl Blobs for BlobStoreAdapter {
    fn put<'a>(
        &'a self,
        bucket: &'a str,
        key: &'a str,
        body: Vec<u8>,
        content_type: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let size = u64::try_from(body.len()).unwrap_or(u64::MAX);
            self.0
                .put(bucket, key, body.as_slice(), size, content_type)
                .await
                .map_err(map_blob_err)
        })
    }

    fn delete<'a>(&'a self, bucket: &'a str, key: &'a str) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move { self.0.delete(bucket, key).await.map_err(map_blob_err) })
    }
}

impl AttachmentStore for BlobStoreAdapter {
    fn delete<'a>(&'a self, bucket: &'a str, key: &'a str) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move { self.0.delete(bucket, key).await.map_err(map_blob_err) })
    }

    fn get<'a>(
        &'a self,
        bucket: &'a str,
        key: &'a str,
        limit: u64,
    ) -> BoxFuture<'a, Result<Vec<u8>, AppError>> {
        Box::pin(async move {
            let obj = self.0.get(bucket, key).await.map_err(map_blob_err)?;
            let mut buf = Vec::new();
            obj.body
                .take(if limit > 0 { limit } else { u64::MAX })
                .read_to_end(&mut buf)
                .await
                .map_err(AppError::internal)?;
            Ok(buf)
        })
    }
}

#[cfg(test)]
#[path = "chat_image_worker_tests.rs"]
mod tests;
