//! Image steps of workflows on the Node Link path.
//!
//! A harness-drawn image step (frozen `OPTION_IMAGE_GENERATION`) leaves its
//! pictures in the outbox; the node stages them in lease-scoped slots and
//! [`settle_node_workflow_images`] stores them as the step's workflow images
//! when the control plane settles the turn. A Gemini-engine step
//! (`OPTION_IMAGE_ENGINE`) never reaches a node: the control plane draws it
//! through [`WorkflowGemini`], which also settles the turn.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::blob;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{OPTION_IMAGE_ENGINE, OPTION_IMAGE_GENERATION, OPTION_IMAGE_MODEL};
use vesper_harness::core::TurnResult;

use super::chat::{GeneratedImage, NodeImageStore};
use super::chat_images::{
    DEFAULT_CHAT_IMAGE_TIMEOUT, GenerateFailure, IMAGE_FAIL_MODERATION, ImageMedia, MediaErrorKind,
    MediaImageReference, MediaImageRequest, classify_image_failure, clip_reason,
    generate_bounded_until, generated_image_ext, or,
};
use super::chat_references::reference_ext;
use super::execution::{db, one};
use super::node_images;
use super::prepare::MAX_CHAT_ATTACHMENT_TURN_BYTES;
use super::runner_lifecycle::{PURPOSE_WORKFLOW, short_id};
use crate::runs::attachments::{
    MAX_CHAT_ATTACHMENT_BYTES, MAX_GENERATED_IMAGE_STORAGE_BYTES, chat_attachment_key,
    generated_image_type,
};
use crate::runs::image_engine::ENGINE_GEMINI;
use crate::runs::workflow_images::{MAX_WORKFLOW_IMAGES_PER_STEP, workflow_step_input_images};
use crate::store::chat as qc;
use crate::store::models::{Run, RunTurn};
use crate::store::runner as qr;
use crate::store::runs as qs;
use crate::store::workflows::{self as qw, CreateWorkflowStepImageParams};

/// Holds the images a workflow step receives from earlier steps.
pub const WORKFLOW_IMAGE_DIR: &str = ".vesper-run/workflow-images/";

const RECORD_FAILED: &str = "Couldn't record this step's images.";
const STORAGE_FULL: &str = "Your generated image storage is full: delete some images from the Library, then run this again.";
const NO_IMAGE: &str = "The step finished without producing an image.";

/// A step failure shown as the run's outcome: its text is the message.
type Failure = String;

/// Whether the control plane draws this run's image step itself: a workflow
/// run frozen with the Gemini image engine.
#[must_use]
pub fn is_gemini_image_step(run: &Run) -> bool {
    run.purpose == PURPOSE_WORKFLOW
        && crate::runs::spec(run)
            .is_ok_and(|spec| spec.option(OPTION_IMAGE_ENGINE) == ENGINE_GEMINI)
}

/// The turn a node just ran, as [`settle_node_workflow_images`] needs it.
pub struct NodeWorkflowTurn<'a> {
    pub run: &'a Run,
    pub turn_id: Uuid,
    /// The node reported an error or a non-zero exit.
    pub failed: bool,
    pub final_text: &'a str,
    pub error: &'a str,
}

/// Stores what a workflow image step's node staged as the step's images and
/// returns why the step failed, if it did; the caller then ends the run
/// `failed` with that message. A harness that failed for another reason is
/// `None`, and its own failure is reported the usual way. Every other turn's
/// staged slots are deleted unread.
pub async fn settle_node_workflow_images(
    pool: &PgPool,
    store: NodeImageStore<'_>,
    t: NodeWorkflowTurn<'_>,
) -> Option<String> {
    let run = t.run;
    let generates = run.purpose == PURPOSE_WORKFLOW
        && crate::runs::spec(run).is_ok_and(|spec| spec.option(OPTION_IMAGE_GENERATION) == "true");
    if !generates {
        node_images::clear_slots(store.blobs, run.id, t.turn_id).await;
        return None;
    }
    finish_image_step(pool, store, &t).await.err()
}

