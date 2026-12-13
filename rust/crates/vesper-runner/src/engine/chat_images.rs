//! Images a chat turn generates. Port of
//! `server/internal/runner/chat_images.go`: the generate_image jobs a
//! non-Codex chat turn queued, each run as a one-shot step on its image
//! engine (Codex or Antigravity, through the turn's backend), or in-process
//! with the Gemini API; and the image_followup turn's context. Harvesting a
//! turn's images and dropping their blobs (`harvestChatImages`,
//! `dropImageBlobs`) live in `chat.rs` beside `finish_chat_turn`.
//!
//! The Gemini API is Go's `media.Service`, not ported yet: it is reached
//! through the [`ImageMedia`] stand-in on [`Runner::media`]. Without one a
//! Gemini job fails with "Gemini API isn't configured on this runner", as in
//! Go when `Runner.Media` is nil.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use regex::Regex;
use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{
    HARNESS_ANTIGRAVITY, HARNESS_CODEX, Mode, OPTION_IMAGE_GENERATION, Resolved, caps_of,
};
use vesper_harness::core::{ImageAttachment, Turn, TurnResult, Usage, Workspace};
use vesper_harness::gocompat::go_quote;
use vesper_harness::registry::for_configured;
use vesper_harness::session::StrCallback;

use super::backend::{ExecSpec, Process};
use super::chat_references::{
    ChatReferences, REFERENCE_ROLES, image_step_reference_prompt, load_chat_references_from,
    reference_ext,
};
use super::execution::{Ctx, db};
use super::outbox::{collect_antigravity_images, collect_generated_images};
use super::prepare::{ContextFile, MAX_CHAT_ATTACHMENT_TURN_BYTES, sensitive_values, turn_wrapper};
use super::runner::usd_micros;
use super::runner_lifecycle::{AttachmentStore, RunCtx, Runner, TOKEN_ENV, redact};
use super::runner_start::{child_dir, has_secret, ws_id};
use crate::runs::attachments::{
    chat_attachment_disk_name, chat_attachment_name, generated_image_type,
};
use crate::runs::image_engine::ENGINE_GEMINI;
use crate::store::chat_image_jobs::{
    self as qi, ChatImageJobsForFollowupRow, FinishChatImageJobParams,
};
use crate::store::models::{ChatImageJob, RunTurn};
use crate::store::runs::{self as qs, AddRunUsageParams};

/// Bounds one image step (Codex or Antigravity).
pub const DEFAULT_CHAT_IMAGE_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Wraps a job's prompt for the one-shot image step: this, then any
/// reference images' note, then "Request: " and the prompt.
pub const IMAGE_STEP_PROMPT: &str = "Generate exactly one image for this request with your image generation tool (or the image-generator subagent if available), then stop: Vesper collects it from where your tool saved it. Don't copy it or do anything else. ";

/// The step's AGENTS.md: a stand-in for the chat persona's instructions,
/// which are meant for the chat's own model.
pub const IMAGE_STEP_INSTRUCTIONS: &str = "This is a one-shot image step inside a chat. Make the one image the request asks for with your image generation tool and stop. Vesper collects the image from where your tool saved it, so don't copy or move it. Don't modify any file, don't run other commands, and don't call Vesper tools.
Reference images may be attached to the request (files in .vesper-run/references/); the request says whom each shows. Use them as the likeness of those people wherever the image shows them, and don't copy them into the outbox.
";

/// An image produced in-process by a direct media provider (such as the
/// Gemini API) rather than written into a harness workspace outbox.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DirectChatImage {
    pub name: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

/// What a turn's image jobs did, for `finish_chat_turn`: whether any ran (so
/// the outbox is harvested) and any images produced directly in-process.
/// What each job made or why it failed is on its chat_image_jobs row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatImages {
    pub ran: bool,
    pub direct: Vec<DirectChatImage>,
}

/// An image job refused by moderation (`chat_image_jobs.failure_kind`).
pub const IMAGE_FAIL_MODERATION: &str = "moderation";
/// An image job that failed for any other reason.
pub const IMAGE_FAIL_ERROR: &str = "error";

/// The reason when the runner can't list the outbox, so it can't tell
/// whether the step made anything.
pub const IMAGE_OUTBOX_UNREADABLE: &str = "couldn't read the workspace outbox";

/// Bounds a failure reason shown to the person and the assistant.
pub const MAX_IMAGE_REASON_RUNES: usize = 300;

