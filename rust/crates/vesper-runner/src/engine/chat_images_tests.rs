//! Tests for `chat_images.rs`: the moderation classifier, the step spec, image jobs on the fake
//! Codex and on a stand-in Gemini API, stopped runs, and the follow-up context. The helpers are
//! shared with the other image and reference tests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::Value;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{Mode, OPTION_IMAGE_GENERATION, Resolved, ResolvedScope, Source};
use vesper_harness::core::TurnResult;

use super::*;
use crate::engine::runner_lifecycle::{AttachmentStore, Blobs};
use crate::engine::test_support::{Env, setup};
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::chat_image_jobs::{CreateChatImageJobParams, create_chat_image_job};
use crate::store::models::RunTurn;
use crate::store::runner as qr;

/// A started chat whose run and turn are running, as when the harness
/// returns.
pub(crate) async fn running_chat(e: &Env, harness: &str) -> (RunCtx, RunTurn, Uuid) {
    running_chat_in(e, harness, None).await
}

/// [`running_chat`] filed in a new Space, where chats work in repositories.
pub(crate) async fn running_space_chat(e: &Env, harness: &str) -> (RunCtx, RunTurn, Uuid) {
    let space: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_spaces (workspace_id, user_id, name) VALUES ($1, $2, 'Code') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    running_chat_in(e, harness, Some(space)).await
}

async fn running_chat_in(e: &Env, harness: &str, space: Option<Uuid>) -> (RunCtx, RunTurn, Uuid) {
    let input = ChatInput {
        title: "Images".into(),
        space_id: space,
        message: Some(ChatMessageInput::with_body("hello".into())),
        ..Default::default()
    };
    let chat = e.runs.start_chat(e.ws, e.me, input).await.unwrap();
    let run_id = chat.current_run_id.expect("chat run");
    sqlx::query("UPDATE runs SET state = 'running', harness = $2 WHERE id = $1")
        .bind(run_id)
        .bind(harness)
        .execute(&e.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE run_turns SET status = 'running' WHERE run_id = $1")
        .bind(run_id)
        .execute(&e.pool)
        .await
        .unwrap();
    // The chat's setup made its workspace.
    std::fs::create_dir_all(e.runner.backend.workspace_dir(&run_id.to_string())).unwrap();
    let c = e.runner.load(run_id).await.unwrap();
    let turn_id: Uuid = sqlx::query_scalar("SELECT id FROM run_turns WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(&e.pool)
        .await
        .unwrap();
    let turn = qr::lock_turn(&e.pool, turn_id).await.unwrap().unwrap();
    (c, turn, chat.id)
}

/// Queues a generate_image job on `engine`.
pub(crate) async fn queue_job(
    e: &Env,
    c: &RunCtx,
    turn: &RunTurn,
    chat: Uuid,
    engine: &str,
    roles: &[&str],
) -> Uuid {
    create_chat_image_job(
        &e.pool,
        &CreateChatImageJobParams {
            workspace_id: e.ws,
            run_id: c.run.id,
            turn_id: turn.id,
            chat_id: chat,
            prompt: "a red fox".into(),
            model: "img-model".into(),
            harness: engine.into(),
            reference_roles: roles.iter().map(|r| r.to_string()).collect(),
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id
}

pub(crate) async fn job_row(e: &Env, id: Uuid) -> ChatImageJob {
    sqlx::query_as(
        "SELECT id, workspace_id, run_id, turn_id, chat_id, prompt, model, state, codex_session_id, error, created_at, finished_at, failure_kind, outbox_files, attachment_id, followup_turn_id, reference_roles, harness FROM chat_image_jobs WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&e.pool)
    .await
    .unwrap()
}

/// The run's events of `typ`, oldest first.
pub(crate) async fn events(e: &Env, run: Uuid, typ: &str) -> Vec<Value> {
    sqlx::query_scalar("SELECT payload FROM run_events WHERE run_id = $1 AND type = $2 ORDER BY id")
        .bind(run)
        .bind(typ)
        .fetch_all(&e.pool)
        .await
        .unwrap()
}

/// Blob and attachment storage in memory, by key.
#[derive(Default)]
pub(crate) struct MemStore(pub Mutex<HashMap<String, Vec<u8>>>);

impl MemStore {
    pub fn insert(&self, key: &str, body: &[u8]) {
        self.0.lock().unwrap().insert(key.into(), body.to_vec());
    }
    pub fn keys(&self) -> Vec<String> {
        self.0.lock().unwrap().keys().cloned().collect()
    }
}

impl Blobs for MemStore {
    fn put<'a>(
        &'a self,
        _bucket: &'a str,
        key: &'a str,
        body: Vec<u8>,
        _content_type: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        self.0.lock().unwrap().insert(key.into(), body);
        Box::pin(async { Ok(()) })
    }
    fn delete<'a>(&'a self, _bucket: &'a str, key: &'a str) -> BoxFuture<'a, Result<(), AppError>> {
        self.0.lock().unwrap().remove(key);
        Box::pin(async { Ok(()) })
    }
}

impl AttachmentStore for MemStore {
    fn delete<'a>(&'a self, _bucket: &'a str, key: &'a str) -> BoxFuture<'a, Result<(), AppError>> {
        self.0.lock().unwrap().remove(key);
        Box::pin(async { Ok(()) })
    }
    fn get<'a>(
        &'a self,
        _bucket: &'a str,
        key: &'a str,
        limit: u64,
    ) -> BoxFuture<'a, Result<Vec<u8>, AppError>> {
        let r = self.0.lock().unwrap().get(key).cloned();
        Box::pin(async move {
            let mut b = r.ok_or(AppError::NotFound)?;
            b.truncate(limit as usize);
            Ok(b)
        })
    }
}

