//! Tests of `chat_images.go` (the Go suite has none of its own): queueing a
//! generate_image request and the checks in front of it, against a database.

use std::sync::Arc;

use vesper_db::testdb;

use super::*;
use crate::personas::service::{self as personas, NewInput, Owner};
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::runs as q;

struct Env {
    svc: Service,
    ws: Uuid,
    user: Uuid,
    _db: testdb::TestDb,
}

async fn env() -> Option<Env> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    let pool = db.pool.clone();
    vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), |p| {
        Ok::<_, std::convert::Infallible>(p.to_string())
    })
    .await
    .unwrap();
    let me = vesper_db::identity::get_local_user(&pool)
        .await
        .unwrap()
        .unwrap();
    Some(Env {
        svc: Service::new(pool),
        ws: me.workspace_id,
        user: me.id,
        _db: db,
    })
}

impl Env {
    /// A chat whose persona may run code, with its first turn running.
    async fn coding_chat(&self, code: bool) -> (ChatSession, Uuid) {
        let p = personas::Service {
            pool: self.svc.pool.clone(),
        }
        .create(
            Owner {
                workspace_id: self.ws,
                user_id: self.user,
            },
            &NewInput {
                name: format!("coder {code} {}", Uuid::new_v4()),
                code: Some(code),
                images: Some(true),
                ..NewInput::default()
            },
        )
        .await
        .unwrap();
        let chat = self
            .svc
            .start_chat(
                self.ws,
                self.user,
                ChatInput {
                    persona_id: Some(p.id),
                    message: Some(ChatMessageInput {
                        body: "make me a thing".to_owned(),
                        ..ChatMessageInput::default()
                    }),
                    ..ChatInput::default()
                },
            )
            .await
            .unwrap();
        let run = chat.current_run_id.unwrap();
        q::set_run_state(&self.svc.pool, run, "running", None, None)
            .await
            .unwrap()
            .unwrap();
        // The runner starts the turn the chat's first message queued.
        sqlx::query("UPDATE run_turns SET status = 'running', process_started_at = now() WHERE run_id = $1 AND status = 'pending'")
            .bind(run)
            .execute(&self.svc.pool)
            .await
            .unwrap();
        (chat, run)
    }
}

impl Env {
    /// Makes the Gemini API the workspace's image engine, ready to use.
    async fn gemini_ready(&mut self) {
        self.svc.gemini_image_status = Some(Arc::new(|_| {
            Box::pin(async { ("gemini-img".to_owned(), true, String::new()) })
        }));
        self.svc
            .set_workspace_image_engine(self.ws, "gemini")
            .await
            .unwrap();
    }

    async fn library_reference(&self, kind: &str, persona: Option<Uuid>) {
        sqlx::query(
            "INSERT INTO library_items (workspace_id, user_id, title, filename, content_type, size_bytes, blob_key, reference, reference_persona_id)
             VALUES ($1, $2, 'ref', 'ref.png', 'image/png', 10, $3, $4, $5)",
        )
        .bind(self.ws)
        .bind(self.user)
        .bind(format!("k/{}", Uuid::new_v4()))
        .bind(kind)
        .bind(persona)
        .execute(&self.svc.pool)
        .await
        .unwrap();
    }
}