/// Matches what Codex says (as an error or as its reply) when an image
/// request was refused by moderation or a safety policy.
static MODERATION_REFUSAL: LazyLock<Regex> = LazyLock::new(|| {
    // The pattern is a constant, so compiling it cannot fail.
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    Regex::new(r"(?i)\bmoderat|content[ _-]?polic|safety[ _-]?(system|polic|guideline|filter|reason|rule)|polic(y|ies)[ _-]violation|violat\w*\s+([\w'’]+\s+){0,3}(polic|guideline|rule|terms)|against\s+([\w'’]+\s+){0,3}(polic|guideline|rule)|\brefus|can(no|'|’)t (help with|assist with|create|generate|make) (that|this)")
        .expect("valid regex")
});

/// Whether a failed or empty step was a moderation refusal, with a short,
/// single-line detail from what the engine said (secrets redacted,
/// clipped). Its error is checked before its reply.
pub fn classify_image_failure(
    res: &TurnResult,
    sensitive: &HashMap<String, String>,
) -> (bool, String) {
    for s in [&res.error, &res.final_text] {
        if MODERATION_REFUSAL.is_match(s) {
            return (true, clip_reason(&redact(s, sensitive)));
        }
    }
    (false, String::new())
}

/// Names an image engine for the person.
pub fn engine_label(engine: &str) -> &'static str {
    match engine {
        HARNESS_ANTIGRAVITY => "Antigravity",
        ENGINE_GEMINI => "Gemini API",
        _ => "Codex",
    }
}

/// The engine a job runs on; rows from before engines existed have none.
pub fn image_engine(job: &ChatImageJob) -> &str {
    match job.harness.as_str() {
        HARNESS_ANTIGRAVITY | ENGINE_GEMINI => &job.harness,
        _ => HARNESS_CODEX,
    }
}

/// Makes `s` one line of at most [`MAX_IMAGE_REASON_RUNES`] characters.
pub fn clip_reason(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > MAX_IMAGE_REASON_RUNES {
        let cut: String = s.chars().take(MAX_IMAGE_REASON_RUNES - 1).collect();
        return format!("{}…", cut.trim());
    }
    s
}

/// The system message the person sees for a failed job.
pub fn image_failure_message(kind: &str, reason: &str) -> String {
    let mut body = if kind == IMAGE_FAIL_MODERATION {
        format!("The image request was {reason}")
    } else {
        format!("Couldn't create the image: {reason}")
    };
    if !body.ends_with(['.', '!', '?', '…']) {
        body.push('.');
    }
    body
}

/// The frozen-spec equivalent of `ChatSpec` for an image-only chat on an
/// image engine (Codex or Antigravity): read-only plus, for Codex, the
/// outbox permission profile, image generation on, no web, no scopes, no
/// resumed session.
pub fn image_step_spec(chat: &Resolved, engine: &str, model: &str) -> Resolved {
    let mut s = chat.clone();
    for sc in &mut s.scopes {
        sc.mode = Mode::Denied;
    }
    s.harness = engine.to_string();
    s.model = model.to_string();
    s.harness_options = [
        ("sandbox", "read-only"),
        ("readonly", "true"),
        (OPTION_IMAGE_GENERATION, "true"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    s.setup = Vec::new();
    s.mcp_servers = Vec::new();
    s.fallbacks = Vec::new();
    s.repository = None;
    s.skills = Vec::new();
    s.instructions = IMAGE_STEP_INSTRUCTIONS.to_string();
    s
}

/// An image_followup turn's input message: Vesper's, never shown as the
/// person's. `image_followup` appends each job's result.
pub const IMAGE_FOLLOWUP_PROMPT: &str = "(Vesper: this is an automatic follow-up, not a message from the person.) The images you asked for with generate_image in your last reply have been processed. Here is what came of each request:\n";

/// Tells the assistant how to react; it ends the follow-up prompt.
pub const IMAGE_FOLLOWUP_STEPS: &str = "
Now reply to the person:
- Open each image file listed above with your file-reading tool (Claude Code's Read shows images) and look at it before you reply.
- Then send a short, in-character reaction grounded in the conversation so far. If an image doesn't match what was asked, say so honestly.
- For each failed request, tell the person plainly that the image wasn't made and why, and suggest how to adjust the request (for a moderation refusal, what to change so it's acceptable). Never describe a failed image as if it exists.
- Don't call generate_image again unless the person asks for another image in a new message.
- The images are already shown to the person under your last reply; don't paste file paths or image data.
";

/// How a media provider failed, as Go's `media.ClassifyError` sorts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaErrorKind {
    /// A safety filter refused the request (`media.ErrKindFiltered`).
    Filtered,
    /// The provider's quota is spent (`media.ErrKindQuota`).
    Quota,
    /// The provider is rate limiting (`media.ErrKindRateLimit`).
    RateLimit,
    /// Anything else.
    Other,
}

/// A classified media provider error: its kind and a message safe to show
/// the person ("" when there is none).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaError {
    pub kind: MediaErrorKind,
    pub message: String,
}

