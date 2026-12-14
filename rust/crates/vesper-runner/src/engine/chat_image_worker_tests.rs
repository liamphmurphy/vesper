//! Tests for `chat_image_worker.rs`: the image jobs of a chat turn settled
//! on the Node Link path, run by the control plane.

use std::sync::Arc;

use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;
use crate::engine::chat_images::tests::{
    FakeMedia, FakeMediaService, MemStore, PNG, events, job_row, queue_job, running_chat,
};
use crate::engine::chat_images::{MediaError, MediaErrorKind, MediaImage};
use crate::engine::test_support::{Env, setup};
use crate::store::chat::AppendChatMessageParams;

/// Settles a running turn the way `persist_turn_completion` does on the Node
/// Link path: the turn is done, its reply stored, the run waiting on the
/// person and the chat idle. Returns the reply's id.
async fn settle(e: &Env, run: Uuid, turn: Uuid, chat: Uuid, reply: &str) -> Uuid {
    qr::finish_turn(&e.pool, turn, Some(0), None, &json!({}))
        .await
        .unwrap();
    let msg = qc::append_chat_message(
        &e.pool,
        &AppendChatMessageParams {
            session_id: chat,
            role: "assistant".into(),
            body_md: reply.into(),
            harness: Some("claude-code".into()),
            model: None,
            run_id: Some(run),
            run_turn_id: Some(turn),
            context_refs: json!([]),
            citations: json!([]),
            usage: None,
            persona_id: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    sqlx::query("UPDATE runs SET state = 'waiting', wait_reason = 'human_reply' WHERE id = $1")
        .bind(run)
        .execute(&e.pool)
        .await
        .unwrap();
    qc::set_chat_run_state(&e.pool, chat, Some(run), "idle")
        .await
        .unwrap();
    msg.id
}

/// A worker on the test's database with `store` and, when given, `media`.
fn worker(e: &Env, store: &Arc<MemStore>, media: Option<Arc<FakeMedia>>) -> ChatImageWorker {
    let mut w = ChatImageWorker::new(e.pool.clone());
    w.blobs = Some(store.clone());
    w.attachments = Some(store.clone());
    w.attachment_bucket = "artifacts".into();
    w.media = media.map(|m| Arc::new(FakeMediaService(m)) as Arc<dyn ImageMedia>);
    w
}

fn made() -> Arc<FakeMedia> {
    FakeMedia::new(Ok(MediaImage {
        data: PNG.to_vec(),
        filename_ext: String::new(),
        model: "gemini-img".into(),
    }))
}

/// The run's turns' triggers, by seq.
async fn triggers(e: &Env, run: Uuid) -> Vec<String> {
    sqlx::query_scalar("SELECT trigger FROM run_turns WHERE run_id = $1 ORDER BY seq")
        .bind(run)
        .fetch_all(&e.pool)
        .await
        .unwrap()
}

async fn system_messages(e: &Env, chat: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT body_md FROM chat_messages WHERE session_id = $1 AND role = 'system' ORDER BY seq",
    )
    .bind(chat)
    .fetch_all(&e.pool)
    .await
    .unwrap()
}

// A settled turn's queued Gemini job is made in-process, stored, attached to
// the turn's reply and kept in the Library; the job is done and linked; one
// image_followup turn is queued with the run working again; a second pass
// finds nothing to do.
#[tokio::test]
async fn a_settled_turns_gemini_job_is_made_attached_and_followed_up() {
    let Some(e) = setup().await else { return };
    let store = Arc::new(MemStore::default());
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let job = queue_job(&e, &c, &turn, chat, "gemini", &[]).await;
    let reply = settle(&e, c.run.id, turn.id, chat, "Here you go").await;
    let fake = made();
    let w = worker(&e, &store, Some(Arc::clone(&fake)));

    assert_eq!(w.tick(&CancellationToken::new()).await, 1);

    let row = job_row(&e, job).await;
    let name = format!("gemini-{}.png", &job.to_string()[..8]);
    assert_eq!(row.state, "done", "{row:?}");
    assert_eq!(row.outbox_files, vec![name.clone()]);
    assert_eq!(
        row.codex_session_id.as_deref(),
        Some(CONTROL_PLANE_IMAGE_SESSION)
    );
    let att = row
        .attachment_id
        .expect("the job is linked to its attachment");
    let (msg, key, filename): (Option<Uuid>, String, String) =
        sqlx::query_as("SELECT message_id, blob_key, filename FROM chat_attachments WHERE id = $1")
            .bind(att)
            .fetch_one(&e.pool)
            .await
            .unwrap();
    assert_eq!((msg, filename.as_str()), (Some(reply), name.as_str()));
    assert_eq!(
        store.0.lock().unwrap().get(&key).cloned(),
        Some(PNG.to_vec())
    );
    let kept: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM library_items WHERE blob_key = $1 AND message_id = $2",
    )
    .bind(&key)
    .bind(reply)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    assert_eq!(kept, 1);
    let req = fake.requests.lock().unwrap()[0].clone();
    assert_eq!(
        (req.prompt.as_str(), req.model.as_str()),
        ("a red fox", "img-model")
    );

    // The follow-up.
    assert_eq!(
        triggers(&e, c.run.id).await,
        vec!["comment", "image_followup"]
    );
    let follow: Uuid = sqlx::query_scalar(
        "SELECT id FROM run_turns WHERE run_id = $1 AND trigger = 'image_followup'",
    )
    .bind(c.run.id)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    assert_eq!(row.followup_turn_id, Some(follow));
    let (run_state, chat_state): (String, String) = sqlx::query_as(
        "SELECT r.state, s.state FROM runs r, chat_sessions s WHERE r.id = $1 AND s.id = $2",
    )
    .bind(c.run.id)
    .bind(chat)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    assert_eq!(
        (run_state.as_str(), chat_state.as_str()),
        ("running", "running")
    );
    let followups = qi::chat_image_jobs_for_followup(&e.pool, Some(follow))
        .await
        .unwrap();
    assert_eq!(followups.len(), 1);
    assert_eq!(followups[0].attachment_id, Some(att));

    // Events like the legacy runner's, without the prompt.
    let calls = events(&e, c.run.id, "tool_call").await;
    let results = events(&e, c.run.id, "tool_result").await;
    assert_eq!((calls.len(), results.len()), (1, 1));
    assert_eq!(results[0]["is_error"], false);
    for ev in calls.iter().chain(&results) {
        assert!(!ev.to_string().contains("red fox"), "{ev}");
    }
    assert!(system_messages(&e, chat).await.is_empty());

    // Idempotent.
    assert_eq!(w.tick(&CancellationToken::new()).await, 0);
    assert_eq!(w.recover().await, 0);
    assert_eq!(triggers(&e, c.run.id).await.len(), 2);
    e.finish().await;
}