/// A runner on the test's database and fake harness whose blobs and
/// attachments are `store`.
pub(crate) fn with_store(e: &Env, store: Arc<MemStore>) -> Arc<Runner> {
    let mut r = Runner::new(
        Config {
            attachment_bucket: "artifacts".into(),
            ..e.runner.cfg.clone()
        },
        e.pool.clone(),
        Arc::clone(&e.runner.backend),
    );
    r.blobs = Some(store.clone());
    r.attachments = Some(store);
    Arc::new(r)
}

pub(crate) const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRfake";

/// A Gemini API stand-in: every request gets `result`, and the requests are
/// kept.
pub(crate) struct FakeMedia {
    pub result: Result<MediaImage, MediaError>,
    pub requests: Mutex<Vec<MediaImageRequest>>,
}

impl FakeMedia {
    pub fn new(result: Result<MediaImage, MediaError>) -> Arc<FakeMedia> {
        Arc::new(FakeMedia {
            result,
            requests: Mutex::new(Vec::new()),
        })
    }
}

impl ImageGenerator for FakeMedia {
    fn generate_image<'a>(
        &'a self,
        req: MediaImageRequest,
    ) -> BoxFuture<'a, Result<MediaImage, MediaError>> {
        self.requests.lock().unwrap().push(req);
        let r = self.result.clone();
        Box::pin(async move { r })
    }
}

/// Resolves every engine to the one fake.
pub(crate) struct FakeMediaService(pub Arc<FakeMedia>);

impl ImageMedia for FakeMediaService {
    fn resolve_image<'a>(
        &'a self,
        _ws: Uuid,
        _engine: &'a str,
    ) -> BoxFuture<'a, Result<Arc<dyn ImageGenerator>, MediaError>> {
        let g: Arc<dyn ImageGenerator> = self.0.clone();
        Box::pin(async move { Ok(g) })
    }
}

use crate::engine::runner_lifecycle::Config;

// The moderation classifier tells refusals from other failures, and keeps the detail short, on one
// line and free of secrets.
#[test]
fn classify_image_failure_tells_refusals_apart() {
    let sensitive = HashMap::from([("KEY".to_string(), "sk-secret-123456".to_string())]);
    let err = |s: &str| TurnResult {
        error: s.into(),
        ..TurnResult::default()
    };
    let fin = |s: &str| TurnResult {
        final_text: s.into(),
        ..TurnResult::default()
    };
    for (res, want) in [
        (
            err("Your request was rejected as a result of our safety system."),
            true,
        ),
        (err("moderation_blocked: image prompt"), true),
        (
            fin("I can't help with that request because it violates the content policy."),
            true,
        ),
        (
            fin("Sorry, I cannot create that: it goes against our usage policies."),
            true,
        ),
        (
            fin("I'm unable to generate this image as it would violate OpenAI's policies."),
            true,
        ),
        (err("stream disconnected before completion"), false),
        (fin("Image step done."), false),
        (fin("I couldn't find the generated file to copy."), false),
        (TurnResult::default(), false),
    ] {
        assert_eq!(classify_image_failure(&res, &sensitive).0, want, "{res:?}");
    }
    let (_, detail) = classify_image_failure(
        &fin(&format!(
            "Blocked by moderation.\nkey sk-secret-123456 {}",
            "x".repeat(500)
        )),
        &sensitive,
    );
    assert!(
        !detail.contains("sk-secret") && !detail.contains('\n'),
        "{detail}"
    );
    assert_eq!(detail.chars().count(), MAX_IMAGE_REASON_RUNES);
    assert!(detail.ends_with('…'));
}