async fn finish_image_step(
    pool: &PgPool,
    store: NodeImageStore<'_>,
    t: &NodeWorkflowTurn<'_>,
) -> Result<(), Failure> {
    let run = t.run;
    let clear = || node_images::clear_slots(store.blobs, run.id, t.turn_id);
    match qs::get_run(pool, run.id, run.workspace_id).await {
        Ok(Some(cur)) if cur.state == "running" => {}
        // Stopped, or re-run by a reviewer: this attempt's images don't
        // count.
        _ => {
            clear().await;
            return Ok(());
        }
    }
    let step = match one(qw::workflow_step_for_agent_run(pool, Some(run.id)).await) {
        Ok(s) => s,
        Err(err) => {
            tracing::warn!(run = %run.id, %err, "workflow image step");
            clear().await;
            return Err(RECORD_FAILED.into());
        }
    };
    // A refusal can arrive as an error, as the reply, or in what it
    // submitted.
    let refused = || -> Option<String> {
        let check = TurnResult {
            error: t.error.to_owned(),
            final_text: if t.final_text.is_empty() {
                step.output.clone()
            } else {
                t.final_text.to_owned()
            },
            ..TurnResult::default()
        };
        // The node redacted its output before sending it.
        let (moderated, detail) = classify_image_failure(&check, &Default::default());
        moderated.then(|| clip_reason(&format!("The image was rejected by moderation: {detail}")))
    };
    if t.failed {
        clear().await;
        return refused().map_or(Ok(()), Err);
    }
    let wf = match one(qw::workflow_run_for_agent_run(pool, Some(run.id)).await) {
        Ok(w) => w,
        Err(err) => {
            tracing::warn!(run = %run.id, %err, "workflow image step");
            clear().await;
            return Err(RECORD_FAILED.into());
        }
    };
    let collected = node_images::collect_report(
        pool,
        store.blobs,
        store.bucket,
        run.id,
        t.turn_id,
        (wf.workspace_id, wf.user_id),
    )
    .await;
    let mut stored = collected.images;
    if stored.len() > MAX_WORKFLOW_IMAGES_PER_STEP {
        let found = stored.len();
        let extra = stored.split_off(MAX_WORKFLOW_IMAGES_PER_STEP);
        node_images::discard(store.blobs, store.bucket, &extra).await;
        let event =
            json!({"state": "workflow_images_limited", "kept": stored.len(), "found": found});
        if let Err(err) = qs::add_run_event(pool, run.id, "lifecycle", &event).await {
            tracing::warn!(run = %run.id, %err, "record limited workflow images");
        }
    }
    if stored.is_empty() {
        if collected.quota_hit {
            return Err(STORAGE_FULL.into());
        }
        return Err(refused().unwrap_or_else(|| NO_IMAGE.into()));
    }
    let (bound, r) = bind_workflow_images(pool, run.id, &stored, None).await;
    if !bound {
        node_images::discard(store.blobs, store.bucket, &stored).await;
    }
    if let Err(err) = r {
        tracing::warn!(run = %run.id, %err, "record workflow images");
        return Err(RECORD_FAILED.into());
    }
    Ok(())
}

/// Records stored images against the run's step, if it is still running, in
/// one transaction. The step's output becomes `note` when set, else
/// "Generated an image." if it reported nothing. Returns whether the images
/// were bound (set before the output is written) and how the transaction
/// ended.
async fn bind_workflow_images(
    pool: &PgPool,
    run_id: Uuid,
    stored: &[GeneratedImage],
    note: Option<&str>,
) -> (bool, Result<(), AppError>) {
    let mut bound = false;
    let r = async {
        let mut tx = pool.begin().await.map_err(db)?;
        let cur = one(qw::workflow_step_for_agent_run(&mut *tx, Some(run_id)).await)?;
        if cur.state != "running" {
            return tx.commit().await.map_err(db);
        }
        for im in stored {
            let p = CreateWorkflowStepImageParams {
                step_id: cur.id,
                run_id: cur.run_id,
                filename: im.name.clone(),
                content_type: im.content_type.clone(),
                size_bytes: im.size,
                blob_key: im.key.clone(),
            };
            qw::create_workflow_step_image(&mut *tx, &p)
                .await
                .map_err(db)?;
        }
        bound = true;
        match note {
            Some(note) => {
                qw::set_workflow_step_output(&mut *tx, cur.id, note, "")
                    .await
                    .map_err(db)?;
            }
            // The image is the result, so a step that forgot to report
            // still counts.
            None if cur.output.is_empty() => {
                qw::set_workflow_step_output(&mut *tx, cur.id, "Generated an image.", "")
                    .await
                    .map_err(db)?;
            }
            None => {}
        }
        tx.commit().await.map_err(db)
    }
    .await;
    (bound, r)
}

/// Draws a workflow image step with the Gemini API on the control plane and
/// settles its turn: no node, no workspace.
pub struct WorkflowGemini {
    pool: PgPool,
    /// `None` fails the step as "Gemini API isn't configured on this runner."
    media: Option<Arc<dyn ImageMedia>>,
    blobs: Arc<blob::Store>,
    bucket: String,
    timeout: Duration,
}

