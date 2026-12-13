//! DB-backed HTTP tests for the ⌘K palette search, `GET /api/v1/search`
//! (`routes/palette_search.rs`). The native palette decodes the body as the
//! OpenAPI `search` response, so these pin its shape as well as its hits.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;
use vesper_core::blob;
use vesper_db::testdb::{self, TestDb};
use vesper_http::{AppState, router, session};
use vesper_realtime::hub::Hub;

struct Fixture {
    db: TestDb,
    state: AppState,
    _blobs: tempfile::TempDir,
}

async fn fixture() -> Option<Fixture> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => {
            eprintln!("skipping: {e}");
            return None;
        }
        Err(e) => panic!("{e}"),
    };
    let opts = vesper_db::seed::Options {
        user_name: "Liam".into(),
        ..Default::default()
    };
    vesper_db::seed::run(&db.pool, &opts, vesper_core::auth::hash_password)
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let blobs = Arc::new(blob::Store::with_dir(dir.path(), vec!["artifacts".into()]));
    blobs.ensure_buckets().await.unwrap();
    let state = AppState::new(db.pool.clone(), Hub::new(), blobs, "test-version");
    Some(Fixture {
        db,
        state,
        _blobs: dir,
    })
}

async fn sign_in(app: &Router, f: &Fixture) -> String {
    let code = session::new_sign_in_code(&f.db.pool).await.unwrap();
    let req = Request::builder()
        .uri(format!("/api/v1/sign-in?code={code}"))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    resp.headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with("vesper_session="))
        .map(|v| v.split(';').next().unwrap().to_owned())
        .expect("session cookie")
}

