//! Tests of `handoff_artifacts.go`. Go's `handoff_artifacts_test.go` covers
//! the rendering half, which was ported with it into `handoff_tests.rs`; what
//! is here is `loadHandoffContext`, against a database.

use std::sync::Arc;

use vesper_db::testdb;

use super::*;
use crate::personas::service::{self as personas, NewInput, Owner};
use crate::runs::Service;
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::runs::handoff::{HandoffMessage, render_handoff};
use crate::store::models::ChatSession;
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
    async fn canvas(&self, chat: Uuid, title: &str, minutes_ago: i32, versions: &[&str]) -> Uuid {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_canvases (session_id, kind, title, updated_at)
             VALUES ($1, 'text', $2, now() - make_interval(mins => $3)) RETURNING id",
        )
        .bind(chat)
        .bind(title)
        .bind(minutes_ago)
        .fetch_one(&self.svc.pool)
        .await
        .unwrap();
        for (i, body) in versions.iter().enumerate() {
            sqlx::query(
                "INSERT INTO chat_canvas_versions (canvas_id, seq, body, author_type, author_id)
                 VALUES ($1, $2, $3, 'user', $4)",
            )
            .bind(id)
            .bind(i as i32 + 1)
            .bind(body)
            .bind(self.user)
            .execute(&self.svc.pool)
            .await
            .unwrap();
        }
        id
    }

    async fn image(&self, chat: Uuid, run: Uuid, prompt: &str, state: &str, secs_ago: i32) {
        let turn: Uuid = sqlx::query_scalar("SELECT id FROM run_turns WHERE run_id = $1 LIMIT 1")
            .bind(run)
            .fetch_one(&self.svc.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO chat_image_jobs (workspace_id, run_id, turn_id, chat_id, prompt, model, harness, state, created_at)
             VALUES ($1, $2, $3, $4, $5, 'm', 'codex', $6, now() - make_interval(secs => $7))",
        )
        .bind(self.ws)
        .bind(run)
        .bind(turn)
        .bind(chat)
        .bind(prompt)
        .bind(state)
        .bind(secs_ago)
        .execute(&self.svc.pool)
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn an_empty_chat_has_no_extra_context() {
    let Some(e) = env().await else { return };
    let (chat, _) = e.coding_chat(false).await;
    let mut conn = e.svc.pool.acquire().await.unwrap();
    assert_eq!(
        load_handoff_context(&mut conn, chat.id).await.unwrap(),
        HandoffContext::default()
    );
}

#[tokio::test]
async fn loads_canvases_oldest_first_with_the_newest_inline() {
    let Some(e) = env().await else { return };
    let (chat, _) = e.coding_chat(false).await;
    let old = e.canvas(chat.id, "Plan", 30, &["v1", "v2"]).await;
    let new = e
        .canvas(chat.id, "Mockup", 5, &["first", "second", "third"])
        .await;
    let mid = e.canvas(chat.id, "Notes", 10, &["n"]).await;
    // Another chat's canvases don't leak in.
    let (other, _) = e.coding_chat(false).await;
    e.canvas(other.id, "Elsewhere", 1, &["x"]).await;

    // Through the stand-in trait, as `chat` calls it.
    let loader: Arc<dyn HandoffArtifacts> = Arc::new(HandoffArtifactLoader);
    let mut conn = e.svc.pool.acquire().await.unwrap();
    let hc = loader
        .load_handoff_context(&mut conn, chat.id)
        .await
        .unwrap();
    let ids: Vec<&str> = hc.canvases.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, [old.to_string(), mid.to_string(), new.to_string()]);
    assert_eq!(hc.canvases[0].title, "Plan");
    assert_eq!(
        (hc.canvases[0].version, hc.canvases[0].body.as_str()),
        (2, "")
    );
    assert_eq!(
        (hc.canvases[1].version, hc.canvases[1].body.as_str()),
        (1, "")
    );
    // Only the newest canvas shows its latest version's body.
    assert_eq!(
        (hc.canvases[2].version, hc.canvases[2].body.as_str()),
        (3, "third")
    );
    assert_eq!(hc.canvases[2].kind, "text");
    assert!(hc.image_prompts.is_empty());
}

#[tokio::test]
async fn keeps_only_the_ten_newest_canvases() {
    let Some(e) = env().await else { return };
    let (chat, _) = e.coding_chat(false).await;
    for n in 0..12 {
        e.canvas(chat.id, &format!("c{n}"), 100 - n, &["body"])
            .await;
    }
    let mut conn = e.svc.pool.acquire().await.unwrap();
    let hc = load_handoff_context(&mut conn, chat.id).await.unwrap();
    let titles: Vec<&str> = hc.canvases.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(
        titles,
        ["c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11"]
    );
}

#[tokio::test]
async fn loads_the_newest_finished_image_prompts() {
    let Some(e) = env().await else { return };
    let (chat, run) = e.coding_chat(false).await;
    for n in 0..7 {
        e.image(chat.id, run, &format!("fox {n}"), "done", 100 - n)
            .await;
    }
    e.image(chat.id, run, "unfinished", "running", 1).await;
    e.image(chat.id, run, "queued", "queued", 1).await;
    let mut conn = e.svc.pool.acquire().await.unwrap();
    let hc = load_handoff_context(&mut conn, chat.id).await.unwrap();
    assert_eq!(
        hc.image_prompts,
        ["fox 6", "fox 5", "fox 4", "fox 3", "fox 2"]
    );

    // And it reaches the handoff prompt a fresh segment gets.
    let h = [HandoffMessage {
        seq: 1,
        role: "user".into(),
        body: "draw".into(),
        ..HandoffMessage::default()
    }];
    let out = render_handoff(&h, 1, 0, &hc, "again");
    assert!(out.contains("1. fox 6\n2. fox 5"), "{out}");
}