/// A reference image passed inline to the provider (Go `media.ImageReference`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaImageReference {
    pub role: String,
    pub data: Vec<u8>,
    pub content_type: String,
}

/// What to draw (Go `media.ImageRequest`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaImageRequest {
    pub prompt: String,
    pub references: Vec<MediaImageReference>,
    pub model: String,
}

/// What the provider drew (Go `media.Image`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaImage {
    pub data: Vec<u8>,
    /// The file extension the provider names, with its dot; "" to derive it.
    pub filename_ext: String,
    pub model: String,
}

/// Draws one image (Go `media.ImageGenerator`).
pub trait ImageGenerator: Send + Sync {
    fn generate_image<'a>(
        &'a self,
        req: MediaImageRequest,
    ) -> BoxFuture<'a, Result<MediaImage, MediaError>>;
}

/// The workspace's media providers (a stand-in for Go's `media.Service`,
/// `server/internal/media`, until it is ported): resolves the image
/// generator for an engine.
pub trait ImageMedia: Send + Sync {
    fn resolve_image<'a>(
        &'a self,
        workspace_id: Uuid,
        engine: &'a str,
    ) -> BoxFuture<'a, Result<Arc<dyn ImageGenerator>, MediaError>>;
}

/// How a bounded provider call ended when it didn't draw anything.
pub(crate) enum GenerateFailure {
    /// The caller's context was cancelled.
    Cancelled,
    /// The call's own timeout passed.
    TimedOut,
    Failed(MediaError),
}

/// Calls the generator within `timeout`, or until `ctx` is cancelled.
pub(crate) async fn generate_bounded(
    ctx: &Ctx,
    generator: &dyn ImageGenerator,
    req: MediaImageRequest,
    timeout: Duration,
) -> Result<MediaImage, GenerateFailure> {
    generate_bounded_until(&ctx.cancel, generator, req, timeout).await
}

/// Calls the generator within `timeout`, or until `cancel` fires.
async fn generate_bounded_until(
    cancel: &CancellationToken,
    generator: &dyn ImageGenerator,
    req: MediaImageRequest,
    timeout: Duration,
) -> Result<MediaImage, GenerateFailure> {
    tokio::select! {
        r = tokio::time::timeout(timeout, generator.generate_image(req)) => match r {
            Ok(Ok(img)) => Ok(img),
            Ok(Err(e)) => Err(GenerateFailure::Failed(e)),
            Err(_) => Err(GenerateFailure::TimedOut),
        },
        () = cancel.cancelled() => Err(GenerateFailure::Cancelled),
    }
}

/// What making a chat image with the Gemini API in-process needs, without a
/// [`Runner`]: the legacy runner and the control plane's chat image worker
/// (`chat_image_worker.rs`) share [`generate_gemini_chat_image`].
pub struct GeminiChatImageDeps<'a> {
    pub pool: &'a PgPool,
    /// `None`: the job fails as "Gemini API isn't configured on this runner".
    pub media: Option<&'a dyn ImageMedia>,
    /// Where the chat's reference images are read from; `None` sends none.
    pub attachments: Option<&'a dyn AttachmentStore>,
    pub attachment_bucket: &'a str,
    pub timeout: Duration,
    /// The run states in which the job's run still wants its image: only
    /// "running" while the legacy runner holds the turn; also "waiting" once a
    /// Node Link turn has settled and left the chat waiting on the person.
    pub live_states: &'a [&'a str],
}