async fn call(
    app: &Router,
    method: Method,
    path: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header(header::COOKIE, cookie);
    let body = match body {
        Some(v) => {
            b = b.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn user_ids(f: &Fixture) -> (Uuid, Uuid) {
    sqlx::query_as("SELECT workspace_id, id FROM users LIMIT 1")
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

fn kinds(body: &Value) -> Vec<String> {
    body["hits"]
        .as_array()
        .unwrap_or_else(|| panic!("hits is not an array: {body}"))
        .iter()
        .map(|h| {
            let t = &h["target"];
            match (t["kind"].as_str(), t["artifact_type"].as_str()) {
                (Some("artifact"), Some("note")) => "page".to_owned(),
                (Some(k), _) => k.to_owned(),
                _ => panic!("hit without target.kind: {h}"),
            }
        })
        .collect()
}

#[tokio::test]
async fn search_returns_hits_and_counts_across_palette_types() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (ws, user) = user_ids(&f).await;

    let (st, _) = call(
        &app,
        Method::POST,
        "/api/v1/knowledge/pages",
        &cookie,
        Some(json!({ "path": "Notes/Zephyr plans", "body_md": "# Zephyr plans\nship the zephyr" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let space_id: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_spaces (workspace_id, user_id, name) VALUES ($1, $2, 'Zephyr launch') RETURNING id",
    )
    .bind(ws)
    .bind(user)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();

    let (st, body) = call(&app, Method::GET, "/api/v1/search?q=zephyr", &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    // The palette decodes an object; a bare [hits, counts] array fails it.
    assert!(body.is_object(), "expected {{hits, counts}}, got {body}");
    assert!(body["counts"].is_object(), "{body}");
    let got = kinds(&body);
    assert!(got.contains(&"page".to_owned()), "{body}");
    assert!(got.contains(&"space".to_owned()), "{body}");
    assert_eq!(body["counts"]["page"], 1, "{body}");
    assert_eq!(body["counts"]["space"], 1, "{body}");
    let space = body["hits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["target"]["kind"] == "space")
        .unwrap();
    assert_eq!(space["target"]["id"], space_id.to_string());
    assert_eq!(space["target"]["title"], "Zephyr launch");
    assert_eq!(space["target"]["href"], format!("/spaces/{space_id}"));
    assert!(space["updated_at"].is_string(), "{space}");

    // kind narrows to that one type.
    let (st, body) = call(
        &app,
        Method::GET,
        "/api/v1/search?q=zephyr&kind=space",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(kinds(&body), vec!["space".to_owned()]);
    let (_, body) = call(
        &app,
        Method::GET,
        "/api/v1/search?q=zephyr&kind=page",
        &cookie,
        None,
    )
    .await;
    assert_eq!(kinds(&body), vec!["page".to_owned()]);

    // A chat matched by title and by one of its messages counts once, and the
    // message hit anchors on the message.
    let agent: Uuid = sqlx::query_scalar(
        "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Bot', 'bot') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let chat: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, effort) \
         VALUES ($1, 'Zephyr retro', $2, $3, 'codex', 'm', 'high') RETURNING id",
    )
    .bind(ws)
    .bind(user)
    .bind(agent)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let message: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_messages (session_id, seq, role, body_md) \
         VALUES ($1, 1, 'user', 'what went wrong with zephyr?') RETURNING id",
    )
    .bind(chat)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let (st, body) = call(
        &app,
        Method::GET,
        "/api/v1/search?q=zephyr&kind=chat",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["counts"]["chat"], 1, "{body}");
    let hits = body["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{body}");
    let titled = hits
        .iter()
        .find(|h| h["target"]["anchor"].is_null())
        .unwrap();
    assert_eq!(titled["target"]["href"], format!("/chat/{chat}"));
    let in_message = hits
        .iter()
        .find(|h| !h["target"]["anchor"].is_null())
        .unwrap();
    assert_eq!(in_message["target"]["id"], chat.to_string());
    assert_eq!(in_message["target"]["anchor"], message.to_string());
    assert_eq!(in_message["detail"], "You");
    assert!(
        in_message["snippet"].as_str().unwrap().contains("«zephyr»"),
        "{in_message}"
    );

    // Partial words match the seeded persona by name.
    let (st, body) = call(&app, Method::GET, "/api/v1/search?q=assist", &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(kinds(&body).contains(&"persona".to_owned()), "{body}");
}

/// Pages a persona wrote (audience `agent`) are left out unless the palette
/// asks for them with `include_agent=true`, which global ⌘K now always does.
#[tokio::test]
async fn search_reaches_persona_pages_only_with_include_agent() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    let (st, body) = call(
        &app,
        Method::POST,
        "/api/v1/knowledge/pages",
        &cookie,
        Some(json!({ "path": "Notes/Quokka findings", "body_md": "# Quokka findings\nquokka notes" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    sqlx::query("UPDATE artifacts SET audience = 'agent', owner_user_id = NULL WHERE path = 'Notes/Quokka findings'")
        .execute(&f.db.pool)
        .await
        .unwrap();

    let (st, body) = call(&app, Method::GET, "/api/v1/search?q=quokka", &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(!kinds(&body).contains(&"page".to_owned()), "{body}");

    let (st, body) = call(
        &app,
        Method::GET,
        "/api/v1/search?q=quokka&include_agent=true",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(kinds(&body), vec!["page".to_owned()], "{body}");
    assert_eq!(body["counts"]["page"], 1, "{body}");
    let page = &body["hits"][0];
    assert_eq!(page["target"]["title"], "Quokka findings", "{page}");
    // The snippet is built after the per-type cut, so the hit still has one.
    assert!(
        page["snippet"].as_str().unwrap().contains("«quokka»")
            || page["snippet"].as_str().unwrap().contains("«Quokka»"),
        "{page}"
    );
}

#[tokio::test]
async fn search_validates_input_and_returns_empty_for_blank_query() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    let (st, body) = call(&app, Method::GET, "/api/v1/search?q=%20%20", &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "hits": [], "counts": {} }));

    let (st, _) = call(
        &app,
        Method::GET,
        "/api/v1/search?q=x&kind=bogus",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let long = "a".repeat(501);
    let (st, _) = call(
        &app,
        Method::GET,
        &format!("/api/v1/search?q={long}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

/// The unified index finds partial words and typos in any kind's title,
/// never returns another person's things, and drops a hit the database no
/// longer agrees with (an archived chat) even before the index catches up.
#[tokio::test]
async fn search_tolerates_typos_and_rechecks_every_hit() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (ws, user) = user_ids(&f).await;

    let agent: Uuid = sqlx::query_scalar(
        "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Bot', 'bot') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO users (workspace_id, email, name, initials, password_hash)
         VALUES ($1, 'other@example.com', 'Other', 'O', 'x') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let new_chat = |owner: Uuid, title: &'static str| {
        let pool = f.db.pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, effort)
                 VALUES ($1, $2, $3, $4, 'codex', 'm', 'high') RETURNING id",
            )
            .bind(ws)
            .bind(title)
            .bind(owner)
            .bind(agent)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let mine = new_chat(user, "Kubernetes migration").await;
    let theirs = new_chat(other, "Kubernetes budget").await;

    // A typo in the last word still finds the title.
    let (st, body) = call(
        &app,
        Method::GET,
        "/api/v1/search?q=kubernetse&kind=chat",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let ids: Vec<String> = body["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["target"]["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, vec![mine.to_string()], "{body}");
    assert!(!ids.contains(&theirs.to_string()));

    // semantic=false is accepted and returns the keyword hits.
    let (st, body) = call(
        &app,
        Method::GET,
        "/api/v1/search?q=kube&semantic=false",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["counts"]["chat"], 1, "{body}");

    // Archived chats are re-checked out of the results.
    sqlx::query("UPDATE chat_sessions SET archived = true WHERE id = $1")
        .bind(mine)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (st, body) = call(
        &app,
        Method::GET,
        "/api/v1/search?q=kubernetes",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(body["hits"].as_array().unwrap().is_empty(), "{body}");
    assert!(body["counts"].get("chat").is_none(), "{body}");
}