#[test]
fn image_failure_message_says_whether_moderation_refused() {
    for (kind, reason, want) in [
        (
            IMAGE_FAIL_ERROR,
            "timed out",
            "Couldn't create the image: timed out.",
        ),
        (
            IMAGE_FAIL_MODERATION,
            "rejected by moderation",
            "The image request was rejected by moderation.",
        ),
        (
            IMAGE_FAIL_MODERATION,
            "rejected by moderation: it isn't allowed.",
            "The image request was rejected by moderation: it isn't allowed.",
        ),
        (
            IMAGE_FAIL_MODERATION,
            "refused by moderation!",
            "The image request was refused by moderation!",
        ),
        (
            IMAGE_FAIL_ERROR,
            "stopped…",
            "Couldn't create the image: stopped…",
        ),
    ] {
        assert_eq!(image_failure_message(kind, reason), want);
    }
}

#[test]
fn the_step_spec_is_read_only_image_generation_without_scopes() {
    let chat = Resolved {
        harness: "claude-code".into(),
        model: "opus".into(),
        scopes: vec![ResolvedScope {
            scope: "repo:write".into(),
            mode: Mode::Allowed,
            source: Source::Agent,
        }],
        setup: vec!["make".into()],
        instructions: "be a persona".into(),
        ..Resolved::default()
    };
    let s = image_step_spec(&chat, "codex", "gpt-image");
    assert_eq!(
        (s.harness.as_str(), s.model.as_str()),
        ("codex", "gpt-image")
    );
    assert_eq!(s.scopes[0].mode, Mode::Denied);
    assert_eq!(
        chat.scopes[0].mode,
        Mode::Allowed,
        "the chat's spec is untouched"
    );
    assert_eq!(s.option(OPTION_IMAGE_GENERATION), "true");
    assert_eq!(s.option("sandbox"), "read-only");
    assert!(s.setup.is_empty() && s.repository.is_none());
    assert_eq!(s.instructions, IMAGE_STEP_INSTRUCTIONS);
    assert_eq!(engine_label("antigravity"), "Antigravity");
    assert_eq!(engine_label("gemini"), "Gemini API");
    assert_eq!(engine_label(""), "Codex");
}

// From the queued job on: one Codex step makes the image into the outbox,
// the job records it and its thread, and the synthetic events carry no prompt.
#[tokio::test]
async fn a_job_makes_its_image_with_a_codex_step() {
    let Some(e) = setup().await else { return };
    e.setenv("FAKE_HARNESS_MODE", "chat-image");
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let job = queue_job(&e, &c, &turn, chat, "codex", &[]).await;
    let out = e.runner.run_chat_image_jobs(&e.ctx, &c, &turn, "tok").await;
    assert!(out.ran && out.direct.is_empty(), "{out:?}");
    let row = job_row(&e, job).await;
    assert_eq!(row.state, "done", "{row:?}");
    assert!(row.failure_kind.is_none() && row.error.is_none());
    assert_eq!(row.outbox_files.len(), 1);
    assert!(
        row.outbox_files[0].starts_with("exec-"),
        "{:?}",
        row.outbox_files
    );
    // The step's thread is the job's, recorded beside the step.
    let mut session = row.codex_session_id;
    for _ in 0..50 {
        if session.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        session = job_row(&e, job).await.codex_session_id;
    }
    assert!(
        session.is_some_and(|s| !s.is_empty()),
        "no session recorded"
    );
    let calls = events(&e, c.run.id, "tool_call").await;
    let results = events(&e, c.run.id, "tool_result").await;
    assert_eq!(calls.len(), 1);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["is_error"], false);
    assert_eq!(calls[0]["id"], job.to_string());
    for ev in calls.iter().chain(&results) {
        assert!(!ev.to_string().contains("red fox"), "{ev}");
    }
    e.finish().await;
}