// A job on an engine that needs a harness process in the run's VM fails with
// a short reason, the person is told, and the follow-up still tells the
// assistant. A moderation refusal from Gemini is recorded as one.
#[tokio::test]
async fn a_non_gemini_job_fails_with_a_reason_and_still_gets_a_followup() {
    let Some(e) = setup().await else { return };
    let store = Arc::new(MemStore::default());
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let codex = queue_job(&e, &c, &turn, chat, "codex", &[]).await;
    let refused = queue_job(&e, &c, &turn, chat, "gemini", &[]).await;
    settle(&e, c.run.id, turn.id, chat, "Making them").await;
    let fake = FakeMedia::new(Err(MediaError {
        kind: MediaErrorKind::Filtered,
        message: "blocked".into(),
    }));
    let w = worker(&e, &store, Some(fake));

    assert_eq!(w.tick(&CancellationToken::new()).await, 1);

    let row = job_row(&e, codex).await;
    assert_eq!(row.state, "failed");
    assert_eq!(row.failure_kind.as_deref(), Some("error"));
    assert_eq!(
        row.error.as_deref(),
        Some(
            "Codex image generation isn't available on this runner yet; use the Gemini API instead"
        )
    );
    let row = job_row(&e, refused).await;
    assert_eq!(
        (row.failure_kind.as_deref(), row.error.as_deref()),
        (Some("moderation"), Some("rejected by moderation: blocked"))
    );
    let mut notices = system_messages(&e, chat).await;
    notices.sort();
    assert_eq!(
        notices,
        vec![
            "Couldn't create the image: Codex image generation isn't available on this runner yet; use the Gemini API instead.".to_string(),
            "The image request was rejected by moderation: blocked.".to_string(),
        ]
    );
    let results = events(&e, c.run.id, "tool_result").await;
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|r| r["is_error"] == true));
    assert_eq!(
        triggers(&e, c.run.id).await,
        vec!["comment", "image_followup"]
    );
    assert!(job_row(&e, codex).await.followup_turn_id.is_some());
    assert!(store.keys().is_empty());
    e.finish().await;
}

