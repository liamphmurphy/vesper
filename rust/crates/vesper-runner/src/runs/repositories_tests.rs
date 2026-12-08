//! Tests for `SetChatRepository` (the Go tests live in the `runner` and
//! `httpapi` packages and move with them).

use vesper_db::testdb;

use super::*;
use crate::personas::service as personas;
use crate::runs::chat::ChatInput;
use crate::store::chat as qc;

async fn chat_with_persona(
    code: bool,
) -> Option<(Service, Uuid, Uuid, ChatSession, testdb::TestDb)> {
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
    let ps = personas::Service { pool: pool.clone() };
    let persona = ps
        .create(
            personas::Owner {
                workspace_id: me.workspace_id,
                user_id: me.id,
            },
            &personas::NewInput {
                name: "Pair".to_owned(),
                code: Some(code),
                ..personas::NewInput::default()
            },
        )
        .await
        .unwrap();
    let svc = Service::new(pool);
    let chat = svc
        .start_chat(
            me.workspace_id,
            me.id,
            ChatInput {
                persona_id: Some(persona.id),
                ..ChatInput::default()
            },
        )
        .await
        .unwrap();
    Some((svc, me.workspace_id, me.id, chat, db))
}

#[tokio::test]
async fn set_chat_repository_attaches_and_activates() {
    let Some((svc, ws, user, chat, _db)) = chat_with_persona(true).await else {
        return;
    };
    let out = svc
        .set_chat_repository(ws, user, chat.id, "acme/alpha", None)
        .await
        .unwrap();
    assert_eq!(
        out.repo_url.as_deref(),
        Some("https://github.com/acme/alpha.git")
    );
    assert!(out.pending_repo_url.is_none());

    // A second repository attaches next to the first and becomes active.
    let out = svc
        .set_chat_repository(ws, user, chat.id, "https://github.com/acme/beta.git", None)
        .await
        .unwrap();
    assert_eq!(
        out.repo_url.as_deref(),
        Some("https://github.com/acme/beta.git")
    );
    let dirs: Vec<String> = sqlx::query_scalar(
        "SELECT directory FROM chat_repositories WHERE chat_id = $1 ORDER BY directory",
    )
    .bind(chat.id)
    .fetch_all(&svc.pool)
    .await
    .unwrap();
    assert_eq!(
        dirs,
        [
            ".vesper-run/repos/acme/alpha",
            ".vesper-run/repos/acme/beta"
        ]
    );

    // Selecting the first again reuses its checkout.
    let out = svc
        .set_chat_repository(ws, user, chat.id, "acme/alpha", None)
        .await
        .unwrap();
    assert_eq!(
        out.repo_url.as_deref(),
        Some("https://github.com/acme/alpha.git")
    );
}

#[tokio::test]
async fn set_chat_repository_queues_during_a_turn_and_checks_the_run() {
    let Some((svc, ws, user, chat, _db)) = chat_with_persona(true).await else {
        return;
    };
    let run = Uuid::new_v4();
    qc::set_chat_run_state(&svc.pool, chat.id, None, "running")
        .await
        .unwrap();
    // A browser change queues until the turn ends.
    let out = svc
        .set_chat_repository(ws, user, chat.id, "acme/alpha", None)
        .await
        .unwrap();
    assert_eq!(
        out.pending_repo_url.as_deref(),
        Some("https://github.com/acme/alpha.git")
    );
    assert!(out.repo_url.is_none());

    // A tool call from a run that isn't answering the chat is refused.
    let err = svc
        .set_chat_repository(ws, user, chat.id, "acme/alpha", Some(run))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no longer answering"), "{err}");
}

#[tokio::test]
async fn set_chat_repository_needs_a_coding_persona() {
    let Some((svc, ws, user, chat, _db)) = chat_with_persona(false).await else {
        return;
    };
    let err = svc
        .set_chat_repository(ws, user, chat.id, "acme/alpha", None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("cannot write code"), "{err}");
    let err = svc
        .set_chat_repository(ws, Uuid::new_v4(), chat.id, "acme/alpha", None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not found"), "{err}");
}
