//! Tests for `chat.rs`'s `finish_chat_turn`, against a database: a reply idling the chat, a failed
//! turn, a paused run, image follow-ups and generated images, and the repository and job
//! bookkeeping queries it runs. Also recording delivered context as page reads (`runner.rs`), which
//! needs the same running chat.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::json;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::core::{TurnResult, Usage};

use super::*;
use crate::engine::backend::Fake;
use crate::engine::chat_images::{ChatImages, DirectChatImage};
use crate::engine::runner_lifecycle::{Blobs, Config};
use crate::engine::test_support::{Env, setup};
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::chat_image_jobs::{CreateChatImageJobParams, create_chat_image_job};
use crate::store::chat_videos::{CreateChatVideoJobParams, create_chat_video_job};

/// A started chat whose run and turn are running, as when the harness
/// returns.
async fn running_chat(e: &Env, harness: &str) -> (RunCtx, RunTurn, Uuid) {
    let input = ChatInput {
        title: "Finish".into(),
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
    sqlx::query("UPDATE chat_sessions SET state = 'running' WHERE id = $1")
        .bind(chat.id)
        .execute(&e.pool)
        .await
        .unwrap();
    let c = e.runner.load(run_id).await.unwrap();
    let turn_id: Uuid = sqlx::query_scalar("SELECT id FROM run_turns WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(&e.pool)
        .await
        .unwrap();
    let turn = qr::lock_turn(&e.pool, turn_id).await.unwrap().unwrap();
    (c, turn, chat.id)
}

/// The chat's messages after the person's, as (role, body).
async fn replies(e: &Env, chat: Uuid) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT role, body_md FROM chat_messages WHERE session_id = $1 AND role <> 'user' ORDER BY seq",
    )
    .bind(chat)
    .fetch_all(&e.pool)
    .await
    .unwrap()
}

async fn chat_state(e: &Env, chat: Uuid) -> (String, Option<Uuid>) {
    sqlx::query_as("SELECT state, current_run_id FROM chat_sessions WHERE id = $1")
        .bind(chat)
        .fetch_one(&e.pool)
        .await
        .unwrap()
}

async fn run_state(e: &Env, run: Uuid) -> (String, Option<String>) {
    sqlx::query_as("SELECT state, wait_reason FROM runs WHERE id = $1")
        .bind(run)
        .fetch_one(&e.pool)
        .await
        .unwrap()
}

async fn turn_ended(e: &Env, run: Uuid) -> Value {
    sqlx::query_scalar(
        "SELECT payload FROM run_events WHERE run_id = $1 AND payload->>'state' = 'turn_ended' ORDER BY id DESC LIMIT 1",
    )
    .bind(run)
    .fetch_one(&e.pool)
    .await
    .unwrap()
}

fn reply(text: &str) -> TurnResult {
    TurnResult {
        final_text: text.into(),
        usage: Usage {
            input_tokens: 120,
            output_tokens: 30,
            tool_calls: 2,
            ..Usage::default()
        },
        ..TurnResult::default()
    }
}

