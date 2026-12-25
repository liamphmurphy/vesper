//! DB-backed HTTP tests for queries that referenced columns or tables the
//! schema does not have (library_spaces.rs, dev_workbench.rs).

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

async fn make_chat(app: &Router, cookie: &str, f: &Fixture) -> Uuid {
    let (st, chat) = call(
        app,
        Method::POST,
        "/api/v1/chats",
        cookie,
        Some(json!({ "title": "Sql fix chat" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{chat}");
    let id: Uuid = chat["id"].as_str().unwrap().parse().unwrap();
    let _ = f;
    id
}

#[tokio::test]
async fn secrets_list_serves() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (st, v) = call(&app, Method::GET, "/api/v1/secrets", &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // The key is off here, so the flag stays false whatever the runners are;
    // the point is that the runner liveness query runs (it used to be swallowed).
    assert_eq!(v["sign_in_available"], false);
    assert!(v["known"].is_array());
}

#[tokio::test]
async fn learning_courses_list_uses_real_columns() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let chat = make_chat(&app, &cookie, &f).await;
    sqlx::query(
        "INSERT INTO learning_courses (workspace_id, user_id, chat_id, topic, level, minutes_budget) \
         SELECT c.workspace_id, c.created_by, c.id, 'Rust', 'new', 30 FROM chat_sessions c WHERE c.id = $1",
    )
    .bind(chat)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let (st, v) = call(&app, Method::GET, "/api/v1/learn/courses", &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v.as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v[0]["topic"], "Rust");
}

#[tokio::test]
async fn chat_learning_modules_list_the_chats_own_modules_for_its_owner() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let origin = make_chat(&app, &cookie, &f).await;
    let tutor = make_chat(&app, &cookie, &f).await;
    let path = format!("/api/v1/chats/{origin}/learning-modules");

    let (st, v) = call(&app, Method::GET, &path, &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["modules"], json!([]), "{v}");

    let insert = "INSERT INTO learning_courses \
         (workspace_id, user_id, chat_id, topic, level, minutes_budget, origin_chat_id) \
         SELECT c.workspace_id, c.created_by, $2, $3, 'some', 45, $4 \
         FROM chat_sessions c WHERE c.id = $1 RETURNING id";
    let module: Uuid = sqlx::query_scalar(insert)
        .bind(origin)
        .bind(tutor)
        .bind("Postgres MVCC")
        .bind(Some(origin))
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    // One started from Learn itself has no origin chat and isn't listed.
    let other_tutor = make_chat(&app, &cookie, &f).await;
    let _: Uuid = sqlx::query_scalar(insert)
        .bind(origin)
        .bind(other_tutor)
        .bind("Rust")
        .bind(None::<Uuid>)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();

    let (st, v) = call(&app, Method::GET, &path, &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let modules = v["modules"].as_array().unwrap();
    assert_eq!(modules.len(), 1, "{v}");
    let m = &modules[0];
    assert_eq!(m["id"], module.to_string());
    assert_eq!(m["topic"], "Postgres MVCC");
    assert_eq!(m["level"], "some");
    assert_eq!(m["minutes_budget"], 45);
    assert_eq!(m["state"], "scoping");
    assert_eq!(m["error"], "");
    assert_eq!(m["chat_id"], origin.to_string());
    assert_eq!(m["href"], format!("/learn/{module}"));
    assert!(m.get("message_id").is_none(), "no turn started it: {v}");

    // The tutor chat lists nothing: modules are listed by where they started.
    let (st, v) = call(
        &app,
        Method::GET,
        &format!("/api/v1/chats/{tutor}/learning-modules"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["modules"], json!([]), "{v}");

    // Someone else's chat is not found, even with a module in it.
    let theirs: Uuid = sqlx::query_scalar(
        "WITH u AS (INSERT INTO users (workspace_id, name, email, initials, password_hash) \
           SELECT workspace_id, 'Bo', 'bo@example.com', 'BO', 'x' FROM chat_sessions WHERE id = $1 \
           RETURNING id, workspace_id) \
         INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model) \
         SELECT u.workspace_id, 'Theirs', u.id, c.agent_id, c.harness, c.model \
         FROM u, chat_sessions c WHERE c.id = $1 RETURNING id",
    )
    .bind(origin)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE learning_courses SET origin_chat_id = $1 WHERE id = $2")
        .bind(theirs)
        .bind(module)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (st, v) = call(
        &app,
        Method::GET,
        &format!("/api/v1/chats/{theirs}/learning-modules"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{v}");
}

#[tokio::test]
async fn library_save_and_space_task_chat_ownership() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let chat = make_chat(&app, &cookie, &f).await;
    let msg: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_messages (session_id, seq, role, body_md) \
         VALUES ($1, 1, 'assistant', 'hello') RETURNING id",
    )
    .bind(chat)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();

    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="5" height="5"/></svg>"#;
    let (st, v) = call(
        &app,
        Method::POST,
        "/api/v1/library/diagrams",
        &cookie,
        Some(json!({ "message_id": msg, "svg": svg })),
    )
    .await;
    assert!(st.is_success(), "{st} {v}");

    for path in ["/api/v1/library/links", "/api/v1/library/links/summary"] {
        let (st, v) = call(
            &app,
            Method::POST,
            path,
            &cookie,
            Some(json!({ "message_id": msg, "url": "https://example.invalid/x" })),
        )
        .await;
        assert_ne!(st, StatusCode::INTERNAL_SERVER_ERROR, "{path}: {v}");
        assert_ne!(st, StatusCode::NOT_FOUND, "{path}: owner got 404: {v}");
    }

    let (st, space) = call(
        &app,
        Method::POST,
        "/api/v1/chat-spaces",
        &cookie,
        Some(json!({ "name": "Space" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{space}");
    let sid = space["id"].as_str().unwrap().to_owned();
    let (st, task) = call(
        &app,
        Method::POST,
        &format!("/api/v1/chat-spaces/{sid}/tasks"),
        &cookie,
        Some(json!({ "title": "Do it" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{task}");
    let tid = task["id"].as_str().unwrap().to_owned();
    let (st, v) = call(
        &app,
        Method::PATCH,
        &format!("/api/v1/chat-spaces/{sid}/tasks/{tid}"),
        &cookie,
        Some(json!({ "chat_id": chat })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn chat_playground_reports_saved_spec() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let chat = make_chat(&app, &cookie, &f).await;
    let url = "https://github.com/acme/widgets";
    sqlx::query("UPDATE chat_sessions SET repo_url = $2 WHERE id = $1")
        .bind(chat)
        .bind(url)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let path = format!("/api/v1/chats/{chat}/playground");
    let (st, v) = call(&app, Method::GET, &path, &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["saved_spec"], false);

    sqlx::query(
        "INSERT INTO playground_specs (workspace_id, repo, spec) \
         SELECT workspace_id, $2, '{}'::jsonb FROM chat_sessions WHERE id = $1",
    )
    .bind(chat)
    .bind(vesper_runner::testenv::repo_key(url))
    .execute(&f.db.pool)
    .await
    .unwrap();
    let (st, v) = call(&app, Method::GET, &path, &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["saved_spec"], true);
}

async fn ext_call(
    app: &Router,
    method: Method,
    path: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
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

#[tokio::test]
async fn browser_extension_config_and_shares_use_real_columns() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (st, t) = call(
        &app,
        Method::POST,
        "/api/v1/browser-extension-token",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    let token = t["token"].as_str().unwrap().to_owned();

    let chat = make_chat(&app, &cookie, &f).await;
    let (st, cfg) = ext_call(
        &app,
        Method::GET,
        "/api/v1/browser-extension/config",
        &token,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cfg}");
    assert!(cfg["personas"][0]["is_default"].is_boolean(), "{cfg}");
    assert!(cfg["never_share"]["builtin"].is_array(), "{cfg}");
    assert!(cfg["never_share"]["mine"].is_array(), "{cfg}");
    assert!(cfg["chats"].is_array() && cfg["shares"].is_array(), "{cfg}");

    let (st, share) = ext_call(
        &app,
        Method::POST,
        "/api/v1/browser-extension/shares",
        &token,
        Some(json!({
            "chat_id": chat, "tab_id": "tab-1", "until": "stop",
            "url": "https://example.com/a", "title": "A", "text": "hello"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{share}");
    assert_eq!(share["chat_title"], "Sql fix chat");
    assert!(share["reads"].is_array());
    let sid = share["id"].as_str().unwrap().to_owned();

    let (st, got) = ext_call(
        &app,
        Method::GET,
        &format!("/api/v1/browser-extension/shares/{sid}"),
        &token,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{got}");
    assert_eq!(got["id"], share["id"]);

    let share_path = format!("/api/v1/chats/{chat}/browser-share");
    let (st, v) = call(&app, Method::GET, &share_path, &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["share"]["id"], share["id"]);

    let (st, v) = call(
        &app,
        Method::POST,
        &format!("{share_path}/stop"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["share"]["stopped_at"].is_string(), "{v}");

    // After stopping, the latest share is still reported (stopped).
    let (_, v) = call(&app, Method::GET, &share_path, &cookie, None).await;
    assert!(v["share"]["stopped_at"].is_string(), "{v}");
}

#[tokio::test]
async fn space_pr_gates_round_trip() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    let (st, created) = call(
        &app,
        Method::POST,
        "/api/v1/chat-spaces",
        &cookie,
        Some(json!({
            "name": "Gated Project",
            "pr_gates": { "preset": "fast" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");
    assert_eq!(created["pr_gates"]["preset"], "fast");
    assert_eq!(created["pr_gates"]["pr_contract"], true);
    let sid = created["id"].as_str().unwrap().to_owned();

    let (st, updated) = call(
        &app,
        Method::PATCH,
        &format!("/api/v1/chat-spaces/{sid}"),
        &cookie,
        Some(json!({
            "pr_gates": { "preset": "standard" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{updated}");
    assert_eq!(updated["pr_gates"]["preset"], "standard");
    assert_eq!(updated["pr_gates"]["build"], true);
    assert_eq!(updated["pr_gates"]["lint"], true);
    assert_eq!(updated["pr_gates"]["tests"], true);

    // Space PR gate proposal HTTP list + approve round-trip.
    let chat = make_chat(&app, &cookie, &f).await;
    let space_uuid: uuid::Uuid = sid.parse().unwrap();
    let (ws_id, user_id): (Uuid, Uuid) =
        sqlx::query_as("SELECT workspace_id, user_id FROM chat_spaces WHERE id = $1")
            .bind(space_uuid)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    let prop_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO pr_gate_proposals
           (workspace_id, user_id, chat_id, target_space_id, proposed_space_pr_gates, summary)
         VALUES ($1, $2, $3, $4, $5, 'Upgrade Space to strict gates')
         RETURNING id",
    )
    .bind(ws_id)
    .bind(user_id)
    .bind(chat)
    .bind(space_uuid)
    .bind(json!({ "preset": "strict", "pr_contract": true, "clean_worktree": true, "diff_budget": true, "test_paired": true, "no_secrets_and_patterns": true, "build": true, "lint": true, "tests": true, "codegen_sync": true, "no_unwired_exports": true }))
    .fetch_one(&f.db.pool)
    .await
    .unwrap();

    let (st, listed) = call(
        &app,
        Method::GET,
        &format!("/api/v1/chats/{chat}/pr-gate-proposals"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{listed}");
    let prop = &listed["proposals"][0];
    assert_eq!(prop["id"], prop_id.to_string());
    assert_eq!(prop["target_space"]["id"], sid);
    assert_eq!(prop["target_space"]["name"], "Gated Project");
    assert_eq!(prop["proposed_space_pr_gates"]["preset"], "strict");

    let (st, decided) = call(
        &app,
        Method::POST,
        &format!("/api/v1/chats/{chat}/pr-gate-proposals/{prop_id}"),
        &cookie,
        Some(json!({ "decision": "approve" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{decided}");
    assert_eq!(decided["state"], "approved");
    assert_eq!(decided["target_space"]["name"], "Gated Project");

    let (st, after) = call(
        &app,
        Method::GET,
        &format!("/api/v1/chat-spaces/{sid}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{after}");
    assert_eq!(after["pr_gates"]["preset"], "strict");
    assert_eq!(after["pr_gates"]["no_unwired_exports"], true);
}

#[tokio::test]
async fn chat_workloads_resolve_the_run_node_from_chat_sessions() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let chat = make_chat(&app, &cookie, &f).await;
    // A fresh chat has no run on a node: the node lookup must run against
    // the real schema and answer 409, not fail the query with a 500.
    for path in [
        format!("/api/v1/chats/{chat}/workloads/dev/start"),
        format!("/api/v1/chats/{chat}/workloads/test/stop"),
    ] {
        let (st, v) = call(&app, Method::POST, &path, &cookie, None).await;
        assert_eq!(st, StatusCode::CONFLICT, "{path}: {v}");
        assert!(v.to_string().contains("no run on a node"), "{path}: {v}");
    }
}
