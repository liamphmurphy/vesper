//! DB-backed HTTP tests for Go parity of the Knowledge page, import, chat-ref,
//! create doc/design/deck and GitHub review-request routes.
//!
//! Process-env setup (a fake GitHub API and `SECRETS_KEY`) lives here only.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, unsafe_code)]

use std::io::Write as _;
use std::sync::{Arc, Once};

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::Request as AxumRequest;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::IntoResponse;
use serde_json::{Value, json};
use sqlx::Row;
use tower::ServiceExt as _;
use uuid::Uuid;
use vesper_core::blob;
use vesper_db::secrets::{Service as SecretsService, SetInput};
use vesper_db::testdb::{self, TestDb};
use vesper_http::{AppState, router, session};
use vesper_knowledge::canvas::{Actor, NewCanvas, Service as CanvasService};
use vesper_realtime::hub::Hub;
use vesper_runner::runs::chat::ChatInput;

const SECRETS_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

static ENV: Once = Once::new();

/// A fake GitHub API: every GraphQL query is the review-request search.
async fn fake_github(req: AxumRequest) -> axum::response::Response {
    let path = req.uri().path().to_owned();
    let _: Bytes = to_bytes(req.into_body(), usize::MAX).await.unwrap();
    if path == "/graphql" {
        return (
            StatusCode::OK,
            json!({
                "data": {
                    "viewer": {"login": "liam"},
                    "search": {"nodes": [null, {
                        "number": 7, "title": "Fix the thing",
                        "url": "https://github.com/acme/vesper/pull/7",
                        "isDraft": false, "additions": 3, "deletions": 1,
                        "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-02T00:00:00Z",
                        "repository": {"nameWithOwner": "acme/vesper"},
                        "author": {"login": "alice", "avatarUrl": ""},
                        "reviewRequests": {"nodes": [
                            {"requestedReviewer": {"__typename": "User", "login": "liam"}}
                        ]}
                    }]}
                }
            })
            .to_string(),
        )
            .into_response();
    }
    (StatusCode::NOT_FOUND, r#"{"message":"Not Found"}"#).into_response()
}

/// Points the API at the fake GitHub and enables secrets, once per process.
fn init_env() {
    ENV.call_once(|| {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                let app = Router::new().fallback(fake_github);
                axum::serve(listener, app).await.unwrap();
            });
        });
        // SAFETY: runs once, before any request reads these variables.
        unsafe {
            std::env::set_var("GITHUB_API_URL", format!("http://{addr}"));
            std::env::set_var("SECRETS_KEY", SECRETS_KEY);
            std::env::remove_var("GITHUB_TOKEN");
        }
    });
}

struct Fixture {
    db: TestDb,
    state: AppState,
    ws: Uuid,
    user: Uuid,
    _blobs: tempfile::TempDir,
}