/// Invokes the configured Gemini media provider in-process for `job`, with
/// any requested Library reference images passed inline. The error is the
/// failure kind and a short, person-safe reason.
pub async fn generate_gemini_chat_image(
    deps: &GeminiChatImageDeps<'_>,
    cancel: &CancellationToken,
    job: &ChatImageJob,
) -> Result<DirectChatImage, (&'static str, String)> {
    let Some(media) = deps.media else {
        return Err((
            IMAGE_FAIL_ERROR,
            "Gemini API isn't configured on this runner".into(),
        ));
    };
    let generator = media
        .resolve_image(job.workspace_id, ENGINE_GEMINI)
        .await
        .map_err(|e| (IMAGE_FAIL_ERROR, clip_reason(&e.message)))?;
    let refs = load_chat_references_from(
        deps.pool,
        deps.attachments,
        deps.attachment_bucket,
        job.run_id,
        Some(&job.reference_roles),
    )
    .await;
    let req = MediaImageRequest {
        prompt: job.prompt.clone(),
        references: media_references_from_chat(&refs),
        model: job.model.clone(),
    };
    let img = match generate_bounded_until(cancel, &*generator, req, deps.timeout).await {
        Ok(img) => img,
        Err(failure) => {
            if let Ok(Some(run)) = qs::get_run(deps.pool, job.run_id, job.workspace_id).await
                && !deps.live_states.contains(&run.state.as_str())
            {
                return Err((IMAGE_FAIL_ERROR, "stopped".into()));
            }
            let e = match failure {
                GenerateFailure::Cancelled => {
                    return Err((IMAGE_FAIL_ERROR, "interrupted".into()));
                }
                GenerateFailure::TimedOut => {
                    return Err((IMAGE_FAIL_ERROR, "timed out".into()));
                }
                GenerateFailure::Failed(e) => e,
            };
            return Err(match e.kind {
                MediaErrorKind::Filtered if e.message.is_empty() => {
                    (IMAGE_FAIL_MODERATION, "rejected by moderation".into())
                }
                MediaErrorKind::Filtered => (
                    IMAGE_FAIL_MODERATION,
                    clip_reason(&format!("rejected by moderation: {}", e.message)),
                ),
                MediaErrorKind::Quota | MediaErrorKind::RateLimit => (
                    IMAGE_FAIL_ERROR,
                    clip_reason(or(&e.message, "Gemini API has hit its usage limit")),
                ),
                MediaErrorKind::Other => {
                    tracing::warn!(run = %job.run_id, job = %job.id, err = %e.message, "gemini image job failed");
                    (
                        IMAGE_FAIL_ERROR,
                        clip_reason(or(&e.message, "Gemini API couldn't finish the image")),
                    )
                }
            });
        }
    };
    let Some(ct) = generated_image_type(&img.data) else {
        return Err((
            IMAGE_FAIL_ERROR,
            "Gemini API returned an unsupported image format".into(),
        ));
    };
    let ext = generated_image_ext(&img, ct);
    Ok(DirectChatImage {
        name: format!("gemini-{}{ext}", short(job.id)),
        content_type: ct.to_string(),
        data: img.data,
    })
}

/// Where an image_followup turn delivers job `n`'s (1-based) image:
/// `.vesper-run/attachments/generated/turn-<seq>/<n>-<name>`, under the seq of
/// the turn that asked for it. `None` when the job failed or its image has no
/// stored attachment.
pub fn image_followup_path(n: usize, j: &ChatImageJobsForFollowupRow) -> Option<String> {
    if j.state == "failed" || j.attachment_blob_key.is_none() || j.attachment_content_type.is_none()
    {
        return None;
    }
    let filename = j.attachment_filename.as_deref()?;
    let mut name = chat_attachment_disk_name(&chat_attachment_name(filename));
    if name.is_empty() || name.starts_with('.') {
        name = format!("image{name}");
    }
    Some(format!(
        ".vesper-run/attachments/generated/turn-{}/{n}-{name}",
        j.turn_seq
    ))
}

/// Appends job `n`'s entry to an image_followup turn's prompt: its prompt,
/// then why it failed, that its image was lost, that the file isn't
/// available (`delivered` is `None`), or where its delivered file is.
pub fn push_image_followup_entry(
    b: &mut String,
    n: usize,
    j: &ChatImageJobsForFollowupRow,
    delivered: Option<&str>,
) {
    b.push_str(&format!("\n{n}. Prompt: {}\n", go_quote(&j.prompt)));
    if j.state == "failed" {
        let label = if j.failure_kind.as_deref() == Some(IMAGE_FAIL_MODERATION) {
            "Failed (refused by moderation)"
        } else {
            "Failed (error)"
        };
        let reason = j.error.as_deref().unwrap_or("unknown error");
        b.push_str(&format!(
            "   {label}: {reason}. No image exists for this request.\n"
        ));
        return;
    }
    let (Some(_), Some(_), Some(ct)) = (
        &j.attachment_blob_key,
        &j.attachment_filename,
        &j.attachment_content_type,
    ) else {
        b.push_str("   Made, but it couldn't be stored, so the person can't see it. Tell them it was lost.\n");
        return;
    };
    match delivered {
        Some(p) => b.push_str(&format!("   Made: `{p}` ({ct}). Open it to see it.\n")),
        None => b.push_str("   Made and shown to the person, but the file isn't available to you: don't describe details you can't see.\n"),
    }
}

/// The reference images delivered for a job, inline for the provider.
fn media_references_from_chat(refs: &ChatReferences) -> Vec<MediaImageReference> {
    let mut out = Vec::new();
    for role in REFERENCE_ROLES {
        let Some(p) = refs.paths.get(role) else {
            continue;
        };
        let Some(data) = refs.files.get(p).filter(|d| !d.is_empty()) else {
            continue;
        };
        let ct = generated_image_type(data).unwrap_or("image/png");
        out.push(MediaImageReference {
            role: role.to_string(),
            data: data.clone(),
            content_type: ct.to_string(),
        });
    }
    out
}

