//! Tests of `chat_svg.go` (Go `chat_svg_test.go`), plus the capability checks
//! against a database.

use vesper_db::testdb;

use super::*;
use crate::personas::service::{self as personas, NewInput, Owner};
use crate::runs::Service;
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::chat as qc;
use uuid::Uuid;

#[test]
fn svg_fence_rewrite() {
    for (input, want) in [
        ("```svg-image\n<svg/>\n```", "```svg\n<svg/>\n```"),
        ("> ~~~~ SVG-Image title=x\n", "> ~~~~ svg title=x\n"),
        ("- ```svg-image\n", "- ```svg\n"),
        ("```svg\n```", "```svg\n```"),
        ("an svg-image fence", "an svg-image fence"),
        ("```svg-images\n```", "```svg-images\n```"),
        (
            "```svg-steps\n<svg/>\n1. a\n```",
            "```svg\n<svg/>\n1. a\n```",
        ),
    ] {
        assert_eq!(rewrite_svg_fences(input), want, "{input:?}");
    }
}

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
    async fn chat_with(&self, svg: bool, workflows: bool) -> ChatSession {
        let p = personas::Service {
            pool: self.svc.pool.clone(),
        }
        .create(
            Owner {
                workspace_id: self.ws,
                user_id: self.user,
            },
            &NewInput {
                name: format!("p{svg}{workflows}"),
                svg: Some(svg),
                workflows: Some(workflows),
                ..NewInput::default()
            },
        )
        .await
        .unwrap();
        self.svc
            .start_chat(
                self.ws,
                self.user,
                ChatInput {
                    persona_id: Some(p.id),
                    message: Some(ChatMessageInput {
                        body: "hi".to_owned(),
                        ..ChatMessageInput::default()
                    }),
                    ..ChatInput::default()
                },
            )
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn speaker_capabilities_gate_svg_and_workflows() {
    let Some(e) = env().await else { return };
    let mut conn = e.svc.pool.acquire().await.unwrap();
    let on = e.chat_with(true, true).await;
    assert!(speaker_can_create_svgs(&mut conn, &on).await.unwrap());
    assert!(speaker_can_create_workflows(&mut conn, &on).await.unwrap());
    let off = e.chat_with(false, false).await;
    assert!(!speaker_can_create_svgs(&mut conn, &off).await.unwrap());
    assert!(!speaker_can_create_workflows(&mut conn, &off).await.unwrap());

    // A chat with no persona (the built-in Assistant) can't.
    let mut bare = off.clone();
    bare.persona_id = None;
    bare.speaker_persona_id = None;
    assert!(!speaker_can_create_svgs(&mut conn, &bare).await.unwrap());
    assert!(!chat_can_draw_svgs(&mut conn, &bare).await.unwrap());
    // A deleted persona can't either.
    let mut gone = off.clone();
    gone.persona_id = Some(Uuid::new_v4());
    assert!(!speaker_can_create_svgs(&mut conn, &gone).await.unwrap());
}

#[tokio::test]
async fn gate_svg_fences_follows_the_speaker() {
    let Some(e) = env().await else { return };
    let mut conn = e.svc.pool.acquire().await.unwrap();
    let body = "x\n```svg-image\n<svg/>\n```\n";
    let on = e.chat_with(true, false).await;
    assert_eq!(gate_svg_fences(&mut conn, &on, body).await.unwrap(), body);
    let off = e.chat_with(false, false).await;
    assert_eq!(
        gate_svg_fences(&mut conn, &off, body).await.unwrap(),
        "x\n```svg\n<svg/>\n```\n"
    );
    // Nothing to gate: no database read is needed.
    assert_eq!(
        gate_svg_fences(&mut conn, &off, "plain").await.unwrap(),
        "plain"
    );
}

#[tokio::test]
async fn a_learning_tutor_chat_always_draws() {
    let Some(e) = env().await else { return };
    let mut conn = e.svc.pool.acquire().await.unwrap();
    let chat = e.chat_with(false, false).await;
    // A hidden chat that tutors a course draws whichever persona it has.
    let mut hidden = chat.clone();
    hidden.hidden = true;
    assert!(!chat_can_draw_svgs(&mut conn, &hidden).await.unwrap());
    sqlx::query(
        "INSERT INTO learning_courses (workspace_id, user_id, chat_id, topic, level, minutes_budget) VALUES ($1, $2, $3, 'Rust', 'new', 30)",
    )
    .bind(e.ws)
    .bind(e.user)
    .bind(chat.id)
    .execute(&mut *conn)
    .await
    .unwrap();
    assert!(chat_can_draw_svgs(&mut conn, &hidden).await.unwrap());
    // Not hidden: the course doesn't matter.
    assert!(!chat_can_draw_svgs(&mut conn, &chat).await.unwrap());
    let _ = qc::get_chat_session(&mut *conn, chat.id, e.ws)
        .await
        .unwrap();
}