// A failed step, an empty one and a refusal each record why, and the refusal is told apart.
#[tokio::test]
async fn a_failed_empty_or_refused_step_records_why() {
    let Some(e) = setup().await else { return };
    e.setenv("FAKE_HARNESS_MODE", "chat-image");
    for (step, kind, reason) in [
        ("fail", "error", "Codex couldn't finish the image"),
        (
            "empty",
            "error",
            "no image was produced; Codex said: Image step done",
        ),
        (
            "moderation",
            "moderation",
            "rejected by moderation: I can't create that image: the request was blocked by the safety system under the content policy.",
        ),
    ] {
        e.setenv("FAKE_IMAGE_STEP", step);
        let (c, turn, chat) = running_chat(&e, "claude-code").await;
        let job = queue_job(&e, &c, &turn, chat, "codex", &[]).await;
        e.runner.run_chat_image_jobs(&e.ctx, &c, &turn, "tok").await;
        let row = job_row(&e, job).await;
        assert_eq!(row.state, "failed", "{step}");
        assert_eq!(row.failure_kind.as_deref(), Some(kind), "{step}");
        assert_eq!(row.error.as_deref(), Some(reason), "{step}");
        let results = events(&e, c.run.id, "tool_result").await;
        assert_eq!(results[0]["failure_kind"], kind);
    }
    e.finish().await;
}

// The jobs of a stopped run never start: each fails as stopped.
#[tokio::test]
async fn a_stopped_runs_jobs_fail_as_stopped() {
    let Some(e) = setup().await else { return };
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let a = queue_job(&e, &c, &turn, chat, "codex", &[]).await;
    let b = queue_job(&e, &c, &turn, chat, "codex", &[]).await;
    sqlx::query("UPDATE runs SET state = 'cancelled' WHERE id = $1")
        .bind(c.run.id)
        .execute(&e.pool)
        .await
        .unwrap();
    let out = e.runner.run_chat_image_jobs(&e.ctx, &c, &turn, "tok").await;
    assert!(out.ran);
    for id in [a, b] {
        let row = job_row(&e, id).await;
        assert_eq!(
            (row.state.as_str(), row.error.as_deref()),
            ("failed", Some("stopped"))
        );
    }
    assert!(events(&e, c.run.id, "tool_call").await.is_empty());
    e.finish().await;
}

// The Gemini API makes the image in-process, with the requested references inline; a filtered
// request is a moderation refusal; without a provider the job fails as not configured.
#[tokio::test]
async fn a_gemini_job_makes_its_image_in_process() {
    let Some(e) = setup().await else { return };
    let store = Arc::new(MemStore::default());
    let (c, turn, chat) = running_chat(&e, "claude-code").await;

    // Not configured.
    let job = queue_job(&e, &c, &turn, chat, "gemini", &[]).await;
    e.runner.run_chat_image_jobs(&e.ctx, &c, &turn, "tok").await;
    let row = job_row(&e, job).await;
    assert_eq!(
        row.error.as_deref(),
        Some("Gemini API isn't configured on this runner")
    );

    let fake = FakeMedia::new(Ok(MediaImage {
        data: PNG.to_vec(),
        filename_ext: String::new(),
        model: "gemini-img".into(),
    }));
    let mut r = Runner::new(
        e.runner.cfg.clone(),
        e.pool.clone(),
        Arc::clone(&e.runner.backend),
    );
    r.attachments = Some(store.clone());
    r.media = Some(Arc::new(FakeMediaService(Arc::clone(&fake))));
    let r = Arc::new(r);
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let job = queue_job(&e, &c, &turn, chat, "gemini", &["persona"]).await;
    let out = r.run_chat_image_jobs(&e.ctx, &c, &turn, "tok").await;
    let name = format!("gemini-{}.png", &job.to_string()[..8]);
    assert_eq!(
        out.direct,
        vec![DirectChatImage {
            name: name.clone(),
            content_type: "image/png".into(),
            data: PNG.to_vec()
        }]
    );
    let row = job_row(&e, job).await;
    assert_eq!(
        (row.state.as_str(), row.outbox_files.clone()),
        ("done", vec![name])
    );
    let req = fake.requests.lock().unwrap()[0].clone();
    assert_eq!(
        (req.prompt.as_str(), req.model.as_str()),
        ("a red fox", "img-model")
    );
    assert!(req.references.is_empty(), "no reference is set");

    let refused = FakeMedia::new(Err(MediaError {
        kind: MediaErrorKind::Filtered,
        message: "blocked".into(),
    }));
    let mut r = Runner::new(
        e.runner.cfg.clone(),
        e.pool.clone(),
        Arc::clone(&e.runner.backend),
    );
    r.media = Some(Arc::new(FakeMediaService(refused)));
    let r = Arc::new(r);
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let job = queue_job(&e, &c, &turn, chat, "gemini", &[]).await;
    let out = r.run_chat_image_jobs(&e.ctx, &c, &turn, "tok").await;
    assert!(out.ran && out.direct.is_empty());
    let row = job_row(&e, job).await;
    assert_eq!(row.failure_kind.as_deref(), Some("moderation"));
    assert_eq!(
        row.error.as_deref(),
        Some("rejected by moderation: blocked")
    );
    e.finish().await;
}