impl WorkflowGemini {
    #[must_use]
    pub fn new(
        pool: PgPool,
        media: Option<Arc<dyn ImageMedia>>,
        blobs: Arc<blob::Store>,
        bucket: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            media,
            blobs,
            bucket: bucket.into(),
            timeout: DEFAULT_CHAT_IMAGE_TIMEOUT,
        }
    }

    /// Bounds the provider call.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Runs the step of the claimed `turn` and settles it: the run ends
    /// `failed` with the reason, or goes on (next turn, else `completed`).
    /// A cancelled `cancel` (shutdown) leaves the turn for the claim sweep to
    /// run again.
    pub async fn run(&self, cancel: &CancellationToken, run: &Run, turn: &RunTurn) {
        match self.draw(cancel, run, turn).await {
            Ok(note) => self.settle(run, turn, Ok(&note)).await,
            Err(None) => {}
            Err(Some(reason)) => self.settle(run, turn, Err(&reason)).await,
        }
    }

    /// The step's output note; `Err(None)` when shutting down.
    async fn draw(
        &self,
        cancel: &CancellationToken,
        run: &Run,
        turn: &RunTurn,
    ) -> Result<String, Option<Failure>> {
        let fail = |m: &str| Some(m.to_owned());
        let spec = crate::runs::spec(run).map_err(|_| fail(RECORD_FAILED))?;
        let references = self.input_references(run).await.map_err(Some)?;
        let Some(media) = &self.media else {
            return Err(fail("Gemini API isn't configured on this runner."));
        };
        let generator = media
            .resolve_image(run.workspace_id, ENGINE_GEMINI)
            .await
            .map_err(|e| Some(clip_reason(or(&e.message, "Gemini API isn't configured."))))?;

        let call_id = format!("gemini-workflow-{}-{}", short_id(run.id), turn.seq);
        self.event(
            run.id,
            "tool_call",
            json!({"id": call_id, "tool": "image_generation", "input": {}}),
        )
        .await;
        let req = MediaImageRequest {
            prompt: turn.input_message.clone(),
            references,
            model: spec.option(OPTION_IMAGE_MODEL).to_string(),
        };
        let img = match generate_bounded_until(cancel, &*generator, req, self.timeout).await {
            Ok(img) => img,
            // Shutting down: the claim sweep runs this turn again.
            Err(GenerateFailure::Cancelled) => return Err(None),
            Err(f) => {
                let mut payload =
                    json!({"id": call_id, "tool": "image_generation", "is_error": true});
                if let GenerateFailure::Failed(e) = &f
                    && e.kind == MediaErrorKind::Filtered
                {
                    payload["failure_kind"] = json!(IMAGE_FAIL_MODERATION);
                    self.event(run.id, "tool_result", payload).await;
                    return Err(Some(clip_reason(&format!(
                        "The image was rejected by moderation: {}",
                        or(&e.message, "blocked by safety filter")
                    ))));
                }
                self.event(run.id, "tool_result", payload).await;
                return Err(Some(match f {
                    GenerateFailure::Failed(e) => {
                        clip_reason(or(&e.message, "Gemini API couldn't generate the image."))
                    }
                    _ => "Gemini API timed out generating the image.".into(),
                }));
            }
        };
        self.event(
            run.id,
            "tool_result",
            json!({"id": call_id, "tool": "image_generation", "is_error": false}),
        )
        .await;

        let Some(ct) = generated_image_type(&img.data) else {
            return Err(fail("Gemini API returned an unsupported image format."));
        };
        let wf = match one(qw::workflow_run_for_agent_run(&self.pool, Some(run.id)).await) {
            Ok(w) => w,
            Err(err) => {
                tracing::warn!(run = %run.id, %err, "workflow gemini image step");
                return Err(fail(RECORD_FAILED));
            }
        };
        let used =
            match qc::chat_generated_image_bytes(&self.pool, wf.workspace_id, wf.user_id).await {
                Ok(n) => n.unwrap_or(0),
                Err(err) => {
                    tracing::warn!(run = %run.id, %err, "generated image usage");
                    return Err(fail(RECORD_FAILED));
                }
            };
        let size = img.data.len() as i64;
        if used + size > MAX_GENERATED_IMAGE_STORAGE_BYTES {
            return Err(fail(STORAGE_FULL));
        }
        let ext = generated_image_ext(&img, ct);
        let name = format!("gemini-{}{ext}", short_id(run.id));
        let key = chat_attachment_key(wf.workspace_id, wf.user_id);
        let note = if img.model.is_empty() {
            "Generated an image with Gemini API.".to_string()
        } else {
            format!("Generated an image with Gemini API ({}).", img.model)
        };
        if let Err(err) = self
            .blobs
            .put(&self.bucket, &key, img.data.as_slice(), size as u64, ct)
            .await
        {
            tracing::warn!(run = %run.id, %err, "store workflow gemini image");
            return Err(fail("Couldn't store the generated image."));
        }
        let stored = [GeneratedImage {
            outbox: name.clone(),
            name,
            content_type: ct.to_string(),
            key,
            size,
        }];
        let (bound, r) = bind_workflow_images(&self.pool, run.id, &stored, Some(&note)).await;
        if !bound {
            node_images::discard(&self.blobs, &self.bucket, &stored).await;
        }
        if let Err(err) = r {
            if cancel.is_cancelled() {
                return Err(None);
            }
            tracing::warn!(run = %run.id, %err, "record workflow gemini image");
            return Err(fail(RECORD_FAILED));
        }
        Ok(note)
    }

    /// The images earlier steps made, as inline references. An `Err` ends the
    /// step: one asked to judge an image must not carry on without seeing it.
    async fn input_references(&self, run: &Run) -> Result<Vec<MediaImageReference>, Failure> {
        let images = async {
            let mut conn = self.pool.acquire().await.map_err(db)?;
            workflow_step_input_images(&mut conn, run.id).await
        }
        .await;
        let images = images.map_err(|err| {
            tracing::warn!(run = %run.id, %err, "workflow input images");
            "Couldn't load the images from earlier steps.".to_owned()
        })?;
        let mut total: i64 = 0;
        let mut refs = Vec::with_capacity(images.len());
        for im in &images {
            let data = match read_blob(&self.blobs, &self.bucket, &im.blob_key).await {
                Some(b) if !b.is_empty() => b,
                _ => {
                    tracing::warn!(run = %run.id, image = %im.id, "read workflow image");
                    return Err("Couldn't load the images from earlier steps.".into());
                }
            };
            total += data.len() as i64;
            if total > MAX_CHAT_ATTACHMENT_TURN_BYTES {
                return Err("The images from earlier steps are too large to attach.".into());
            }
            if reference_ext(&im.content_type).is_empty() {
                return Err("An image from an earlier step has an unsupported type.".into());
            }
            refs.push(MediaImageReference {
                role: String::new(),
                data,
                content_type: im.content_type.clone(),
            });
        }
        Ok(refs)
    }

    /// Ends the turn and moves the run on, as the control plane settles a
    /// node's workflow turn: failed with the reason, else the next turn or
    /// `completed`.
    async fn settle(&self, run: &Run, turn: &RunTurn, result: Result<&str, &str>) {
        let code = i32::from(result.is_err());
        let usage = serde_json::to_value(vesper_harness::core::Usage::default())
            .unwrap_or_else(|_| json!({}));
        if let Err(err) = qr::finish_turn(&self.pool, turn.id, Some(code), None, &usage).await {
            // The turn stays claimed; the sweep runs it again.
            tracing::error!(run = %run.id, %err, "finish gemini workflow turn");
            return;
        }
        self.event(
            run.id,
            "lifecycle",
            json!({"state": "turn_ended", "turn": turn.seq, "exit_code": code}),
        )
        .await;
        // A stopped run stays stopped.
        if !matches!(
            qs::get_run(&self.pool, run.id, run.workspace_id).await,
            Ok(Some(cur)) if cur.state == "running"
        ) {
            return;
        }
        let state = match result {
            Err(reason) => {
                self.event(
                    run.id,
                    "lifecycle",
                    json!({"state": "failed", "reason": reason}),
                )
                .await;
                qs::set_run_state(&self.pool, run.id, "failed", None, Some(reason)).await
            }
            Ok(note) => match qr::has_pending_turn(&self.pool, run.id).await {
                Ok(true) => qs::set_run_state(&self.pool, run.id, "running", None, None).await,
                _ => qs::set_run_state(&self.pool, run.id, "completed", None, Some(note)).await,
            },
        };
        if let Err(err) = state {
            tracing::error!(run = %run.id, %err, "settle gemini workflow run");
        }
    }

    async fn event(&self, run: Uuid, typ: &str, payload: serde_json::Value) {
        if let Err(err) = qs::add_run_event(&self.pool, run, typ, &payload).await {
            tracing::warn!(%run, %err, "record workflow image event");
        }
    }
}

/// An attachment's bytes (at most one image), or `None` when unreadable.
async fn read_blob(blobs: &blob::Store, bucket: &str, key: &str) -> Option<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let obj = blobs.get(bucket, key).await.ok()?;
    let mut buf = Vec::new();
    obj.body
        .take(MAX_CHAT_ATTACHMENT_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .await
        .ok()?;
    Some(buf)
}

#[cfg(test)]
#[path = "workflow_images_tests.rs"]
mod tests;
