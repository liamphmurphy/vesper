//! Image steps of workflows. Port of
//! `server/internal/runner/workflow_images.go`: the images a step receives
//! from earlier steps, storing what an image step left in its outbox, and
//! running a Gemini API image step in-process.
//!
//! The Gemini API is reached through the [`ImageMedia`](super::chat_images::ImageMedia)
//! stand-in on [`Runner::media`]; without one a Gemini step fails with
//! "Gemini API isn't configured on this runner.", as in Go when
//! `Runner.Media` is nil.

use std::collections::HashMap;

use serde_json::json;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{OPTION_IMAGE_GENERATION, OPTION_IMAGE_MODEL, caps_of};
use vesper_harness::core::{ImageAttachment, InlineImage, TurnResult, Usage};

use super::chat::GeneratedImage;
use super::chat_images::{
    GenerateFailure, IMAGE_FAIL_MODERATION, MediaErrorKind, MediaImageReference, MediaImageRequest,
    classify_image_failure, clip_reason, generate_bounded, generated_image_ext, or,
};
use super::chat_references::reference_ext;
use super::execution::{Ctx, db, one};
use super::outbox::collect_antigravity_images;
use super::prepare::MAX_CHAT_ATTACHMENT_TURN_BYTES;
use super::runner_lifecycle::{RunCtx, Runner, short_id};
use super::runner_start::ws_id;
use crate::runs::VERB_RUN_FAILED;
use crate::runs::attachments::{
    MAX_GENERATED_IMAGE_STORAGE_BYTES, chat_attachment_key, chat_attachment_name,
    generated_image_type,
};
use crate::runs::image_engine::ENGINE_GEMINI;
use crate::runs::workflow_images::{MAX_WORKFLOW_IMAGES_PER_STEP, workflow_step_input_images};
use crate::store::chat as qc;
use crate::store::models::RunTurn;
use crate::store::runner as qr;
use crate::store::runs as qs;
use crate::store::workflows::{self as qw, CreateWorkflowStepImageParams};

/// Holds the images a workflow step receives from earlier steps.
pub const WORKFLOW_IMAGE_DIR: &str = ".vesper-run/workflow-images/";

/// A step failure shown as the run's outcome (Go's non-empty `failure`
/// string): its text is the message.
fn failure(msg: impl Into<String>) -> AppError {
    AppError::internal(msg.into())
}

const RECORD_FAILED: &str = "Couldn't record this step's images.";
const STORAGE_FULL: &str = "Your generated image storage is full: delete some images from the Library, then run this again.";
const NO_STORAGE: &str = "Generated images can't be stored: no attachment storage is configured.";