async fn fixture() -> Option<Fixture> {
    init_env();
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
    let row = sqlx::query("SELECT id, workspace_id FROM users LIMIT 1")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let blobs = Arc::new(blob::Store::with_dir(dir.path(), vec!["artifacts".into()]));
    blobs.ensure_buckets().await.unwrap();
    let state = AppState::new(db.pool.clone(), Hub::new(), blobs, "test-version");
    Some(Fixture {
        user: row.get("id"),
        ws: row.get("workspace_id"),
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

async fn call_bytes(
    app: &Router,
    method: Method,
    path: &str,
    cookie: &str,
    content_type: &str,
    body: Vec<u8>,
) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn call(
    app: &Router,
    method: Method,
    path: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    match body {
        Some(v) => {
            call_bytes(
                app,
                method,
                path,
                cookie,
                "application/json",
                v.to_string().into_bytes(),
            )
            .await
        }
        None => call_bytes(app, method, path, cookie, "application/json", Vec::new()).await,
    }
}

/// The keys the Mac app's `KnowledgePage` decodes (Go `knowledgePage`).
const PAGE_KEYS: [&str; 19] = [
    "id",
    "title",
    "path",
    "audience",
    "kind",
    "canvas_id",
    "sheet_workbook_id",
    "body_md",
    "word_count",
    "version_id",
    "seq",
    "properties",
    "direct",
    "paused",
    "chat_id",
    "embeds",
    "reviews",
    "versions",
    "url",
];

fn assert_page_shape(page: &Value) {
    let obj = page
        .as_object()
        .unwrap_or_else(|| panic!("not an object: {page}"));
    for k in PAGE_KEYS {
        assert!(obj.contains_key(k), "missing {k} in {page}");
    }
    assert_eq!(obj.len(), PAGE_KEYS.len(), "extra keys in {page}");
    assert!(obj["embeds"].is_array() && obj["reviews"].is_array() && obj["versions"].is_array());
}

#[tokio::test]
async fn page_get_create_update_capture_use_go_fields_and_shape() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    // Create reads `body_md`, answers 200 with the knowledgePage object.
    let (st, page) = call(
        &app,
        Method::POST,
        "/api/v1/knowledge/pages",
        &cookie,
        Some(json!({
            "path": "Notes/Parity",
            "title": "Parity",
            "body_md": "# Parity\nhello world",
            "properties": {"status": "draft"},
            "note": "first"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    assert_page_shape(&page);
    assert_eq!(page["path"], "Notes/Parity");
    assert_eq!(page["body_md"], "# Parity\nhello world");
    assert_eq!(page["kind"], "document");
    assert_eq!(page["properties"]["status"], "draft");
    assert_eq!(page["versions"].as_array().unwrap().len(), 1);
    let id = page["id"].as_str().unwrap().to_owned();
    let v1 = page["version_id"].as_str().unwrap().to_owned();

    // Get returns the same object, not {artifact, version}.
    let (st, got) = call(
        &app,
        Method::GET,
        &format!("/api/v1/knowledge/pages/{id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_page_shape(&got);
    assert_eq!(got["id"], page["id"]);

    // Update reads `body_md` and `base_version_id`.
    let (st, upd) = call(
        &app,
        Method::PUT,
        &format!("/api/v1/knowledge/pages/{id}"),
        &cookie,
        Some(json!({"body_md": "# Parity\nchanged", "base_version_id": v1})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{upd}");
    assert_page_shape(&upd);
    assert_eq!(upd["body_md"], "# Parity\nchanged");
    assert_eq!(upd["seq"], 2);

    // Go rejects fields it doesn't know (the old `body`) with 422.
    let (st, err) = call(
        &app,
        Method::PUT,
        &format!("/api/v1/knowledge/pages/{id}"),
        &cookie,
        Some(json!({"body": "x"})),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{err}");

    // Capture: a fleeting note in Inbox/, answering the page object.
    let (st, cap) = call(
        &app,
        Method::POST,
        "/api/v1/knowledge/capture",
        &cookie,
        Some(json!({"title": "Quick [idea]", "body_md": "remember this"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cap}");
    assert_page_shape(&cap);
    assert!(
        cap["path"]
            .as_str()
            .unwrap()
            .starts_with("Inbox/Quick idea "),
        "{cap}"
    );
    assert_eq!(cap["properties"]["type"], "fleeting");
    assert!(cap["properties"]["zettel_id"].is_string());
    let (st, err) = call(
        &app,
        Method::POST,
        "/api/v1/knowledge/capture",
        &cookie,
        Some(json!({"body_md": "no title"})),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{err}");

    // Delete answers {"deleted": [id]}.
    let (st, del) = call(
        &app,
        Method::DELETE,
        &format!("/api/v1/knowledge/pages/{id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{del}");
    assert_eq!(del, json!({"deleted": [id]}));
}

fn vault_zip() -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    let mut w = zip::ZipWriter::new(&mut buf);
    let opts = zip::write::SimpleFileOptions::default();
    w.start_file("Vault/Note.md", opts).unwrap();
    w.write_all(b"# Note\nbody").unwrap();
    w.finish().unwrap();
    buf.into_inner()
}

#[tokio::test]
async fn import_create_is_accepted_and_undo_answers_the_job() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    let (st, job) = call_bytes(
        &app,
        Method::POST,
        "/api/v1/knowledge/imports",
        &cookie,
        "application/zip",
        vault_zip(),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let keys = [
        "id",
        "state",
        "folder",
        "policy",
        "plan",
        "report",
        "files_done",
        "error",
        "created_at",
        "updated_at",
    ];
    let obj = job.as_object().unwrap();
    for k in keys {
        assert!(obj.contains_key(k), "missing {k} in {job}");
    }
    assert_eq!(obj.len(), keys.len(), "{job}");
    assert_eq!(job["state"], "queued");
    let id = job["id"].as_str().unwrap().to_owned();

    // Undo only applies to a finished job; force one, then undo it.
    sqlx::query("UPDATE knowledge_imports SET state = 'done' WHERE id = $1::uuid")
        .bind(&id)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (st, undone) = call(
        &app,
        Method::POST,
        &format!("/api/v1/knowledge/imports/{id}/undo"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{undone}");
    assert_eq!(undone["id"], id);
    assert_eq!(undone["state"], "undone");
    assert!(undone.get("undone").is_none());
    for k in keys {
        assert!(undone.get(k).is_some(), "missing {k} in {undone}");
    }
}

#[tokio::test]
async fn knowledge_bases_and_decisions_use_go_statuses() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    let (st, base) = call(
        &app,
        Method::POST,
        "/api/v1/knowledge/bases",
        &cookie,
        Some(json!({"name": "All", "spec": {"view": "table"}})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{base}");
    let id = base["id"].as_str().unwrap().to_owned();

    let (st, q) = call(
        &app,
        Method::POST,
        "/api/v1/knowledge/bases/query",
        &cookie,
        Some(json!({"raw": "{\"view\":\"table\"}"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{q}");
    assert!(q["rows"].is_array());

    let (st, rows) = call(
        &app,
        Method::GET,
        &format!("/api/v1/knowledge/bases/{id}/rows"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rows}");
    assert_eq!(rows["base_id"], id);
    assert_eq!(rows["name"], "All");

    let (st, del) = call(
        &app,
        Method::DELETE,
        &format!("/api/v1/knowledge/bases/{id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{del}");
    assert_eq!(del, json!({"deleted": true, "id": id}));

    let (st, err) = call(
        &app,
        Method::POST,
        &format!("/api/v1/wiki/suggestions/{}/maybe", Uuid::new_v4()),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
}

#[tokio::test]
async fn chat_message_with_a_canvas_ref_is_accepted() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    let chat = f
        .state
        .runs
        .start_chat(
            f.ws,
            f.user,
            ChatInput {
                title: "Canvas chat".to_owned(),
                ..ChatInput::default()
            },
        )
        .await
        .unwrap();
    let (cv, _) = CanvasService::new(f.db.pool.clone())
        .create(
            chat.id,
            NewCanvas {
                kind: "text".to_owned(),
                title: "Doc".to_owned(),
                body: "# Doc\nhello".to_owned(),
                note: String::new(),
            },
            &Actor {
                kind: "user".to_owned(),
                id: f.user,
            },
        )
        .await
        .unwrap();

    let (st, posted) = call(
        &app,
        Method::POST,
        &format!("/api/v1/chats/{}/messages", chat.id),
        &cookie,
        Some(json!({"body": "look at this", "context_refs": [{"kind": "canvas", "id": cv.id}]})),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{posted}");
    assert_eq!(posted["message"]["body_md"], "look at this");

    // A canvas that isn't there is the person's mistake, not a 500.
    let (st, err) = call(
        &app,
        Method::POST,
        &format!("/api/v1/chats/{}/messages", chat.id),
        &cookie,
        Some(json!({"body": "x", "context_refs": [{"kind": "canvas", "id": Uuid::new_v4()}]})),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
}

#[tokio::test]
async fn create_doc_design_and_deck_start_a_chat_and_answer_my_canvas() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    for (path, body, kind) in [
        ("/api/v1/docs", json!({"title": "Notes"}), "text"),
        ("/api/v1/designs", json!({"title": "Poster"}), "design"),
        ("/api/v1/slides", json!({"title": "Pitch"}), "deck"),
    ] {
        let (st, out) = call(&app, Method::POST, path, &cookie, Some(body)).await;
        assert_eq!(st, StatusCode::CREATED, "{path}: {out}");
        let obj = out.as_object().unwrap();
        for k in ["id", "kind", "title", "chat_id", "chat_title", "updated_at"] {
            assert!(obj.contains_key(k), "{path}: missing {k} in {out}");
        }
        assert!(
            !obj.contains_key("canvas") && !obj.contains_key("chat"),
            "{out}"
        );
        assert_eq!(out["kind"], kind, "{path}");
        let chat: Uuid = out["chat_id"].as_str().unwrap().parse().unwrap();
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM chat_sessions WHERE id = $1")
            .bind(chat)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
        assert_eq!(n, 1, "{path}: the chat exists");
    }
}

#[tokio::test]
async fn review_requests_use_the_stored_git_pat() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    // No git:pat: not configured, never an error.
    let (st, none) = call(
        &app,
        Method::GET,
        "/api/v1/github/review-requests",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(none["configured"], false);

    let sbox = vesper_core::secrets::SecretBox::new(SECRETS_KEY)
        .unwrap()
        .unwrap();
    SecretsService::new(f.db.pool.clone(), Some(Arc::new(sbox)))
        .set(
            f.ws,
            f.user,
            SetInput {
                name: "git:pat".into(),
                value: "ghp_test".into(),
                grants_scope: String::new(),
            },
        )
        .await
        .unwrap();

    let (st, feed) = call(
        &app,
        Method::GET,
        "/api/v1/github/review-requests",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{feed}");
    assert_eq!(feed["configured"], true);
    assert_eq!(feed["viewer_login"], "liam");
    let items = feed["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{feed}");
    assert_eq!(items[0]["number"], 7);
    assert_eq!(items[0]["repository"], "acme/vesper");
}

/// A fake design worker: renders only for the token it was started with.
async fn fake_design_worker(req: AxumRequest) -> axum::response::Response {
    let ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        == Some("Bearer app-token");
    if !ok || req.uri().path() != "/internal/designs/render" {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    (
        StatusCode::OK,
        [("x-design-width", "10"), ("x-design-height", "20")],
        "png",
    )
        .into_response()
}

#[tokio::test]
async fn design_render_uses_the_worker_the_app_supervisor_handed_over() {
    let Some(f) = fixture().await else { return };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(fake_design_worker))
            .await
            .unwrap();
    });

    let (_, design) = {
        let app = router(f.state.clone());
        let cookie = sign_in(&app, &f).await;
        let (st, out) = call(
            &app,
            Method::POST,
            "/api/v1/designs",
            &cookie,
            Some(json!({"title": "Poster", "starter": "diagram"})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{out}");
        (cookie, out["id"].as_str().unwrap().to_owned())
    };
    let url = format!("/api/v1/designs/{design}/render");

    // By default, the in-process Rust design engine renders natively without an external worker.
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let req = Request::builder()
        .uri(&url)
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .unwrap();
    let native_resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(native_resp.status(), StatusCode::OK);
    assert_eq!(native_resp.headers()["content-type"], "image/png");
    let native_bytes = to_bytes(native_resp.into_body(), usize::MAX).await.unwrap();
    assert!(native_bytes.len() > 8 && &native_bytes[1..4] == b"PNG");

    // When an explicit remote override is set on state, the route renders through that URL and token.
    let state = f
        .state
        .clone()
        .with_design_worker(format!("http://{addr}/internal/designs"), "app-token");
    let app = router(state);
    let cookie = sign_in(&app, &f).await;
    let req = Request::builder()
        .uri(&url)
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["content-type"], "image/png");
    assert_eq!(resp.headers()["x-design-width"], "10");
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    assert_eq!(bytes.as_ref(), b"png");
}
