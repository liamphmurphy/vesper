//! Port of `wiki_test.go`, plus tests of the rest of `docs.go` and a database
//! test of `Service::create` against a fake [`ChatStarter`].

use std::sync::Arc;

use futures_util::future::BoxFuture;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::ChatSession;
use vesper_db::testdb;

use super::*;

#[test]
fn wiki_path_cases() {
    let long = "é".repeat(400);
    let want_long = "é".repeat(300);
    let cases: [(&str, &str, &str); 5] = [
        ("", "Rollback runbook", "Rollback runbook"),
        (
            "  Payments/Rollback runbook ",
            "ignored",
            "Payments/Rollback runbook",
        ),
        ("", "Q3 / Q4 plan [draft] #1", "Q3 Q4 plan draft 1"),
        ("", "  ", UNTITLED_TITLE),
        ("", &long, &want_long),
    ];
    for (requested, title, want) in cases {
        assert_eq!(
            wiki_path(requested, title),
            want,
            "wiki_path({requested:?}, {title:?})"
        );
    }
}

#[test]
fn wiki_body_names_its_source() {
    assert_eq!(
        wiki_body("# Plan\n\nText\n\n", "Plan", "2026-11-12"),
        "# Plan\n\nText\n\n---\n\n_Promoted from the Doc “Plan” on 2026-11-12._\n"
    );
}

#[test]
fn library_helpers() {
    assert_eq!(library_filename("Q3 / Q4: plan?"), "Q3 Q4 plan.md");
    assert_eq!(library_filename("  ...  "), "document.md");
    assert_eq!(library_filename("héllo"), "h llo.md");
    assert_eq!(library_filename(&"a".repeat(300)).len(), 203);
    assert_eq!(library_title(&"é".repeat(400)).chars().count(), 299);
    let (ws, user) = (Uuid::nil(), Uuid::nil());
    let k = library_key(ws, user, b"abc");
    assert!(
        k.ends_with("/ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
        "{k}"
    );
    assert_eq!(k, library_key(ws, user, b"abc"));
}

struct FakeChats {
    pool: PgPool,
    ws: Uuid,
}

impl ChatStarter for FakeChats {
    fn start_chat<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        input: StartChatInput,
    ) -> BoxFuture<'a, Result<ChatSession, AppError>> {
        Box::pin(async move {
            assert_eq!(ws, self.ws);
            let agent: Uuid = sqlx::query_scalar(
                "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Docs Agent', $2) RETURNING id",
            )
            .bind(ws)
            .bind(format!("docs-{}", &Uuid::new_v4().simple().to_string()[..8]))
            .fetch_one(&self.pool)
            .await
            .map_err(AppError::internal)?;
            sqlx::query_as(
                "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, space_id)
                 VALUES ($1, $2, $3, $4, 'claude', 'sonnet', $5) RETURNING *",
            )
            .bind(ws)
            .bind(input.title)
            .bind(user)
            .bind(agent)
            .bind(input.space_id)
            .fetch_one(&self.pool)
            .await
            .map_err(AppError::internal)
        })
    }
}

#[tokio::test]
async fn create_makes_a_space_chat_and_canvas() {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return,
        Err(e) => panic!("{e}"),
    };
    let ws: Uuid =
        sqlx::query_scalar("INSERT INTO workspaces (slug, name) VALUES ('dc', 'DC') RETURNING id")
            .fetch_one(&db.pool)
            .await
            .expect("ws");
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (workspace_id, email, name, initials, password_hash)
         VALUES ($1, 'dc@example.com', 'DC User', 'DU', 'hash') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .expect("user");

    // Off without a chat service.
    let off = Service::new(db.pool.clone(), None);
    assert!(off.create(ws, user, "x").await.is_err());

    let svc = Service::new(
        db.pool.clone(),
        Some(Arc::new(FakeChats {
            pool: db.pool.clone(),
            ws,
        })),
    );
    let sp = svc.ensure_space(ws, user).await.expect("space");
    assert_eq!(sp.app.as_deref(), Some(APP_NAME));
    assert_eq!(svc.ensure_space(ws, user).await.expect("again").id, sp.id);

    let (cv, chat) = svc
        .create(ws, user, "  Rollback   plan ")
        .await
        .expect("create");
    assert_eq!(cv.title, "Rollback plan");
    assert_eq!(cv.kind, "text");
    assert_eq!(cv.session_id, chat.id);
    assert_eq!(chat.space_id, Some(sp.id));
    let body: String =
        sqlx::query_scalar("SELECT body FROM chat_canvas_versions WHERE canvas_id = $1")
            .bind(cv.id)
            .fetch_one(&db.pool)
            .await
            .expect("version");
    assert_eq!(body, "# Rollback plan\n");
    let (cv, _) = svc.create(ws, user, "   ").await.expect("untitled");
    assert_eq!(cv.title, UNTITLED_TITLE);
    db.close().await;
}