/// The extension a generated image is stored under: the provider's, else
/// its type's, else `.png`.
pub(crate) fn generated_image_ext(img: &MediaImage, content_type: &str) -> String {
    if !img.filename_ext.is_empty() {
        return img.filename_ext.clone();
    }
    let ext = reference_ext(content_type);
    if ext.is_empty() {
        ".png".into()
    } else {
        ext.into()
    }
}

/// The first eight characters of a UUID's text.
fn short(id: Uuid) -> String {
    let mut s = id.to_string();
    s.truncate(8);
    s
}

/// How one job went: whether it made its image, the reason when it didn't,
/// and the image a direct provider made.
type JobOutcome = (bool, String, Option<DirectChatImage>);

impl Runner {
    pub(crate) fn chat_image_timeout(&self) -> Duration {
        if self.cfg.chat_image_timeout.is_zero() {
            DEFAULT_CHAT_IMAGE_TIMEOUT
        } else {
            self.cfg.chat_image_timeout
        }
    }

    /// Makes the images a non-Codex chat turn asked for with generate_image,
    /// one step each, after the turn's own process exited successfully and
    /// before its reply is stored. Failures never fail the turn:
    /// `finish_chat_turn` says so under the reply and in the follow-up turn.
    /// Jobs a crashed attempt of this turn already finished count as having
    /// run.
    pub async fn run_chat_image_jobs(
        self: &Arc<Self>,
        ctx: &Ctx,
        c: &RunCtx,
        turn: &RunTurn,
        token: &str,
    ) -> ChatImages {
        let mut out = ChatImages::default();
        let jobs = match qi::chat_image_jobs_for_turn(&self.pool, c.run.id, turn.id).await {
            Ok(j) => j,
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "image jobs");
                return out;
            }
        };
        let mut stopped = false;
        for job in jobs {
            out.ran = true;
            if job.state != "queued" {
                continue;
            }
            if stopped {
                // The ones after a stop never started.
                self.fail_image_job_stopped(job.id).await;
                continue;
            }
            let (ok, reason, direct) = self.run_chat_image_job(ctx, c, turn, token, &job).await;
            if let Some(d) = direct {
                out.direct.push(d);
            }
            stopped = !ok && (ctx.is_cancelled() || reason == "stopped");
        }
        out
    }

    /// Fails a job that never started because its run was stopped.
    async fn fail_image_job_stopped(&self, id: Uuid) {
        let _ = qi::finish_chat_image_job(
            &self.pool,
            &FinishChatImageJobParams {
                state: "failed".into(),
                error: Some("stopped".into()),
                failure_kind: Some(IMAGE_FAIL_ERROR.into()),
                outbox_files: Vec::new(),
                id,
            },
        )
        .await;
    }

    /// Records how a job went (Go's `record` closure): the outbox files it
    /// produced, or a short, secret-free reason that is safe to show the
    /// person with its kind (a moderation refusal or any other error).
    #[allow(clippy::too_many_arguments)]
    async fn record_image_job(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        job: &ChatImageJob,
        produced: Vec<String>,
        kind: &str,
        reason: String,
        direct: Option<DirectChatImage>,
    ) -> JobOutcome {
        let fin = ctx.without_cancel();
        let failed = !reason.is_empty();
        let p = FinishChatImageJobParams {
            state: if failed { "failed" } else { "done" }.into(),
            error: failed.then(|| reason.clone()),
            failure_kind: failed.then(|| kind.to_string()),
            outbox_files: produced,
            id: job.id,
        };
        if let Err(err) = qi::finish_chat_image_job(&self.pool, &p).await {
            tracing::warn!(job = %job.id, %err, "finish image job");
        }
        let mut payload =
            json!({"id": job.id.to_string(), "tool": "image_generation", "is_error": failed});
        if failed {
            payload["failure_kind"] = json!(kind);
        }
        self.event(&fin, c.run.id, "tool_result", payload).await;
        (!failed, reason, direct)
    }

    /// Runs one job and records how it went.
    async fn run_chat_image_job(
        self: &Arc<Self>,
        ctx: &Ctx,
        c: &RunCtx,
        turn: &RunTurn,
        token: &str,
        job: &ChatImageJob,
    ) -> JobOutcome {
        let mut produced: Vec<String> = Vec::new();
        match qs::get_run(&self.pool, c.run.id, c.run.workspace_id).await {
            Ok(Some(run)) if run.state == "running" => {}
            _ => {
                self.fail_image_job_stopped(job.id).await;
                return (false, "stopped".into(), None);
            }
        }
        if let Err(err) = qi::start_chat_image_job(&self.pool, job.id).await {
            tracing::warn!(job = %job.id, %err, "start image job");
            return (false, "stopped".into(), None);
        }
        // The prompt stays out of the event: it is the person's text, and the
        // run log is read by more people than the chat is.
        self.event(
            ctx,
            c.run.id,
            "tool_call",
            json!({"id": job.id.to_string(), "tool": "image_generation", "input": {}}),
        )
        .await;

        let engine = image_engine(job).to_string();
        macro_rules! finish {
            ($reason:expr) => {
                return self
                    .record_image_job(
                        ctx,
                        c,
                        job,
                        produced,
                        IMAGE_FAIL_ERROR,
                        $reason.into(),
                        None,
                    )
                    .await
            };
        }
        if engine == ENGINE_GEMINI {
            return match self.run_gemini_chat_image_job(ctx, c, job).await {
                Ok(img) => {
                    let produced = vec![img.name.clone()];
                    self.record_image_job(
                        ctx,
                        c,
                        job,
                        produced,
                        IMAGE_FAIL_ERROR,
                        String::new(),
                        Some(img),
                    )
                    .await
                }
                Err((kind, reason)) => {
                    self.record_image_job(ctx, c, job, produced, kind, reason, None)
                        .await
                }
            };
        }
        let label = engine_label(&engine);
        let spec = image_step_spec(&c.spec, &engine, &job.model);
        let plan = match self.plan_secrets(ctx, c.run.workspace_id, &spec).await {
            Ok(p) => p,
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "image step secrets");
                finish!(format!("{label} isn't set up"));
            }
        };
        let Ok(plan) = self.chat_secret_plan(plan, &spec) else {
            finish!(format!("{label} isn't set up"));
        };
        if self.cfg.require_harness_key
            && let Some(key) = self.harness_key_secret(&spec)
            && !has_secret(&plan, &key)
        {
            finish!(format!("{label} isn't set up"));
        }
        let mut env = match self.secret_env(ctx, c.run.workspace_id, &plan).await {
            Ok(env) => env,
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "image step secrets");
                finish!(format!("{label} isn't set up"));
            }
        };
        if self.scrub_chat_git_env(&mut env, "").is_err() {
            finish!(format!("{label} isn't set up"));
        }
        let dir = child_dir(&c.run);
        // Only the likenesses the request asked for are in the workspace
        // while the step runs (load_chat_references blanks the rest).
        let refs = self
            .load_chat_references(&c.run, Some(&job.reference_roles))
            .await;
        let Ok(h) = for_configured(&spec.harness, &self.cfg.model_prices, &Usage::default()) else {
            finish!(format!("{label} isn't available"));
        };
        let Some(sh) = h.as_session() else {
            finish!(format!("{label} doesn't support session protocol"));
        };
        let ws = Workspace {
            dependency_cache_dir: self.caps.dependency_cache_dir.clone(),
            dir: self.backend.workspace_dir(&ws_id(&c.run)),
            mcp_url: self.cfg.mcp_url.clone(),
            token: token.to_string(),
            token_env: TOKEN_ENV.to_string(),
            container_sandbox: self.backend.isolates(),
            ..Workspace::default()
        };
        let h_turn = Turn {
            spec: spec.clone(),
            prompt: format!(
                "{IMAGE_STEP_PROMPT}{}Request: {}",
                image_step_reference_prompt(&refs),
                job.prompt
            ),
            images: refs
                .images()
                .into_iter()
                .map(ImageAttachment::path)
                .collect(),
            ..Turn::default()
        };
        let inv = match sh.session_invocation(&ws, &h_turn) {
            Ok(inv) => inv,
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "image step invocation");
                finish!(format!("{label} couldn't be started"));
            }
        };
        let mut files: HashMap<String, Vec<u8>> = HashMap::from([
            (
                ".vesper-run/agents-section.md".to_string(),
                IMAGE_STEP_INSTRUCTIONS.as_bytes().to_vec(),
            ),
            // The directory the step may write to; dot files are never
            // harvested.
            (".vesper-run/outbox/.keep".to_string(), Vec::new()),
        ]);
        files.extend(refs.files);
        files.extend(inv.files);
        env.extend(inv.env);
        let sensitive = sensitive_values(&env);
        env.insert("VESPER_RUN_ID".into(), c.run.id.to_string());
        env.insert("VESPER_TICKET".into(), c.label.clone());

        let before = match self.outbox_names(ctx, c).await {
            Ok(n) => n,
            Err(err) => {
                tracing::warn!(run = %c.run.id, job = %job.id, %err, "read image outbox");
                finish!(IMAGE_OUTBOX_UNREADABLE);
            }
        };
        let mut argv = turn_wrapper();
        argv.extend(inv.argv);
        let exec = ExecSpec {
            name: format!("vesper-image-{}-{}-{}", c.run.id, turn.seq, job.id),
            argv,
            env,
            dir,
            files,
            networks: Vec::new(),
        };
        let proc: Arc<dyn Process> =
            match self.backend.start(&ctx.cancel, &ws_id(&c.run), exec).await {
                Ok(p) => Arc::from(p),
                Err(err) => {
                    tracing::warn!(run = %c.run.id, %err, "start image step");
                    finish!(format!("{label} couldn't be started"));
                }
            };
        let timeout = self.chat_image_timeout();
        let start = Instant::now();
        // The thread (Codex) or conversation (Antigravity) is the job's,
        // never the run's resumable session: the policy hook lets a Codex
        // step copy from its thread's directory only.
        let thread = Arc::new(Mutex::new(String::new()));
        let on_session: StrCallback = {
            let thread = Arc::clone(&thread);
            let pool = self.pool.clone();
            let id = job.id;
            Arc::new(move |s: &str| {
                *thread.lock().unwrap_or_else(|e| e.into_inner()) = s.to_string();
                let pool = pool.clone();
                let s = s.to_string();
                tokio::spawn(async move {
                    if let Err(err) = qi::set_chat_image_job_session(&pool, id, Some(&s)).await {
                        tracing::warn!(job = %id, %err, "record image step session");
                    }
                });
            })
        };
        let out = self
            .run_session(
                ctx,
                c,
                sh,
                proc,
                &ws,
                &h_turn,
                &sensitive,
                timeout,
                Some(self.policy_check_with_spec(c, spec.clone())),
                Some(on_session),
                None,
                false,
            )
            .await;
        let (res, code, wait_err) = (out.res, out.code, out.err);
        let thread = thread.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if res.usage != Usage::default() {
            let p = AddRunUsageParams {
                id: c.run.id,
                tool_calls: res.usage.tool_calls as i32,
                input_tokens: res.usage.input_tokens,
                output_tokens: res.usage.output_tokens,
                cost_usd_micros: usd_micros(res.usage.cost_usd),
                cost_source: (!res.usage.cost_source.is_empty())
                    .then(|| res.usage.cost_source.clone()),
            };
            if let Err(err) = qs::add_run_usage(&self.pool, &p).await {
                tracing::warn!(run = %c.run.id, %err, "record image step usage");
            }
        }
        let run = qs::get_run(&self.pool, c.run.id, c.run.workspace_id).await;
        if ctx.is_cancelled() {
            finish!("interrupted");
        }
        if let Ok(Some(run)) = &run
            && run.state != "running"
        {
            finish!("stopped");
        }
        if code != 0 && start.elapsed() >= timeout {
            finish!("timed out");
        }
        if res.usage_limited {
            finish!(format!("{label} has hit its usage limit"));
        }
        let failed = wait_err.is_some() || code != 0 || res.is_error;
        if !failed {
            let mut r = self.new_in_outbox(ctx, c, &before, &mut produced).await;
            // The runner hands the image over itself when the step didn't:
            // whether the step's own copy got past the policy hook depends
            // on how its model phrased it. Only when the step left nothing,
            // so no image shows twice.
            if r.is_ok() && produced.is_empty() && !thread.is_empty() {
                let wsid = ws_id(&c.run);
                let cerr = if caps_of(&engine).collects_generated_images {
                    collect_antigravity_images(
                        &ctx.cancel,
                        &*self.backend,
                        &wsid,
                        &thread,
                        &res.images,
                    )
                    .await
                } else {
                    collect_generated_images(&ctx.cancel, &*self.backend, &wsid, &thread).await
                };
                if let Err(err) = cerr {
                    tracing::warn!(run = %c.run.id, job = %job.id, %err, "collect generated images");
                }
                r = self.new_in_outbox(ctx, c, &before, &mut produced).await;
            }
            if let Err(err) = r {
                tracing::warn!(run = %c.run.id, job = %job.id, %err, "read image outbox");
                finish!(IMAGE_OUTBOX_UNREADABLE);
            }
        }
        if failed || produced.is_empty() {
            // A refusal is told apart from other failures: the person learns
            // the request itself was the problem, and how to change it.
            let (moderated, detail) = classify_image_failure(&res, &sensitive);
            if moderated {
                let reason = if detail.is_empty() {
                    "rejected by moderation".to_string()
                } else {
                    clip_reason(&format!("rejected by moderation: {detail}"))
                };
                return self
                    .record_image_job(ctx, c, job, produced, IMAGE_FAIL_MODERATION, reason, None)
                    .await;
            }
            // What the engine said is the only trace of why a clean exit left
            // nothing behind (a copy the policy hook denied, an image saved
            // elsewhere).
            let said_raw = if res.error.is_empty() {
                &res.final_text
            } else {
                &res.error
            };
            let said = clip_reason(&redact(said_raw, &sensitive));
            tracing::warn!(run = %c.run.id, job = %job.id, exit = code, wait_err = ?wait_err,
                is_error = res.is_error, said = %said, "image step made no image");
            if failed {
                finish!(format!("{label} couldn't finish the image"));
            }
            // The reason is followed by a period wherever it is shown.
            let said = said.trim_end_matches(['.', ' ']);
            if !said.is_empty() {
                finish!(clip_reason(&format!(
                    "no image was produced; {label} said: {said}"
                )));
            }
            finish!("no image was produced");
        }
        finish!(String::new())
    }

    /// Adds the outbox's files not in `before` to `produced`.
    async fn new_in_outbox(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        before: &[String],
        produced: &mut Vec<String>,
    ) -> std::io::Result<()> {
        for n in self.outbox_names(ctx, c).await? {
            if !before.contains(&n) {
                produced.push(n);
            }
        }
        Ok(())
    }

    /// Invokes the configured Gemini media provider directly in-process with
    /// any requested Library reference images passed inline. The error is
    /// the failure kind and reason.
    async fn run_gemini_chat_image_job(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        job: &ChatImageJob,
    ) -> Result<DirectChatImage, (&'static str, String)> {
        debug_assert_eq!(c.run.id, job.run_id);
        let deps = GeminiChatImageDeps {
            pool: &self.pool,
            media: self.media.as_deref(),
            attachments: self.attachments.as_deref(),
            attachment_bucket: &self.cfg.attachment_bucket,
            timeout: self.chat_image_timeout(),
            live_states: &["running"],
        };
        generate_gemini_chat_image(&deps, &ctx.cancel, job).await
    }

    /// Lists the files in the chat run's outbox. Its error is the caller's
    /// to report: an unreadable outbox must not pass for an empty one.
    async fn outbox_names(&self, ctx: &Ctx, c: &RunCtx) -> std::io::Result<Vec<String>> {
        let (files, _) = self
            .backend
            .read_outbox(&ctx.cancel, &ws_id(&c.run))
            .await?;
        Ok(files.into_iter().map(|f| f.name).collect())
    }

    /// What an image_followup turn reports: each image the jobs made, under
    /// `.vesper-run/attachments/generated/turn-<seq>/` (the seq of the turn
    /// that asked for it), with the prompt that produced it, and each
    /// failure with its kind and reason. Paths come from the turn, position
    /// and sanitized file name, like `chat_turn_attachments`.
    pub async fn image_followup(
        &self,
        _ctx: &Ctx,
        turn: &RunTurn,
    ) -> Result<(Vec<ContextFile>, String), AppError> {
        let jobs = qi::chat_image_jobs_for_followup(&self.pool, Some(turn.id))
            .await
            .map_err(db)?;
        let mut files = Vec::new();
        let mut b = String::new();
        if jobs.is_empty() {
            b.push_str("- (no results were recorded)\n");
        }
        let mut total: i64 = 0;
        for (i, j) in jobs.iter().enumerate() {
            let n = i + 1;
            let (Some(p), Some(key)) = (image_followup_path(n, j), &j.attachment_blob_key) else {
                push_image_followup_entry(&mut b, n, j, None);
                continue;
            };
            let mut body = Vec::new();
            if self.attachments.is_some() {
                match self.read_attachment(key).await {
                    Ok(bytes) => body = bytes,
                    Err(AppError::NotFound) => {}
                    Err(err) => return Err(err),
                }
            }
            total += body.len() as i64;
            if body.is_empty() || total > MAX_CHAT_ATTACHMENT_TURN_BYTES {
                push_image_followup_entry(&mut b, n, j, None);
                continue;
            }
            files.push(ContextFile {
                path: p.clone(),
                body,
                artifact_id: Uuid::nil(),
            });
            push_image_followup_entry(&mut b, n, j, Some(&p));
        }
        b.push_str(IMAGE_FOLLOWUP_STEPS);
        Ok((files, b))
    }
}

/// Go's `cmp.Or` for two strings.
pub(crate) fn or<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.is_empty() { b } else { a }
}

#[cfg(test)]
#[path = "chat_images_tests.rs"]
pub(crate) mod tests;
