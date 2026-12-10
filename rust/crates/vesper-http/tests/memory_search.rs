//! DB-backed HTTP tests for memory insights, space memory proposals and the
//! search source/context settings (`routes/memory_search.rs`).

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

#[tokio::test]
async fn source_settings_round_trip_persists() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    let (st, body) = call(
        &app,
        Method::GET,
        "/api/v1/search/source-settings",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let sources = body["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 9);
    let page = sources.iter().find(|s| s["source_kind"] == "page").unwrap();
    assert_eq!(page["enabled"], true);

    let (st, view) = call(
        &app,
        Method::PUT,
        "/api/v1/search/source-settings",
        &cookie,
        Some(json!({
            "source_kind": "page",
            "enabled": false,
            "local_only": true,
            "excluded_folders": ["/Private/", "private", "Notes"],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{view}");
    assert_eq!(view["source_kind"], "page");
    assert_eq!(view["enabled"], false);
    assert_eq!(view["local_only"], true);
    assert_eq!(view["excluded_folders"], json!(["Private", "Notes"]));

    let (_, body) = call(
        &app,
        Method::GET,
        "/api/v1/search/source-settings",
        &cookie,
        None,
    )
    .await;
    let page = body["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["source_kind"] == "page")
        .unwrap()
        .clone();
    assert_eq!(page["enabled"], false);
    assert_eq!(page["local_only"], true);
    assert_eq!(page["excluded_folders"], json!(["Private", "Notes"]));

    let (st, err) = call(
        &app,
        Method::PUT,
        "/api/v1/search/source-settings",
        &cookie,
        Some(json!({ "source_kind": "bogus", "enabled": true })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    let (st, _) = call(
        &app,
        Method::PUT,
        "/api/v1/search/source-settings",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn context_preferences_pin_list_replace_and_delete() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let page = Uuid::now_v7();

    let (st, row) = call(
        &app,
        Method::PUT,
        "/api/v1/search/context-preferences",
        &cookie,
        Some(json!({ "kind": "page", "id": page, "mode": "pin" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{row}");
    assert_eq!(row["kind"], "page");
    assert_eq!(row["source_id"], json!(page));
    assert_eq!(row["mode"], "pin");
    assert!(row["chat_id"].is_null());
    let id = row["id"].clone();

    // The same source again updates the one row.
    let (_, again) = call(
        &app,
        Method::PUT,
        "/api/v1/search/context-preferences",
        &cookie,
        Some(json!({ "kind": "page", "id": page, "mode": "mute" })),
    )
    .await;
    assert_eq!(again["id"], id);
    assert_eq!(again["mode"], "mute");

    let (st, list) = call(
        &app,
        Method::GET,
        "/api/v1/search/context-preferences",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let prefs = list["preferences"].as_array().unwrap();
    assert_eq!(prefs.len(), 1);
    assert_eq!(prefs[0]["mode"], "mute");
    assert_eq!(prefs[0]["source_id"], json!(page));

    // Validation.
    for body in [
        json!({ "kind": "nope", "id": page, "mode": "pin" }),
        json!({ "kind": "page", "id": "x", "mode": "pin" }),
        json!({ "kind": "page", "id": page, "mode": "star" }),
        json!({ "kind": "page", "id": page, "mode": "pin", "chat_id": "zzz" }),
    ] {
        let (st, _) = call(
            &app,
            Method::PUT,
            "/api/v1/search/context-preferences",
            &cookie,
            Some(body.clone()),
        )
        .await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    let (st, _) = call(
        &app,
        Method::GET,
        "/api/v1/search/context-preferences?chat_id=zzz",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // A chat-scoped delete leaves the global rule alone.
    let (st, _) = call(
        &app,
        Method::DELETE,
        &format!(
            "/api/v1/search/context-preferences?kind=page&id={page}&chat_id={}",
            Uuid::now_v7()
        ),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, list) = call(
        &app,
        Method::GET,
        "/api/v1/search/context-preferences",
        &cookie,
        None,
    )
    .await;
    assert_eq!(list["preferences"].as_array().unwrap().len(), 1);

    let (st, _) = call(
        &app,
        Method::DELETE,
        &format!("/api/v1/search/context-preferences?kind=page&id={page}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, list) = call(
        &app,
        Method::GET,
        "/api/v1/search/context-preferences",
        &cookie,
        None,
    )
    .await;
    assert!(list["preferences"].as_array().unwrap().is_empty());
}

async fn seed_insight(f: &Fixture, kind: &str, title: &str, fp: &str) -> Uuid {
    let (ws, user) = user_ids(f).await;
    sqlx::query_scalar(
        "INSERT INTO memory_insights (workspace_id, user_id, kind, fingerprint, title, summary, confidence)
         VALUES ($1, $2, $3, $4, $5, 'sum', 0.8) RETURNING id",
    )
    .bind(ws)
    .bind(user)
    .bind(kind)
    .bind(fp)
    .bind(title)
    .fetch_one(&f.db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn insights_list_filter_and_resolve() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let stale = seed_insight(&f, "stale", "Old fact", "fp-1").await;
    let _syn = seed_insight(&f, "synthesis", "Pattern", "fp-2").await;

    let (st, body) = call(
        &app,
        Method::GET,
        "/api/v1/memories/insights",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["insights"].as_array().unwrap().len(), 2);
    assert_eq!(body["counts"]["total"], 2);
    assert_eq!(body["counts"]["stale"], 1);
    assert_eq!(body["counts"]["synthesis"], 1);
    assert!(body["freshness"].is_object());

    let (_, only) = call(
        &app,
        Method::GET,
        "/api/v1/memories/insights?kind=stale",
        &cookie,
        None,
    )
    .await;
    assert_eq!(only["insights"].as_array().unwrap().len(), 1);
    assert_eq!(only["insights"][0]["title"], "Old fact");

    let (st, bad) = call(
        &app,
        Method::POST,
        &format!("/api/v1/memories/insights/{stale}/resolve"),
        &cookie,
        Some(json!({ "action": "explode" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");

    let (st, done) = call(
        &app,
        Method::POST,
        &format!("/api/v1/memories/insights/{stale}/resolve"),
        &cookie,
        Some(json!({ "action": "dismiss" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{done}");
    assert_eq!(done["status"], "dismissed");
    assert!(done["resolved_at"].is_string());

    // Open by default; `all` includes the dismissed one.
    let (_, open) = call(
        &app,
        Method::GET,
        "/api/v1/memories/insights",
        &cookie,
        None,
    )
    .await;
    assert_eq!(open["insights"].as_array().unwrap().len(), 1);
    let (_, all) = call(
        &app,
        Method::GET,
        "/api/v1/memories/insights?status=all",
        &cookie,
        None,
    )
    .await;
    assert_eq!(all["insights"].as_array().unwrap().len(), 2);

    // Unknown id is 404, a non-UUID 422, bad JSON 422.
    let (st, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/memories/insights/{}/resolve", Uuid::now_v7()),
        &cookie,
        Some(json!({ "action": "dismiss" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(
        &app,
        Method::POST,
        "/api/v1/memories/insights/nope/resolve",
        &cookie,
        Some(json!({ "action": "dismiss" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/memories/insights/{stale}/resolve"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
}

struct SpaceSeed {
    space: Uuid,
    chat: Uuid,
}

async fn seed_space(f: &Fixture, app: &Router, cookie: &str) -> SpaceSeed {
    let (ws, user) = user_ids(f).await;
    let space: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_spaces (workspace_id, user_id, name) VALUES ($1, $2, 'Proj') RETURNING id",
    )
    .bind(ws)
    .bind(user)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let (st, chat) = call(
        app,
        Method::POST,
        "/api/v1/chats",
        cookie,
        Some(json!({ "title": "coord", "message": { "body": "hi" } })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{chat}");
    SpaceSeed {
        space,
        chat: Uuid::parse_str(chat["id"].as_str().unwrap()).unwrap(),
    }
}

async fn seed_proposal(f: &Fixture, s: &SpaceSeed, title: &str) -> Uuid {
    let (ws, user) = user_ids(f).await;
    sqlx::query_scalar(
        "INSERT INTO space_memory_proposals
           (workspace_id, space_id, user_id, coordinator_chat_id, title, fact, why)
         VALUES ($1, $2, $3, $4, $5, 'Use tabs for indentation', 'house style') RETURNING id",
    )
    .bind(ws)
    .bind(s.space)
    .bind(user)
    .bind(s.chat)
    .bind(title)
    .fetch_one(&f.db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn memory_proposals_list_and_decide() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let s = seed_space(&f, &app, &cookie).await;
    let approve = seed_proposal(&f, &s, "Indentation").await;
    let reject = seed_proposal(&f, &s, "Naming").await;
    let base = format!("/api/v1/chat-spaces/{}/memory-proposals", s.space);

    let (st, list) = call(&app, Method::GET, &base, &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    let props = list["proposals"].as_array().unwrap();
    assert_eq!(props.len(), 2);
    assert_eq!(props[0]["state"], "pending");
    assert_eq!(props[0]["space_id"], json!(s.space));
    assert_eq!(props[0]["coordinator_chat_id"], json!(s.chat));
    assert!(props[0].get("memory_id").is_none());
    assert!(props[0].get("decided_at").is_none());

    // Bad decision, bad state filter.
    let (st, _) = call(
        &app,
        Method::POST,
        &format!("{base}/{approve}/decide"),
        &cookie,
        Some(json!({ "decision": "maybe" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = call(
        &app,
        Method::GET,
        &format!("{base}?state=weird"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, done) = call(
        &app,
        Method::POST,
        &format!("{base}/{approve}/decide"),
        &cookie,
        Some(json!({ "decision": "approve" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{done}");
    assert_eq!(done["state"], "approved");
    assert!(done["decided_at"].is_string());
    let memory_id = Uuid::parse_str(done["memory_id"].as_str().unwrap()).unwrap();
    let (title, body, space_id): (String, String, Option<Uuid>) =
        sqlx::query_as("SELECT title, body, space_id FROM memories WHERE id = $1")
            .bind(memory_id)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    assert_eq!(title, "Indentation");
    assert_eq!(body, "Use tabs for indentation\n\nWhy: house style");
    assert_eq!(space_id, Some(s.space));

    // Deciding twice conflicts.
    let (st, _) = call(
        &app,
        Method::POST,
        &format!("{base}/{approve}/decide"),
        &cookie,
        Some(json!({ "decision": "reject" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, rej) = call(
        &app,
        Method::POST,
        &format!("{base}/{reject}/decide"),
        &cookie,
        Some(json!({ "decision": "reject" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rej}");
    assert_eq!(rej["state"], "rejected");
    assert!(rej.get("memory_id").is_none());

    let (_, pending) = call(
        &app,
        Method::GET,
        &format!("{base}?state=pending"),
        &cookie,
        None,
    )
    .await;
    assert!(pending["proposals"].as_array().unwrap().is_empty());
    let (_, approved) = call(
        &app,
        Method::GET,
        &format!("{base}?state=approved&limit=5"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(approved["proposals"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn memory_proposals_404_for_another_space_or_unknown_ids() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let s = seed_space(&f, &app, &cookie).await;
    let proposal = seed_proposal(&f, &s, "X").await;

    // An unknown space.
    let ghost = Uuid::now_v7();
    let (st, _) = call(
        &app,
        Method::GET,
        &format!("/api/v1/chat-spaces/{ghost}/memory-proposals"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // A proposal under the wrong space.
    let (st, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/chat-spaces/{ghost}/memory-proposals/{proposal}/decide"),
        &cookie,
        Some(json!({ "decision": "approve" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Another user's space.
    let (ws, _) = user_ids(&f).await;
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO users (workspace_id, name, initials, email, password_hash) VALUES ($1, 'Other', 'OT', 'o@example.com', 'x') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let theirs: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_spaces (workspace_id, user_id, name) VALUES ($1, $2, 'Theirs') RETURNING id",
    )
    .bind(ws)
    .bind(other)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let (st, _) = call(
        &app,
        Method::GET,
        &format!("/api/v1/chat-spaces/{theirs}/memory-proposals"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = call(
        &app,
        Method::GET,
        "/api/v1/chat-spaces/not-a-uuid/memory-proposals",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
}