// A job a dead worker left running (no live worker holds its turn's lock)
// fails as interrupted, the person is told, and the turn gets its follow-up.
// While a worker holds the turn, its running job is left alone.
#[tokio::test]
async fn recovery_fails_interrupted_jobs_and_queues_the_followup() {
    let Some(e) = setup().await else { return };
    let store = Arc::new(MemStore::default());
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let job = queue_job(&e, &c, &turn, chat, "gemini", &[]).await;
    settle(&e, c.run.id, turn.id, chat, "On it").await;
    // Claimed, then the worker died.
    assert!(qi::claim_chat_image_job(&e.pool, job).await.unwrap());
    let w = worker(&e, &store, Some(made()));

    // A live worker holds the turn: nothing is recovered.
    let mut holder = e.pool.acquire().await.unwrap().detach();
    sqlx::query("SELECT pg_advisory_lock($1, hashtext(($2::uuid)::text))")
        .bind(CHAT_IMAGE_TURN_LOCK_CLASS)
        .bind(turn.id)
        .execute(&mut holder)
        .await
        .unwrap();
    assert_eq!(w.recover().await, 0);
    assert_eq!(job_row(&e, job).await.state, "running");
    // Nor does a pass take the turn (its job isn't queued anyway).
    assert_eq!(w.tick(&CancellationToken::new()).await, 0);

    // The holder's session ends, as when its process dies. `close` returns
    // once Terminate is sent, before the backend has released the lock, so
    // wait for Postgres to drop it.
    holder.close().await.unwrap();
    let mut recovered = 0;
    for _ in 0..100 {
        recovered = w.recover().await;
        if recovered != 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(recovered, 1);
    let row = job_row(&e, job).await;
    assert_eq!(
        (
            row.state.as_str(),
            row.error.as_deref(),
            row.failure_kind.as_deref()
        ),
        ("failed", Some("interrupted"), Some("error"))
    );
    assert!(row.followup_turn_id.is_some());
    assert_eq!(
        system_messages(&e, chat).await,
        vec!["Couldn't create the image: interrupted.".to_string()]
    );
    assert_eq!(
        triggers(&e, c.run.id).await,
        vec!["comment", "image_followup"]
    );
    assert_eq!(w.recover().await, 0);
    e.finish().await;
}

// The worker waits for the settlement: a turn still running, or done
// without a reply yet (within the grace period), keeps its jobs queued. A
// stopped run's jobs fail as stopped, quietly, with no follow-up. Jobs the
// legacy runner left (unmarked) never get one either.
#[tokio::test]
async fn unsettled_and_stopped_turns() {
    let Some(e) = setup().await else { return };
    let store = Arc::new(MemStore::default());
    let w = worker(&e, &store, Some(made()));

    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let job = queue_job(&e, &c, &turn, chat, "gemini", &[]).await;
    assert_eq!(w.tick(&CancellationToken::new()).await, 0);
    qr::finish_turn(&e.pool, turn.id, Some(0), None, &json!({}))
        .await
        .unwrap();
    assert_eq!(w.tick(&CancellationToken::new()).await, 0, "no reply yet");
    assert_eq!(job_row(&e, job).await.state, "queued");

    // The run was stopped once the reply was stored.
    settle(&e, c.run.id, turn.id, chat, "ok").await;
    sqlx::query("UPDATE runs SET state = 'cancelled' WHERE id = $1")
        .bind(c.run.id)
        .execute(&e.pool)
        .await
        .unwrap();
    assert_eq!(w.tick(&CancellationToken::new()).await, 1);
    let row = job_row(&e, job).await;
    assert_eq!(
        (row.state.as_str(), row.error.as_deref()),
        ("failed", Some("stopped"))
    );
    assert!(row.followup_turn_id.is_none());
    assert!(system_messages(&e, chat).await.is_empty());
    assert!(events(&e, c.run.id, "tool_call").await.is_empty());
    assert_eq!(triggers(&e, c.run.id).await, vec!["comment"]);
    assert_eq!(w.recover().await, 0);

    // A legacy-settled turn's finished jobs are not the worker's.
    let (c, turn, chat) = running_chat(&e, "claude-code").await;
    let legacy = queue_job(&e, &c, &turn, chat, "gemini", &[]).await;
    settle(&e, c.run.id, turn.id, chat, "ok").await;
    sqlx::query("UPDATE chat_image_jobs SET state = 'failed', error = 'x', failure_kind = 'error' WHERE id = $1")
        .bind(legacy)
        .execute(&e.pool)
        .await
        .unwrap();
    assert_eq!(w.recover().await, 0);
    assert_eq!(triggers(&e, c.run.id).await, vec!["comment"]);
    e.finish().await;
}