fn conflict(err: Result<ChatImageJob, AppError>) -> String {
    match err {
        Err(AppError::Conflict { message, .. }) => message,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn queues_an_image_with_the_engine_the_workspace_picked() {
    let Some(mut e) = env().await else { return };
    e.gemini_ready().await;
    let (chat, run) = e.coding_chat(false).await;
    let job = e
        .svc
        .queue_chat_image(e.ws, run, "  a teal fox ", &[])
        .await
        .unwrap();
    assert_eq!(job.prompt, "a teal fox");
    assert_eq!(
        (job.harness.as_str(), job.model.as_str()),
        ("gemini", "gemini-img")
    );
    assert_eq!((job.chat_id, job.run_id), (chat.id, run));
    assert_eq!(job.state, "queued");
    assert!(job.reference_roles.is_empty());

    // An image is being made: the step that makes it can't queue more.
    sqlx::query("UPDATE chat_image_jobs SET state = 'running' WHERE id = $1")
        .bind(job.id)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    let msg = conflict(e.svc.queue_chat_image(e.ws, run, "again", &[]).await);
    assert!(msg.contains("being made right now"), "{msg}");
    q::set_run_state(&e.svc.pool, run, "running", None, None)
        .await
        .unwrap();
    sqlx::query("UPDATE chat_image_jobs SET state = 'done' WHERE id = $1")
        .bind(job.id)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    e.svc
        .queue_chat_image(e.ws, run, "second", &[])
        .await
        .unwrap();
    sqlx::query("UPDATE chat_image_jobs SET state = 'done'")
        .execute(&e.svc.pool)
        .await
        .unwrap();
    // The per-turn cap counts finished jobs too.
    let msg = conflict(e.svc.queue_chat_image(e.ws, run, "third", &[]).await);
    assert!(msg.contains("at most 2 images"), "{msg}");
}

#[tokio::test]
async fn checks_the_prompt_references_run_and_capability() {
    let Some(mut e) = env().await else { return };
    e.gemini_ready().await;
    let (chat, run) = e.coding_chat(false).await;
    for prompt in [
        "   ".to_owned(),
        "x".repeat(MAX_CHAT_IMAGE_PROMPT_RUNES + 1),
    ] {
        let err = e.svc.queue_chat_image(e.ws, run, &prompt, &[]).await;
        assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");
    }
    let err = e
        .svc
        .queue_chat_image(e.ws, run, "p", &["robot".into()])
        .await;
    assert!(matches!(err, Err(AppError::Invalid { .. })), "{err:?}");

    // References must exist in the person's Library.
    let msg = conflict(
        e.svc
            .queue_chat_image(e.ws, run, "p", &["persona".into()])
            .await,
    );
    assert!(msg.contains("no reference image of you"), "{msg}");
    let msg = conflict(
        e.svc
            .queue_chat_image(e.ws, run, "p", &["person".into()])
            .await,
    );
    assert!(msg.contains("hasn't set a reference image"), "{msg}");
    e.library_reference("self", None).await;
    e.library_reference("persona", chat.persona_id).await;
    let mut conn = e.svc.pool.acquire().await.unwrap();
    let refs = chat_references(&mut conn, &chat).await.unwrap();
    assert_eq!(refs.len(), 2);
    drop(conn);
    let both = [
        "persona".to_owned(),
        "person".to_owned(),
        "persona".to_owned(),
    ];
    let job = e.svc.queue_chat_image(e.ws, run, "p", &both).await.unwrap();
    assert_eq!(job.reference_roles, ["persona", "person"]);

    // A persona that can't make images.
    sqlx::query("UPDATE personas SET can_generate_images = false WHERE id = $1")
        .bind(chat.persona_id)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    let msg = conflict(e.svc.queue_chat_image(e.ws, run, "p", &[]).await);
    assert!(msg.contains("can't generate images"), "{msg}");
    let mut conn = e.svc.pool.acquire().await.unwrap();
    assert!(!chat_images_on(&mut conn, &chat).await.unwrap());
}

#[tokio::test]
async fn refuses_outside_an_answering_chat_turn() {
    let Some(mut e) = env().await else { return };
    e.gemini_ready().await;
    let (_, run) = e.coding_chat(false).await;
    // Codex draws its own images.
    sqlx::query("UPDATE runs SET harness = 'codex' WHERE id = $1")
        .bind(run)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    let msg = conflict(e.svc.queue_chat_image(e.ws, run, "p", &[]).await);
    assert!(msg.contains("This chat runs on Codex"), "{msg}");
    sqlx::query("UPDATE runs SET harness = 'claude-code' WHERE id = $1")
        .bind(run)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    // The follow-up turn reacts to images; it can't ask for more.
    sqlx::query("UPDATE run_turns SET trigger = $2 WHERE run_id = $1")
        .bind(run)
        .bind(TRIGGER_IMAGE_FOLLOWUP)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    let msg = conflict(e.svc.queue_chat_image(e.ws, run, "p", &[]).await);
    assert!(msg.contains("react to the images"), "{msg}");
    // No turn is running.
    sqlx::query("UPDATE run_turns SET status = 'done' WHERE run_id = $1")
        .bind(run)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    let msg = conflict(e.svc.queue_chat_image(e.ws, run, "p", &[]).await);
    assert!(msg.contains("only works while you are answering"), "{msg}");
    q::set_run_state(&e.svc.pool, run, "waiting", None, None)
        .await
        .unwrap()
        .unwrap();
    let msg = conflict(e.svc.queue_chat_image(e.ws, run, "p", &[]).await);
    assert!(msg.contains("only works while you are answering"), "{msg}");
}

#[tokio::test]
async fn reports_why_no_engine_can_make_the_image() {
    let Some(e) = env().await else { return };
    let (_, run) = e.coding_chat(false).await;
    // No Gemini provider, and no harness is connected in a bare test service.
    let msg = conflict(e.svc.queue_chat_image(e.ws, run, "p", &[]).await);
    assert!(
        msg.starts_with("Image generation isn't available: "),
        "{msg}"
    );
    assert!(
        msg.contains("Settings → Workspace → Media providers"),
        "{msg}"
    );
}