async fn image_job(e: &Env, c: &RunCtx, turn: &RunTurn, chat: Uuid, prompt: &str) -> Uuid {
    create_chat_image_job(
        &e.pool,
        &CreateChatImageJobParams {
            workspace_id: e.ws,
            run_id: c.run.id,
            turn_id: turn.id,
            chat_id: chat,
            prompt: prompt.into(),
            model: "gpt-image".into(),
            harness: "codex".into(),
            reference_roles: vec![],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id
}

#[tokio::test]
async fn a_reply_is_stored_after_its_opening_and_idles_the_chat() {
    let Some(e) = setup().await else { return };
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    // A video and a push request the turn made go on its reply.
    let video = create_chat_video_job(
        &e.pool,
        &CreateChatVideoJobParams {
            workspace_id: e.ws,
            user_id: e.me,
            chat_id: Some(chat),
            run_id: Some(c.run.id),
            turn_id: Some(turn.id),
            title: "Clip".into(),
            width: 64,
            height: 64,
            fps: 24,
            duration_ms: 1000,
            script_path: "clip.sh".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    let push: Uuid = sqlx::query_scalar(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, run_id, turn_id, repo_url, branch, title, state)
         VALUES ($1, $2, $3, $4, $5, $6, 'https://example.com/r.git', 'feat', 'Feat', 'pending') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat)
    .bind(c.run.agent_id)
    .bind(c.run.id)
    .bind(turn.id)
    .fetch_one(&e.pool)
    .await
    .unwrap();

    let mut res = reply("Here is the answer.");
    res.opening = "Let me look.".into();
    e.runner
        .finish_chat_turn(
            &e.ctx,
            &c,
            &turn,
            &res,
            0,
            None,
            Some("logs/turn-1"),
            ChatTurnCode::default(),
            ChatImages::default(),
        )
        .await;

    assert_eq!(
        replies(&e, chat).await,
        [
            ("assistant".to_string(), "Let me look.".to_string()),
            ("assistant".to_string(), "Here is the answer.".to_string()),
        ]
    );
    assert_eq!(chat_state(&e, chat).await, ("idle".into(), Some(c.run.id)));
    assert_eq!(
        run_state(&e, c.run.id).await,
        ("waiting".into(), Some("human_reply".into()))
    );
    let (status, exit, log_key): (String, Option<i32>, Option<String>) =
        sqlx::query_as("SELECT status, exit_code, log_key FROM run_turns WHERE id = $1")
            .bind(turn.id)
            .fetch_one(&e.pool)
            .await
            .unwrap();
    assert_eq!(status, "done");
    assert_eq!(exit, Some(0));
    assert_eq!(log_key.as_deref(), Some("logs/turn-1"));
    let (input, calls): (i64, i32) =
        sqlx::query_as("SELECT input_tokens, tool_calls FROM runs WHERE id = $1")
            .bind(c.run.id)
            .fetch_one(&e.pool)
            .await
            .unwrap();
    assert_eq!((input, calls), (120, 2));
    assert_eq!(
        turn_ended(&e, c.run.id).await,
        json!({"state": "turn_ended", "turn": turn.seq, "exit_code": 0})
    );
    let answer: Uuid = sqlx::query_scalar(
        "SELECT id FROM chat_messages WHERE session_id = $1 AND body_md = 'Here is the answer.'",
    )
    .bind(chat)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    let video_msg: Option<Uuid> =
        sqlx::query_scalar("SELECT message_id FROM chat_video_jobs WHERE id = $1")
            .bind(video.id)
            .fetch_one(&e.pool)
            .await
            .unwrap();
    assert_eq!(video_msg, Some(answer));
    let push_msg: Option<Uuid> =
        sqlx::query_scalar("SELECT message_id FROM push_requests WHERE id = $1")
            .bind(push)
            .fetch_one(&e.pool)
            .await
            .unwrap();
    assert_eq!(push_msg, Some(answer));

    // A retried settlement whose commit was lost changes nothing.
    e.runner
        .finish_chat_turn(
            &e.ctx,
            &c,
            &turn,
            &res,
            0,
            None,
            None,
            ChatTurnCode::default(),
            ChatImages::default(),
        )
        .await;
    assert_eq!(replies(&e, chat).await.len(), 2);
    e.finish().await;
}

#[tokio::test]
async fn a_failed_turn_says_so_fails_the_chat_and_its_queued_images() {
    let Some(e) = setup().await else { return };
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let job = image_job(&e, &c, &turn, chat, "a cat").await;
    e.runner
        .finish_chat_turn(
            &e.ctx,
            &c,
            &turn,
            &TurnResult::default(),
            1,
            None,
            None,
            ChatTurnCode::default(),
            ChatImages::default(),
        )
        .await;
    assert_eq!(
        replies(&e, chat).await,
        [
            (
                "system".to_string(),
                "The chat turn stopped (exit 1). Send another message to retry.".to_string()
            ),
            (
                "system".to_string(),
                "Couldn't create the image: the reply failed before the image could be made."
                    .to_string()
            ),
        ]
    );
    assert_eq!(chat_state(&e, chat).await.0, "failed");
    assert_eq!(run_state(&e, c.run.id).await.0, "waiting");
    let (state, kind): (String, Option<String>) =
        sqlx::query_as("SELECT state, failure_kind FROM chat_image_jobs WHERE id = $1")
            .bind(job)
            .fetch_one(&e.pool)
            .await
            .unwrap();
    assert_eq!((state.as_str(), kind.as_deref()), ("failed", Some("error")));
    e.finish().await;
}

#[tokio::test]
async fn the_harness_error_is_the_failure_message() {
    let Some(e) = setup().await else { return };
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let res = TurnResult {
        is_error: true,
        error: "The model refused.".into(),
        ..TurnResult::default()
    };
    e.runner
        .finish_chat_turn(
            &e.ctx,
            &c,
            &turn,
            &res,
            0,
            None,
            None,
            ChatTurnCode::default(),
            ChatImages::default(),
        )
        .await;
    assert_eq!(
        replies(&e, chat).await,
        [("system".to_string(), "The model refused.".to_string())]
    );
    assert_eq!(chat_state(&e, chat).await.0, "failed");
    e.finish().await;
}

#[tokio::test]
async fn a_paused_run_finishes_its_turn_without_a_message() {
    let Some(e) = setup().await else { return };
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    sqlx::query("UPDATE runs SET state = 'paused' WHERE id = $1")
        .bind(c.run.id)
        .execute(&e.pool)
        .await
        .unwrap();
    let job = image_job(&e, &c, &turn, chat, "a dog").await;
    e.runner
        .finish_chat_turn(
            &e.ctx,
            &c,
            &turn,
            &TurnResult::default(),
            130,
            None,
            None,
            ChatTurnCode::default(),
            ChatImages::default(),
        )
        .await;
    assert!(replies(&e, chat).await.is_empty());
    assert_eq!(chat_state(&e, chat).await.0, "idle");
    let error: Option<String> =
        sqlx::query_scalar("SELECT error FROM chat_image_jobs WHERE id = $1")
            .bind(job)
            .fetch_one(&e.pool)
            .await
            .unwrap();
    assert_eq!(error.as_deref(), Some("stopped"));
    e.finish().await;
}

#[tokio::test]
async fn a_lost_lease_saves_nothing() {
    let Some(e) = setup().await else { return };
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let mut ctx = e.ctx.clone();
    ctx.execution = Some(Uuid::new_v4());
    e.runner
        .finish_chat_turn(
            &ctx,
            &c,
            &turn,
            &reply("lost"),
            0,
            None,
            None,
            ChatTurnCode::default(),
            ChatImages::default(),
        )
        .await;
    assert!(replies(&e, chat).await.is_empty());
    let status: String = sqlx::query_scalar("SELECT status FROM run_turns WHERE id = $1")
        .bind(turn.id)
        .fetch_one(&e.pool)
        .await
        .unwrap();
    assert_eq!(status, "running");
    e.finish().await;
}

#[tokio::test]
async fn finished_image_jobs_start_one_follow_up_turn() {
    let Some(e) = setup().await else { return };
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let done = image_job(&e, &c, &turn, chat, "a cat").await;
    let refused = image_job(&e, &c, &turn, chat, "a fight").await;
    sqlx::query("UPDATE chat_image_jobs SET state = 'done' WHERE id = $1")
        .bind(done)
        .execute(&e.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE chat_image_jobs SET state = 'failed', failure_kind = 'moderation', error = 'refused by moderation' WHERE id = $1",
    )
    .bind(refused)
    .execute(&e.pool)
    .await
    .unwrap();
    e.runner
        .finish_chat_turn(
            &e.ctx,
            &c,
            &turn,
            &reply("Making them now."),
            0,
            None,
            None,
            ChatTurnCode::default(),
            ChatImages::default(),
        )
        .await;
    assert_eq!(
        replies(&e, chat).await,
        [
            ("assistant".to_string(), "Making them now.".to_string()),
            (
                "system".to_string(),
                "The image request was refused by moderation.".to_string()
            ),
        ]
    );
    // The chat keeps working on the follow-up rather than idling.
    assert_eq!(chat_state(&e, chat).await.0, "running");
    assert_eq!(run_state(&e, c.run.id).await.0, "running");
    let (next, trigger): (Uuid, String) =
        sqlx::query_as("SELECT id, trigger FROM run_turns WHERE run_id = $1 AND seq > $2")
            .bind(c.run.id)
            .bind(turn.seq)
            .fetch_one(&e.pool)
            .await
            .unwrap();
    assert_eq!(trigger, TRIGGER_IMAGE_FOLLOWUP);
    let followups: Vec<Option<Uuid>> = sqlx::query_scalar(
        "SELECT followup_turn_id FROM chat_image_jobs WHERE turn_id = $1 ORDER BY id",
    )
    .bind(turn.id)
    .fetch_all(&e.pool)
    .await
    .unwrap();
    assert_eq!(followups, [Some(next), Some(next)]);
    assert_eq!(
        turn_ended(&e, c.run.id).await["image_followup"],
        json!(true)
    );
    e.finish().await;
}

#[tokio::test]
async fn a_turns_pushed_branches_are_kept_on_the_chat() {
    let Some(e) = setup().await else { return };
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let url = "https://example.com/r.git";
    qrepo::attach_chat_repository(&e.pool, chat, url, ".")
        .await
        .unwrap();
    qrepo::activate_chat_repository(&e.pool, chat, url)
        .await
        .unwrap();
    let work = ChatTurnCode {
        repository_branches: HashMap::from([(
            url.to_string(),
            vec!["feat/a".to_string(), "feat/b".to_string()],
        )]),
        changes: br#"[{"path":"main.go"}]"#.to_vec(),
        ..ChatTurnCode::default()
    };
    e.runner
        .finish_chat_turn(
            &e.ctx,
            &c,
            &turn,
            &reply("Pushed."),
            0,
            None,
            None,
            work,
            ChatImages::default(),
        )
        .await;
    let repo_branches: Vec<String> =
        sqlx::query_scalar("SELECT work_branches FROM chat_repositories WHERE chat_id = $1")
            .bind(chat)
            .fetch_one(&e.pool)
            .await
            .unwrap();
    assert_eq!(repo_branches, ["feat/a", "feat/b"]);
    let chat_branches: Vec<String> =
        sqlx::query_scalar("SELECT work_branches FROM chat_sessions WHERE id = $1")
            .bind(chat)
            .fetch_one(&e.pool)
            .await
            .unwrap();
    assert_eq!(chat_branches, ["feat/a", "feat/b"]);
    let changes: Option<Value> = sqlx::query_scalar(
        "SELECT code_changes FROM chat_messages WHERE session_id = $1 AND role = 'assistant'",
    )
    .bind(chat)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    assert_eq!(changes, Some(json!([{"path": "main.go"}])));
    e.finish().await;
}

/// Blobs kept in memory, by key.
#[derive(Default)]
struct MemBlobs(Mutex<HashMap<String, Vec<u8>>>);

impl MemBlobs {
    fn keys(&self) -> Vec<String> {
        self.0.lock().unwrap().keys().cloned().collect()
    }
}

impl Blobs for MemBlobs {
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

/// A runner on the test's database that stores images in `blobs`.
fn image_runner(e: &Env, blobs: Arc<MemBlobs>) -> Runner {
    let cfg = Config {
        attachment_bucket: "attachments".into(),
        ..Config::default()
    };
    let backend = Fake {
        dir: e.dir.path().join("image-work"),
        bins: HashMap::new(),
        env: None,
    };
    let mut r = Runner::new(cfg, e.pool.clone(), Arc::new(backend));
    r.blobs = Some(blobs);
    r
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

#[tokio::test]
async fn generated_images_are_bound_to_the_reply_and_its_job() {
    let Some(e) = setup().await else { return };
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let job = image_job(&e, &c, &turn, chat, "a cat").await;
    sqlx::query(
        "UPDATE chat_image_jobs SET state = 'done', outbox_files = '{cat.png}' WHERE id = $1",
    )
    .bind(job)
    .execute(&e.pool)
    .await
    .unwrap();
    let blobs = Arc::new(MemBlobs::default());
    let runner = image_runner(&e, Arc::clone(&blobs));
    let jobs = ChatImages {
        ran: true,
        direct: vec![
            DirectChatImage {
                name: "cat.png".into(),
                content_type: "image/png".into(),
                data: PNG.to_vec(),
            },
            DirectChatImage {
                name: "notes.txt".into(),
                content_type: "text/plain".into(),
                data: b"not an image".to_vec(),
            },
        ],
    };
    runner
        .finish_chat_turn(
            &e.ctx,
            &c,
            &turn,
            &reply("Here you go."),
            0,
            None,
            None,
            ChatTurnCode::default(),
            jobs,
        )
        .await;
    let keys = blobs.keys();
    assert_eq!(keys.len(), 1, "only the image is stored");
    let (att, filename, key, msg_role): (Uuid, String, String, String) = sqlx::query_as(
        "SELECT a.id, a.filename, a.blob_key, m.role FROM chat_attachments a JOIN chat_messages m ON m.id = a.message_id WHERE m.session_id = $1",
    )
    .bind(chat)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    assert_eq!(
        (filename.as_str(), msg_role.as_str()),
        ("cat.png", "assistant")
    );
    assert_eq!(key, keys[0]);
    let linked: Option<Uuid> =
        sqlx::query_scalar("SELECT attachment_id FROM chat_image_jobs WHERE id = $1")
            .bind(job)
            .fetch_one(&e.pool)
            .await
            .unwrap();
    assert_eq!(linked, Some(att));
    let library: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM library_items WHERE chat_id = $1 AND blob_key = $2 AND kind = 'image'",
    )
    .bind(chat)
    .bind(&key)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    assert_eq!(library, 1);
    let skipped: Value = sqlx::query_scalar(
        "SELECT payload FROM run_events WHERE run_id = $1 AND payload->>'state' = 'chat_images_skipped'",
    )
    .bind(c.run.id)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    assert_eq!(
        skipped["detail"],
        json!(["notes.txt: not a png, jpeg, webp or gif image"])
    );
    e.finish().await;
}

#[tokio::test]
async fn images_of_a_failed_turn_are_not_harvested() {
    let Some(e) = setup().await else { return };
    let (c, turn, _chat) = running_chat(&e, "claude-code").await;
    let blobs = Arc::new(MemBlobs::default());
    let runner = image_runner(&e, Arc::clone(&blobs));
    let jobs = ChatImages {
        ran: true,
        direct: vec![DirectChatImage {
            name: "cat.png".into(),
            content_type: "image/png".into(),
            data: PNG.to_vec(),
        }],
    };
    runner
        .finish_chat_turn(
            &e.ctx,
            &c,
            &turn,
            &TurnResult::default(),
            2,
            None,
            None,
            ChatTurnCode::default(),
            jobs,
        )
        .await;
    assert!(blobs.keys().is_empty());
    e.finish().await;
}

#[tokio::test]
async fn eval_turn_settles_and_ends_segment_without_relay() {
    let Some(mut e) = setup().await else { return };
    e.runs.model_discovery = Some(Arc::new(|harness, _key| {
        Box::pin(async move {
            let m = |id: &str| {
                Ok::<_, crate::chatmodels::DiscoverError>(vec![crate::chatmodels::Model {
                    id: id.to_owned(),
                    label: id.to_owned(),
                    default: true,
                    efforts: vec!["low".into(), "medium".into(), "high".into()],
                    ..crate::chatmodels::Model::default()
                }])
            };
            match harness.as_str() {
                "claude-code" => m("claude-sonnet-4"),
                "codex" => m("gpt-5"),
                _ => m("gemini-2.5-pro"),
            }
        })
    }));
    // Create a second persona so a reply mentioning @Other would relay in a
    // normal chat, verifying Eval Lab turns suppress relays.
    sqlx::query(
        "INSERT INTO personas (workspace_id, user_id, name, custom_instructions, is_default) \
         VALUES ($1, $2, 'Other', 'helper', false)",
    )
    .bind(e.ws)
    .bind(e.me)
    .execute(&e.pool)
    .await
    .unwrap();

    let handle = e
        .runs
        .start_eval_turn(
            e.ws,
            e.me,
            crate::runs::chat::EvalTurnInput {
                title: "Eval: no-relay".into(),
                harness: "claude-code".into(),
                model: "claude-sonnet-4".into(),
                effort: "medium".into(),
                persona_id: None,
                code_mode: Some(false),
                system_prompt: "Return concise markdown.".into(),
                prompt: "Hello benchmark".into(),
            },
        )
        .await
        .unwrap();

    sqlx::query("UPDATE runs SET state = 'running' WHERE id = $1")
        .bind(handle.run_id)
        .execute(&e.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE run_turns SET status = 'running' WHERE id = $1")
        .bind(handle.turn_id)
        .execute(&e.pool)
        .await
        .unwrap();

    let c = e.runner.load(handle.run_id).await.unwrap();
    let turn = qr::lock_turn(&e.pool, handle.turn_id)
        .await
        .unwrap()
        .unwrap();
    e.runner
        .finish_chat_turn(
            &e.ctx,
            &c,
            &turn,
            &reply("Done — @Other should not be relayed."),
            0,
            None,
            None,
            ChatTurnCode::default(),
            ChatImages::default(),
        )
        .await;

    let (state, current) = chat_state(&e, handle.chat_id).await;
    assert_eq!(state, "idle");
    assert_eq!(current, None, "eval segment should end immediately");
    assert_eq!(run_state(&e, handle.run_id).await.0, "completed");

    let turn_count: i64 = sqlx::query_scalar("SELECT count(*) FROM run_turns WHERE run_id = $1")
        .bind(handle.run_id)
        .fetch_one(&e.pool)
        .await
        .unwrap();
    assert_eq!(turn_count, 1, "no relay or follow-up turn should be queued");
    e.finish().await;
}

#[tokio::test]
async fn eval_turn_fail_chat_marks_failed_and_ends_segment() {
    let Some(mut e) = setup().await else { return };
    e.runs.model_discovery = Some(Arc::new(|harness, _key| {
        Box::pin(async move {
            let m = |id: &str| {
                Ok::<_, crate::chatmodels::DiscoverError>(vec![crate::chatmodels::Model {
                    id: id.to_owned(),
                    label: id.to_owned(),
                    default: true,
                    efforts: vec!["low".into(), "medium".into(), "high".into()],
                    ..crate::chatmodels::Model::default()
                }])
            };
            match harness.as_str() {
                "claude-code" => m("claude-sonnet-4"),
                "codex" => m("gpt-5"),
                _ => m("gemini-2.5-pro"),
            }
        })
    }));
    let handle = e
        .runs
        .start_eval_turn(
            e.ws,
            e.me,
            crate::runs::chat::EvalTurnInput {
                title: "Eval: fail".into(),
                harness: "codex".into(),
                model: "gpt-5".into(),
                effort: String::new(),
                persona_id: None,
                code_mode: Some(true),
                system_prompt: String::new(),
                prompt: "Trigger setup failure".into(),
            },
        )
        .await
        .unwrap();

    sqlx::query("UPDATE runs SET state = 'running' WHERE id = $1")
        .bind(handle.run_id)
        .execute(&e.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE run_turns SET status = 'running' WHERE id = $1")
        .bind(handle.turn_id)
        .execute(&e.pool)
        .await
        .unwrap();

    let c = e.runner.load(handle.run_id).await.unwrap();
    e.runner
        .fail_chat(&e.ctx, &c, "harness credential missing")
        .await;

    let (state, current) = chat_state(&e, handle.chat_id).await;
    assert_eq!(state, "failed");
    assert_eq!(current, None, "failed eval segment should end immediately");
    assert_eq!(run_state(&e, handle.run_id).await.0, "completed");
    let msgs = replies(&e, handle.chat_id).await;
    assert_eq!(
        msgs,
        vec![("system".into(), "harness credential missing".into())]
    );
    e.finish().await;
}

/// A node stages its outbox images beside the turn's transcript, but the
/// control plane decides: only a run frozen with image generation on gets
/// them attached, and every staged slot is gone after settlement.
#[tokio::test]
async fn node_turn_keeps_staged_images_only_when_the_run_generates_images() {
    use vesper_core::blob::{BlobError, Store};
    use vesper_node_proto::image_slot_key;

    let Some(e) = setup().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let store = Store::with_dir(dir.path(), vec!["artifacts".into(), "run-logs".into()]);
    store.ensure_buckets().await.unwrap();
    let images = NodeImageStore {
        blobs: &store,
        bucket: "artifacts",
    };
    for generates in [false, true] {
        let (c, turn, chat) = running_chat(&e, "codex").await;
        let option = if generates { "true" } else { "false" };
        sqlx::query(
            "UPDATE runs SET resolved_spec = jsonb_set(resolved_spec, '{harness_options}', \
             jsonb_build_object('image_generation', $2::text)) WHERE id = $1",
        )
        .bind(c.run.id)
        .bind(option)
        .execute(&e.pool)
        .await
        .unwrap();
        let slot = image_slot_key(&c.run.id.to_string(), &turn.id.to_string(), 0);
        let staged = b"demo.gif\0GIF89a1234";
        store
            .put(
                "run-logs",
                &slot,
                &staged[..],
                staged.len() as u64,
                "application/octet-stream",
            )
            .await
            .unwrap();
        let junk = b"notes.png\0not an image";
        let junk_slot = image_slot_key(&c.run.id.to_string(), &turn.id.to_string(), 1);
        store
            .put(
                "run-logs",
                &junk_slot,
                &junk[..],
                junk.len() as u64,
                "application/octet-stream",
            )
            .await
            .unwrap();

        let out = settle_node_chat_turn(
            &e.pool,
            e.runs.clone(),
            NodeChatTurn {
                run_id: c.run.id,
                workspace_id: c.run.workspace_id,
                turn_id: turn.id,
                final_text: "drew".into(),
                ..Default::default()
            },
            NodeSettleDeps {
                images: Some(images),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        assert!(out.replied);
        let attached: Vec<(String, String)> = sqlx::query_as(
            "SELECT a.filename, a.content_type FROM chat_attachments a \
             JOIN chat_messages m ON m.id = a.message_id \
             WHERE m.session_id = $1 AND a.source = 'generated'",
        )
        .bind(chat)
        .fetch_all(&e.pool)
        .await
        .unwrap();
        let expected = if generates {
            vec![("demo.gif".to_owned(), "image/gif".to_owned())]
        } else {
            Vec::new()
        };
        assert_eq!(attached, expected, "image_generation={option}");
        assert!(
            matches!(store.get("run-logs", &slot).await, Err(BlobError::NotFound)),
            "the staged slot is deleted (image_generation={option})"
        );
        assert!(matches!(
            store.get("run-logs", &junk_slot).await,
            Err(BlobError::NotFound)
        ));
        // Like the legacy harvest, a rejected file is named for the person.
        let skipped: Vec<serde_json::Value> = sqlx::query_scalar(
            "SELECT payload->'detail' FROM run_events \
             WHERE run_id = $1 AND payload->>'state' = 'chat_images_skipped'",
        )
        .bind(c.run.id)
        .fetch_all(&e.pool)
        .await
        .unwrap();
        let expected = if generates {
            vec![json!(["notes.png: not a png, jpeg, webp or gif image"])]
        } else {
            Vec::new()
        };
        assert_eq!(skipped, expected);
    }
    e.finish().await;
}

/// A Node Link turn's generate_image requests are made by the control
/// plane's `ChatImageWorker` after the reply settles. Settlement must leave
/// a successful turn's jobs queued for it, not fail them as never run, and
/// must not queue the image follow-up itself (the worker does, once the jobs
/// finish). A failed turn's jobs still end with it.
#[tokio::test]
async fn node_turn_leaves_queued_image_jobs_for_the_image_worker() {
    let Some(e) = setup().await else { return };
    for turn_failed in [false, true] {
        let (c, turn, chat) = running_chat(&e, "antigravity").await;
        let job = create_chat_image_job(
            &e.pool,
            &CreateChatImageJobParams {
                workspace_id: c.run.workspace_id,
                run_id: c.run.id,
                turn_id: turn.id,
                chat_id: chat,
                prompt: "an emerald silk gown at twilight".into(),
                model: "gemini-image".into(),
                harness: "gemini".into(),
                reference_roles: Vec::new(),
            },
        )
        .await
        .unwrap()
        .unwrap();

        settle_node_chat_turn(
            &e.pool,
            e.runs.clone(),
            NodeChatTurn {
                run_id: c.run.id,
                workspace_id: c.run.workspace_id,
                turn_id: turn.id,
                final_text: "I'm trying to make it now.".into(),
                error: turn_failed.then(|| "harness exited".to_owned()),
                exit_code: i32::from(turn_failed),
                ..Default::default()
            },
            NodeSettleDeps::default(),
        )
        .await
        .unwrap();

        let (state, error): (String, Option<String>) =
            sqlx::query_as("SELECT state, error FROM chat_image_jobs WHERE id = $1")
                .bind(job.id)
                .fetch_one(&e.pool)
                .await
                .unwrap();
        let followups: i64 =
            sqlx::query_scalar("SELECT count(*) FROM run_turns WHERE run_id = $1 AND trigger = $2")
                .bind(c.run.id)
                .bind(TRIGGER_IMAGE_FOLLOWUP)
                .fetch_one(&e.pool)
                .await
                .unwrap();
        if turn_failed {
            assert_eq!(state, "failed");
            assert_eq!(
                error.as_deref(),
                Some("the reply failed before the image could be made")
            );
        } else {
            assert_eq!(state, "queued", "error: {error:?}");
            assert_eq!(followups, 0, "the image worker queues the follow-up");
            let picked_up =
                crate::store::chat_image_jobs::settled_turns_with_queued_chat_image_jobs(
                    &e.pool, 3600.0, 16,
                )
                .await
                .unwrap();
            assert!(
                picked_up.contains(&(c.run.id, turn.id)),
                "the image worker must see the settled turn: {picked_up:?}"
            );
        }
    }
    e.finish().await;
}

/// A node reports the work branches each checkout pushed; settlement keeps
/// them on the chat only for a chat allowed to write repositories, and only
/// valid work-branch names, once each (as the legacy `chat_pushed_branches`).
#[tokio::test]
async fn node_turn_records_reported_work_branches_for_coding_chats() {
    let Some(e) = setup().await else { return };
    let url = "https://github.com/acme/app.git";
    for coding in [false, true] {
        let (c, turn, chat) = running_chat(&e, "codex").await;
        // Whatever the seeded persona grants, only the coding chat may write.
        let mut spec = c.run.resolved_spec.clone();
        let scopes = spec["scopes"].as_array_mut().expect("the spec's scopes");
        let mut grant = scopes[0].clone();
        scopes.retain(|s| s["scope"] != "repo:write");
        if coding {
            grant["scope"] = "repo:write".into();
            grant["mode"] = "allowed".into();
            scopes.push(grant);
        }
        sqlx::query("UPDATE runs SET resolved_spec = $2 WHERE id = $1")
            .bind(c.run.id)
            .bind(&spec)
            .execute(&e.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO chat_repositories (chat_id, repo_url, directory) VALUES ($1, $2, 'app')",
        )
        .bind(chat)
        .bind(url)
        .execute(&e.pool)
        .await
        .unwrap();
        let reported = json!({
            "state": TURN_REPOSITORY_BRANCHES_STATE,
            "branches": {url: ["fix/login-redirect", "main", "fix/login-redirect", "../evil"]},
        });
        qs::add_run_event(&e.pool, c.run.id, "lifecycle", &reported)
            .await
            .unwrap();

        settle_node_chat_turn(
            &e.pool,
            e.runs.clone(),
            NodeChatTurn {
                run_id: c.run.id,
                workspace_id: c.run.workspace_id,
                turn_id: turn.id,
                final_text: "pushed".into(),
                ..Default::default()
            },
            NodeSettleDeps::default(),
        )
        .await
        .unwrap();

        let kept: Vec<String> =
            sqlx::query_scalar("SELECT work_branches FROM chat_repositories WHERE chat_id = $1")
                .bind(chat)
                .fetch_one(&e.pool)
                .await
                .unwrap();
        let expected: Vec<String> = if coding {
            vec!["fix/login-redirect".into()]
        } else {
            Vec::new()
        };
        assert_eq!(kept, expected, "repo:write={coding}");
    }
    e.finish().await;
}

/// Records what Skill Curator would be told.
#[derive(Default)]
struct SkillSpy(Mutex<Vec<(String, Vec<String>)>>);

impl crate::engine::skill_telemetry::SkillUsageRecorder for SkillSpy {
    fn record_usage<'a>(
        &'a self,
        _workspace_id: Uuid,
        scope_type: &'a str,
        _scope_id: &'a str,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<(), AppError>> {
        self.0
            .lock()
            .unwrap()
            .push((scope_type.to_owned(), names.to_vec()));
        Box::pin(async { Ok(()) })
    }
}

/// A Node Link turn's stored tool calls tell settlement which playbooks it
/// opened, as the legacy runner's stream tracker did, so Skill Curator's
/// invocation counts keep moving after the cutover.
#[tokio::test]
async fn node_turn_records_the_skills_its_tool_calls_read() {
    let Some(e) = setup().await else { return };
    let (c, turn, _chat) = running_chat(&e, "codex").await;
    let read = json!({"input": {"file_path": ".agents/skills/deploy/SKILL.md"}});
    qs::add_run_event(&e.pool, c.run.id, "tool_call", &read)
        .await
        .unwrap();
    let spy = SkillSpy::default();

    settle_node_chat_turn(
        &e.pool,
        e.runs.clone(),
        NodeChatTurn {
            run_id: c.run.id,
            workspace_id: c.run.workspace_id,
            turn_id: turn.id,
            final_text: "deployed".into(),
            ..Default::default()
        },
        NodeSettleDeps {
            skill_usage: Some(&spy),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let recorded = spy.0.lock().unwrap().clone();
    assert!(
        recorded.contains(&("workspace".to_owned(), vec!["deploy".to_owned()])),
        "{recorded:?}"
    );
    e.finish().await;
}

/// Settling either an unanchored aside or an anchored thread bumps the parent
/// chat's revision so clients watching the parent refetch `/asides` right away.
#[tokio::test]
async fn settling_aside_and_anchored_thread_bumps_parent_chat_revision() {
    let Some(e) = setup().await else { return };
    let (_parent_ctx, _parent_turn, parent_id) = running_chat(&e, "codex").await;
    let anchor_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM chat_messages WHERE session_id = $1 ORDER BY seq LIMIT 1",
    )
    .bind(parent_id)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    let revision = |id: Uuid| {
        let pool = e.pool.clone();
        async move {
            sqlx::query_scalar::<_, i32>("SELECT revision FROM chat_sessions WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };

    for (label, anchor) in [("aside", None), ("thread", Some(anchor_id))] {
        let child = e
            .runs
            .start_chat_aside(
                e.ws,
                e.me,
                parent_id,
                &format!("question ({label})"),
                anchor,
            )
            .await
            .unwrap();
        let child_run = child.current_run_id.expect("child run");
        sqlx::query("UPDATE runs SET state = 'running' WHERE id = $1")
            .bind(child_run)
            .execute(&e.pool)
            .await
            .unwrap();
        let child_turn: Uuid = sqlx::query_scalar("SELECT id FROM run_turns WHERE run_id = $1")
            .bind(child_run)
            .fetch_one(&e.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE run_turns SET status = 'running' WHERE id = $1")
            .bind(child_turn)
            .execute(&e.pool)
            .await
            .unwrap();

        let before = revision(parent_id).await;
        settle_node_chat_turn(
            &e.pool,
            e.runs.clone(),
            NodeChatTurn {
                run_id: child_run,
                workspace_id: e.ws,
                turn_id: child_turn,
                final_text: format!("answer ({label})"),
                ..Default::default()
            },
            NodeSettleDeps::default(),
        )
        .await
        .unwrap();
        let after = revision(parent_id).await;
        assert!(
            after > before,
            "{label}: parent revision should advance on settlement ({before} -> {after})"
        );
    }

    e.finish().await;
}