// The follow-up turn's context: a refusal and an error say no image exists,
// a stored image is delivered under the asking turn's seq, and one that
// wasn't stored is reported lost.
#[tokio::test]
async fn the_follow_up_reports_each_job() {
    let Some(e) = setup().await else { return };
    let store = Arc::new(MemStore::default());
    let r = with_store(&e, Arc::clone(&store));
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let refused = queue_job(&e, &c, &turn, chat, "codex", &[]).await;
    let made = queue_job(&e, &c, &turn, chat, "codex", &[]).await;
    let lost = queue_job(&e, &c, &turn, chat, "codex", &[]).await;
    let follow = Uuid::new_v4();
    sqlx::query("INSERT INTO run_turns (id, run_id, seq, trigger, input_message) VALUES ($1, $2, 2, 'image_followup', '')")
        .bind(follow)
        .bind(c.run.id)
        .execute(&e.pool)
        .await
        .unwrap();
    store.insert("k/cat", PNG);
    let att: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_attachments (workspace_id, user_id, filename, content_type, size_bytes, blob_key, source) VALUES ($1, $2, 'cat.png', 'image/png', 10, 'k/cat', 'generated') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE chat_image_jobs SET state = 'failed', failure_kind = 'moderation', error = 'rejected by moderation' WHERE id = $1")
        .bind(refused)
        .execute(&e.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE chat_image_jobs SET state = 'done', attachment_id = $2 WHERE id = $1")
        .bind(made)
        .bind(att)
        .execute(&e.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE chat_image_jobs SET state = 'done' WHERE id = $1")
        .bind(lost)
        .execute(&e.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE chat_image_jobs SET followup_turn_id = $1 WHERE run_id = $2")
        .bind(follow)
        .bind(c.run.id)
        .execute(&e.pool)
        .await
        .unwrap();
    let follow_turn = qr::lock_turn(&e.pool, follow).await.unwrap().unwrap();
    let (files, prompt) = r.image_followup(&e.ctx, &follow_turn).await.unwrap();
    let path = ".vesper-run/attachments/generated/turn-1/2-cat.png";
    assert_eq!(files.len(), 1);
    assert_eq!(
        (files[0].path.as_str(), files[0].body.as_slice()),
        (path, PNG)
    );
    for want in [
        "\n1. Prompt: \"a red fox\"\n   Failed (refused by moderation): rejected by moderation. No image exists for this request.\n",
        &format!("\n2. Prompt: \"a red fox\"\n   Made: `{path}` (image/png). Open it to see it.\n"),
        "\n3. Prompt: \"a red fox\"\n   Made, but it couldn't be stored, so the person can't see it. Tell them it was lost.\n",
    ] {
        assert!(prompt.contains(want), "{prompt}\nlacks {want}");
    }
    assert!(prompt.ends_with(IMAGE_FOLLOWUP_STEPS));

    // A follow-up with no jobs says so.
    let (files, prompt) = r.image_followup(&e.ctx, &turn).await.unwrap();
    assert!(files.is_empty() && prompt.starts_with("- (no results were recorded)\n"));
    e.finish().await;
}