impl Runner {
    /// Prepares a workflow step's workspace: the images from earlier steps,
    /// as real image inputs, and the outbox of a step that makes them. An
    /// `Err` ends the step with its message: one asked to judge an image
    /// must not carry on without seeing it.
    pub async fn workflow_turn_images(
        &self,
        _ctx: &Ctx,
        c: &RunCtx,
    ) -> Result<(HashMap<String, Vec<u8>>, Vec<ImageAttachment>), AppError> {
        let mut files = HashMap::new();
        if c.spec.option(OPTION_IMAGE_GENERATION) == "true" {
            // The directory the step may write to; dot files are never
            // harvested.
            files.insert(".vesper-run/outbox/.keep".to_string(), Vec::new());
        }
        let images = async {
            let mut conn = self.pool.acquire().await.map_err(db)?;
            workflow_step_input_images(&mut conn, c.run.id).await
        }
        .await;
        let images = match images {
            Ok(i) => i,
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "workflow input images");
                return Err(failure("Couldn't load the images from earlier steps."));
            }
        };
        if !images.is_empty() && self.attachments.is_none() {
            return Err(failure(
                "Couldn't load the images from earlier steps: no attachment storage is configured.",
            ));
        }
        let mut attachments = Vec::new();
        let mut total: i64 = 0;
        for (i, im) in images.iter().enumerate() {
            let body = match self.read_attachment(&im.blob_key).await {
                Ok(b) if !b.is_empty() => b,
                r => {
                    let err = r.err().map(|e| e.to_string()).unwrap_or_default();
                    tracing::warn!(run = %c.run.id, image = %im.id, err, "read workflow image");
                    return Err(failure("Couldn't load the images from earlier steps."));
                }
            };
            total += body.len() as i64;
            if total > MAX_CHAT_ATTACHMENT_TURN_BYTES {
                return Err(failure(
                    "The images from earlier steps are too large to attach.",
                ));
            }
            let ext = reference_ext(&im.content_type);
            if ext.is_empty() {
                return Err(failure(
                    "An image from an earlier step has an unsupported type.",
                ));
            }
            let p = format!("{WORKFLOW_IMAGE_DIR}{}{ext}", i + 1);
            files.insert(p.clone(), body.clone());
            attachments.push(ImageAttachment::with_inline(
                p,
                InlineImage {
                    media_type: im.content_type.clone(),
                    data: body,
                },
            ));
        }
        Ok((files, attachments))
    }

    /// Stores what an image step left in its outbox. An `Err` is why the
    /// step failed; when the harness itself failed for another reason it is
    /// `Ok`, and the usual handling reports that.
    pub async fn finish_workflow_image_step(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        res: &TurnResult,
        code: i32,
        wait_err: Option<&str>,
        sensitive: &HashMap<String, String>,
    ) -> Result<(), AppError> {
        match qs::get_run(&self.pool, c.run.id, c.run.workspace_id).await {
            Ok(Some(run)) if run.state == "running" => {}
            // Stopped, or re-run by a reviewer: this attempt's images don't
            // count.
            _ => return Ok(()),
        }
        let step = match one(qw::workflow_step_for_agent_run(&self.pool, Some(c.run.id)).await) {
            Ok(s) => s,
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "workflow image step");
                return Err(failure(RECORD_FAILED));
            }
        };
        // A refusal can arrive as an error, as the reply, or in what it
        // submitted.
        let refused = || -> Option<String> {
            let mut check = res.clone();
            if check.final_text.is_empty() {
                check.final_text = step.output.clone();
            }
            let (moderated, detail) = classify_image_failure(&check, sensitive);
            moderated
                .then(|| clip_reason(&format!("The image was rejected by moderation: {detail}")))
        };
        if wait_err.is_some() || code != 0 || res.is_error || res.usage_limited {
            return refused().map_or(Ok(()), |r| Err(failure(r)));
        }
        let Some(blobs) = self
            .blobs
            .as_ref()
            .filter(|_| !self.cfg.attachment_bucket.is_empty())
        else {
            return Err(failure(NO_STORAGE));
        };
        let wf = match one(qw::workflow_run_for_agent_run(&self.pool, Some(c.run.id)).await) {
            Ok(w) => w,
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "workflow image step");
                return Err(failure(RECORD_FAILED));
            }
        };
        let mut used =
            match qc::chat_generated_image_bytes(&self.pool, wf.workspace_id, wf.user_id).await {
                Ok(n) => n.unwrap_or(0),
                Err(err) => {
                    tracing::warn!(run = %c.run.id, %err, "generated image usage");
                    return Err(failure(RECORD_FAILED));
                }
            };
        if caps_of(&c.spec.harness).collects_generated_images && !res.session_id.is_empty() {
            // Antigravity's generator saves into its own folder; copy what it
            // made.
            if let Err(err) = collect_antigravity_images(
                &ctx.cancel,
                &*self.backend,
                &ws_id(&c.run),
                &res.session_id,
                &res.images,
            )
            .await
            {
                tracing::warn!(run = %c.run.id, %err, "collect generated images");
            }
        }
        let files = match self.backend.read_outbox(&ctx.cancel, &ws_id(&c.run)).await {
            Ok((f, _)) => f,
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "read workflow outbox");
                return Err(failure("Couldn't read the generated image."));
            }
        };
        let found = files.len();
        let mut stored: Vec<GeneratedImage> = Vec::new();
        let mut quota = false;
        for f in files {
            if stored.len() == MAX_WORKFLOW_IMAGES_PER_STEP {
                self.event(
                    ctx,
                    c.run.id,
                    "lifecycle",
                    json!({"state": "workflow_images_limited", "kept": stored.len(), "found": found}),
                )
                .await;
                break;
            }
            let name = chat_attachment_name(&f.name);
            let Some(ct) = generated_image_type(&f.data) else {
                continue;
            };
            if name.is_empty() || f.data.is_empty() {
                continue;
            }
            let size = f.data.len() as i64;
            if used + size > MAX_GENERATED_IMAGE_STORAGE_BYTES {
                quota = true;
                continue;
            }
            let key = chat_attachment_key(wf.workspace_id, wf.user_id);
            if let Err(err) = blobs
                .put(&self.cfg.attachment_bucket, &key, f.data, ct)
                .await
            {
                tracing::warn!(run = %c.run.id, %err, "store workflow image");
                self.drop_image_blobs(&stored).await;
                return Err(failure("Couldn't store the generated image."));
            }
            used += size;
            stored.push(GeneratedImage {
                outbox: f.name,
                name,
                content_type: ct.to_string(),
                key,
                size,
            });
        }
        if stored.is_empty() {
            if quota {
                return Err(failure(STORAGE_FULL));
            }
            if let Some(reason) = refused() {
                return Err(failure(reason));
            }
            return Err(failure("The step finished without producing an image."));
        }
        let (bound, r) = self.bind_workflow_images(c, &stored, None).await;
        if !bound {
            self.drop_image_blobs(&stored).await;
        }
        if let Err(err) = r {
            tracing::warn!(run = %c.run.id, %err, "record workflow images");
            return Err(failure(RECORD_FAILED));
        }
        Ok(())
    }

    /// Records stored images against the run's step, if it is still
    /// running, in one transaction (the closure of Go's `pgx.BeginFunc`).
    /// The step's output becomes `note` when set, else "Generated an
    /// image." if it reported nothing. Returns whether the images were
    /// bound (set before the output is written, as in Go) and how the
    /// transaction ended.
    async fn bind_workflow_images(
        &self,
        c: &RunCtx,
        stored: &[GeneratedImage],
        note: Option<&str>,
    ) -> (bool, Result<(), AppError>) {
        let mut bound = false;
        let r = async {
            let mut tx = self.pool.begin().await.map_err(db)?;
            let cur = one(qw::workflow_step_for_agent_run(&mut *tx, Some(c.run.id)).await)?;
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

    /// Executes a workflow image step directly against the workspace's
    /// Gemini media provider without spawning a CLI harness.
    pub async fn run_workflow_gemini_image_step(&self, ctx: &Ctx, c: &RunCtx, turn: &RunTurn) {
        let fail = |msg: String| async move {
            self.finish_gemini_workflow_turn(ctx, c, turn, 1).await;
            self.end(ctx, c, "failed", &msg, VERB_RUN_FAILED).await;
        };

        let input_images: Vec<InlineImage> = match self.workflow_turn_images(ctx, c).await {
            Ok((_, attachments)) => attachments.into_iter().filter_map(|a| a.inline).collect(),
            Err(f) => return fail(f.to_string()).await,
        };
        let Some(media) = &self.media else {
            return fail("Gemini API isn't configured on this runner.".into()).await;
        };
        let Some(blobs) = self
            .blobs
            .as_ref()
            .filter(|_| !self.cfg.attachment_bucket.is_empty())
        else {
            return fail(NO_STORAGE.into()).await;
        };
        let generator = match media.resolve_image(c.run.workspace_id, ENGINE_GEMINI).await {
            Ok(g) => g,
            Err(e) => {
                return fail(clip_reason(or(&e.message, "Gemini API isn't configured."))).await;
            }
        };

        let call_id = format!("gemini-workflow-{}-{}", short_id(c.run.id), turn.seq);
        self.event(
            ctx,
            c.run.id,
            "tool_call",
            json!({"id": call_id, "tool": "image_generation", "input": {}}),
        )
        .await;

        let refs = input_images
            .into_iter()
            .map(|im| MediaImageReference {
                role: String::new(),
                data: im.data,
                content_type: im.media_type,
            })
            .collect();
        let req = MediaImageRequest {
            prompt: turn.input_message.clone(),
            references: refs,
            model: c.spec.option(OPTION_IMAGE_MODEL).to_string(),
        };
        let fin = ctx.without_cancel();
        let img = match generate_bounded(ctx, &*generator, req, self.chat_image_timeout()).await {
            Ok(img) => img,
            // Shutting down: recover re-runs this turn.
            Err(GenerateFailure::Cancelled) => return,
            Err(f) => {
                let mut payload =
                    json!({"id": call_id, "tool": "image_generation", "is_error": true});
                if let GenerateFailure::Failed(e) = &f
                    && e.kind == MediaErrorKind::Filtered
                {
                    payload["failure_kind"] = json!(IMAGE_FAIL_MODERATION);
                    self.event(&fin, c.run.id, "tool_result", payload).await;
                    let msg = format!(
                        "The image was rejected by moderation: {}",
                        or(&e.message, "blocked by safety filter")
                    );
                    return fail(clip_reason(&msg)).await;
                }
                self.event(&fin, c.run.id, "tool_result", payload).await;
                return match f {
                    GenerateFailure::Failed(e) => {
                        fail(clip_reason(or(
                            &e.message,
                            "Gemini API couldn't generate the image.",
                        )))
                        .await
                    }
                    _ => fail("Gemini API timed out generating the image.".into()).await,
                };
            }
        };
        self.event(
            ctx,
            c.run.id,
            "tool_result",
            json!({"id": call_id, "tool": "image_generation", "is_error": false}),
        )
        .await;

        let Some(ct) = generated_image_type(&img.data) else {
            return fail("Gemini API returned an unsupported image format.".into()).await;
        };
        let wf = match one(qw::workflow_run_for_agent_run(&self.pool, Some(c.run.id)).await) {
            Ok(w) => w,
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "workflow gemini image step");
                return fail(RECORD_FAILED.into()).await;
            }
        };
        let used =
            match qc::chat_generated_image_bytes(&self.pool, wf.workspace_id, wf.user_id).await {
                Ok(n) => n.unwrap_or(0),
                Err(err) => {
                    tracing::warn!(run = %c.run.id, %err, "generated image usage");
                    return fail(RECORD_FAILED.into()).await;
                }
            };
        let size = img.data.len() as i64;
        if used + size > MAX_GENERATED_IMAGE_STORAGE_BYTES {
            return fail(STORAGE_FULL.into()).await;
        }
        let ext = generated_image_ext(&img, ct);
        let name = format!("gemini-{}{ext}", short_id(c.run.id));
        let key = chat_attachment_key(wf.workspace_id, wf.user_id);
        if let Err(err) = blobs
            .put(&self.cfg.attachment_bucket, &key, img.data, ct)
            .await
        {
            tracing::warn!(run = %c.run.id, %err, "store workflow gemini image");
            return fail("Couldn't store the generated image.".into()).await;
        }
        let stored = vec![GeneratedImage {
            outbox: name.clone(),
            name,
            content_type: ct.to_string(),
            key,
            size,
        }];
        let note = if img.model.is_empty() {
            "Generated an image with Gemini API.".to_string()
        } else {
            format!("Generated an image with Gemini API ({}).", img.model)
        };
        let (bound, r) = self.bind_workflow_images(c, &stored, Some(&note)).await;
        if !bound {
            self.drop_image_blobs(&stored).await;
        }
        if let Err(err) = r {
            if ctx.is_cancelled() {
                return;
            }
            tracing::warn!(run = %c.run.id, %err, "record workflow gemini image");
            return fail(RECORD_FAILED.into()).await;
        }
        self.finish_gemini_workflow_turn(ctx, c, turn, 0).await;
        let res = TurnResult {
            final_text: note,
            ..TurnResult::default()
        };
        self.after_turn(ctx, c.run.id, &res, "", 0, None).await;
    }

    /// Finishes a Gemini workflow step's turn with `code` (Go's
    /// `finishTurn` closure).
    async fn finish_gemini_workflow_turn(&self, ctx: &Ctx, c: &RunCtx, turn: &RunTurn, code: i32) {
        let usage = serde_json::to_value(Usage::default()).unwrap_or_else(|_| json!({}));
        if let Err(err) = qr::finish_turn(&self.pool, turn.id, Some(code), None, &usage).await {
            tracing::warn!(run = %c.run.id, %err, "finish gemini workflow turn");
        }
        self.event(
            &ctx.without_cancel(),
            c.run.id,
            "lifecycle",
            json!({"state": "turn_ended", "turn": turn.seq, "exit_code": code}),
        )
        .await;
    }
}

#[cfg(test)]
#[path = "workflow_images_tests.rs"]
mod tests;
