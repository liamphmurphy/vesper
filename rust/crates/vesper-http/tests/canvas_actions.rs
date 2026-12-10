//! DB-backed HTTP tests for the canvas actions in `routes/canvas_actions.rs`:
//! comment send, design/deck/doc actions, Library exports, slide themes and
//! starters. Each mirrors the Go handler it ports.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;
use vesper_core::blob;
use vesper_db::testdb::{self, TestDb};
use vesper_http::{AppState, router, session};
use vesper_knowledge::canvas::{Actor, NewCanvas, Service as CanvasService};
use vesper_realtime::hub::Hub;
use vesper_runner::runs::chat::ChatInput;

struct Fixture {
    db: TestDb,
    state: AppState,
    ws: Uuid,
    user: Uuid,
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
    let (user, ws): (Uuid, Uuid) = sqlx::query_as("SELECT id, workspace_id FROM users LIMIT 1")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    Some(Fixture {
        db,
        state,
        ws,
        user,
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

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    bytes: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes).unwrap_or(Value::Null)
    }
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    cookie: &str,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> Reply {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header(header::COOKIE, cookie);
    if let Some(ct) = content_type {
        b = b.header(header::CONTENT_TYPE, ct);
    }
    let resp = app
        .clone()
        .oneshot(b.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    Reply {
        status,
        headers,
        bytes,
    }
}

async fn call(
    app: &Router,
    method: Method,
    path: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (ct, bytes) = match body {
        Some(v) => (Some("application/json"), v.to_string().into_bytes()),
        None => (None, Vec::new()),
    };
    let r = send(app, method, path, cookie, ct, bytes).await;
    (r.status, r.json())
}

const BOUNDARY: &str = "XBOUNDARYX";

async fn upload(app: &Router, path: &str, cookie: &str, filename: &str, data: &[u8]) -> Reply {
    let mut body = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(data);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    send(
        app,
        Method::POST,
        path,
        cookie,
        Some(&format!("multipart/form-data; boundary={BOUNDARY}")),
        body,
    )
    .await
}

/// A chat with one canvas of `kind`, made by `user`. Returns (chat, canvas).
async fn make_canvas(f: &Fixture, user: Uuid, kind: &str, title: &str, body: &str) -> (Uuid, Uuid) {
    let chat = f
        .state
        .runs
        .start_chat(
            f.ws,
            user,
            ChatInput {
                title: title.to_owned(),
                ..ChatInput::default()
            },
        )
        .await
        .unwrap();
    let (cv, _) = CanvasService::new(f.db.pool.clone())
        .create(
            chat.id,
            NewCanvas {
                kind: kind.to_owned(),
                title: title.to_owned(),
                body: body.to_owned(),
                note: String::new(),
            },
            &Actor {
                kind: "user".to_owned(),
                id: user,
            },
        )
        .await
        .unwrap();
    (chat.id, cv.id)
}

/// A second person in the same workspace.
async fn other_user(pool: &PgPool, ws: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO users (workspace_id, name, email, initials, password_hash) \
         VALUES ($1, 'Bob', 'bob@example.com', 'BO', 'x') RETURNING id",
    )
    .bind(ws)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn design_body() -> String {
    vesper_knowledge::design::starter("").unwrap()
}

fn deck_body() -> String {
    vesper_knowledge::deck::new_deck("Q3 review", "light")
        .encode()
        .unwrap()
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really an image but it has the signature";

#[tokio::test]
async fn slide_starters_list_the_catalogue() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (st, out) = call(&app, Method::GET, "/api/v1/slide-starters", &cookie, None).await;
    assert_eq!(st, StatusCode::OK);
    let starters = out["starters"].as_array().expect("starters array");
    assert!(!starters.is_empty());
    for s in starters {
        assert!(s["key"].as_str().is_some_and(|k| !k.is_empty()), "{s}");
        assert!(s["name"].is_string() && s["description"].is_string());
        assert!(s["slide_count"].as_u64().unwrap() > 0);
        let cover: Value = serde_json::from_str(s["cover"].as_str().unwrap()).unwrap();
        assert_eq!(
            cover["slides"].as_array().unwrap().len(),
            1,
            "cut to one slide"
        );
    }
}

fn theme(name: &str, accent: &str) -> Value {
    json!({
        "name": name,
        "fonts": { "heading": "serif", "body": "sans" },
        "colors": {
            "background": "#101010", "text": "#eeeeee", "heading": "#ffffff",
            "accent": accent, "accent2": "#00ff88", "muted": "#888888", "surface": "#202020"
        }
    })
}

#[tokio::test]
async fn slide_themes_create_list_update_delete() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let url = "/api/v1/slide-themes";

    let (st, created) = call(
        &app,
        Method::POST,
        url,
        &cookie,
        Some(theme("Night", "#ff0066")),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");
    assert_eq!(created["name"], "Night");
    assert_eq!(
        created["fonts"],
        json!({ "heading": "serif", "body": "sans" })
    );
    // Colours are stored upper-cased.
    assert_eq!(created["colors"]["accent"], "#FF0066");
    assert!(created["updated_at"].is_string());
    let id = created["id"].as_str().unwrap().to_owned();

    let (st, list) = call(&app, Method::GET, url, &cookie, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["themes"].as_array().unwrap().len(), 1);
    assert_eq!(list["themes"][0]["id"], id.as_str());

    // Same name again, and a built-in's name, are conflicts.
    let (st, dup) = call(
        &app,
        Method::POST,
        url,
        &cookie,
        Some(theme("Night", "#112233")),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{dup}");
    assert_eq!(dup["field"], "name");
    let (st, _) = call(
        &app,
        Method::POST,
        url,
        &cookie,
        Some(theme("light", "#112233")),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    // A bad colour is refused.
    let (st, bad) = call(&app, Method::POST, url, &cookie, Some(theme("Bad", "#12"))).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");

    let one = format!("{url}/{id}");
    let (st, upd) = call(
        &app,
        Method::PATCH,
        &one,
        &cookie,
        Some(json!({ "name": "Midnight", "fonts": { "heading": "mono", "body": "mono" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{upd}");
    assert_eq!(upd["name"], "Midnight");
    assert_eq!(upd["fonts"]["heading"], "mono");
    assert_eq!(
        upd["colors"]["accent"], "#FF0066",
        "unsent colours are kept"
    );

    let missing = format!("{url}/{}", Uuid::new_v4());
    let (st, _) = call(
        &app,
        Method::PATCH,
        &missing,
        &cookie,
        Some(json!({ "name": "X" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(&app, Method::DELETE, &missing, &cookie, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = call(&app, Method::DELETE, &one, &cookie, None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, list) = call(&app, Method::GET, url, &cookie, None).await;
    assert!(list["themes"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn slide_themes_are_private_to_their_owner() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let bob = other_user(&f.db.pool, f.ws).await;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO deck_themes (workspace_id, user_id, name, fonts, colors) VALUES ($1, $2, 'Bobs', $3, $4) RETURNING id",
    )
    .bind(f.ws)
    .bind(bob)
    .bind(json!({ "heading": "sans", "body": "sans" }))
    .bind(json!({
        "background": "#000000", "text": "#FFFFFF", "heading": "#FFFFFF", "accent": "#FF0000",
        "accent2": "#00FF00", "muted": "#888888", "surface": "#111111"
    }))
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let (st, _) = call(
        &app,
        Method::DELETE,
        &format!("/api/v1/slide-themes/{id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, list) = call(&app, Method::GET, "/api/v1/slide-themes", &cookie, None).await;
    assert!(list["themes"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn design_duplicate_save_resolve_and_ownership() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (chat, cv) = make_canvas(&f, f.user, "design", "Landing", &design_body()).await;

    // Duplicate: 201 MyCanvas of a new design in a new chat.
    let (st, dup) = call(
        &app,
        Method::POST,
        &format!("/api/v1/designs/{cv}/duplicate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{dup}");
    assert_eq!(dup["kind"], "design");
    assert_eq!(dup["title"], "Copy of Landing");
    assert_ne!(dup["id"], cv.to_string().as_str());
    assert_ne!(dup["chat_id"], chat.to_string().as_str());
    assert!(dup["chat_title"].is_string() && dup["updated_at"].is_string());

    // Save: a new version; a stale base is a conflict.
    let versions = format!("/api/v1/designs/{cv}/versions");
    let (st, v) = call(
        &app,
        Method::POST,
        &versions,
        &cookie,
        Some(json!({ "base_seq": 1, "body": design_body(), "note": "tweak" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["seq"], 2);
    assert_eq!(v["note"], "tweak");
    assert_eq!(v["author_type"], "user");
    assert!(v["body"].is_string() && v["created_at"].is_string());
    let (st, _) = call(
        &app,
        Method::POST,
        &versions,
        &cookie,
        Some(json!({ "base_seq": 1, "body": design_body() })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Resolve a pending proposal: accepting its only op writes a version.
    let pid: Uuid = sqlx::query_scalar(
        "INSERT INTO design_proposals (canvas_id, chat_id, agent_id, base_seq, summary, ops) \
         VALUES ($1, $2, $3, 2, 'Add a page', $4) RETURNING id",
    )
    .bind(cv)
    .bind(chat)
    .bind(Uuid::new_v4())
    .bind(json!([{ "op": "add_page", "page": { "id": "p_extra", "name": "Extra", "children": [] }, "why": "more room" }]))
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let resolve = format!("/api/v1/designs/{cv}/proposals/{pid}/resolve");
    let (st, none) = call(
        &app,
        Method::POST,
        &format!("/api/v1/designs/{cv}/proposals/{}/resolve", Uuid::new_v4()),
        &cookie,
        Some(json!({ "decisions": [{ "i": 0, "state": "accepted" }] })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{none}");
    let (st, res) = call(
        &app,
        Method::POST,
        &resolve,
        &cookie,
        Some(json!({ "decisions": [{ "i": 0, "state": "accepted" }] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{res}");
    assert_eq!(res["proposal"]["id"], pid.to_string().as_str());
    assert_eq!(res["proposal"]["status"], "resolved");
    assert_eq!(res["proposal"]["result_seq"], 3);
    assert_eq!(res["proposal"]["decisions"][0]["state"], "accepted");
    assert_eq!(res["proposal"]["deps"], json!([[]]));
    assert_eq!(res["proposal"]["ops"][0]["op"], "add_page");
    assert_eq!(res["version"]["seq"], 3);
    assert!(res["version"]["body"].as_str().unwrap().contains("p_extra"));
    // Resolving again: no longer pending.
    let (st, _) = call(
        &app,
        Method::POST,
        &resolve,
        &cookie,
        Some(json!({ "decisions": [{ "i": 0, "state": "accepted" }] })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Someone else's design (and a non-design canvas) is a 404 for each route.
    let bob = other_user(&f.db.pool, f.ws).await;
    let (_, theirs) = make_canvas(&f, bob, "design", "Secret", &design_body()).await;
    let (_, doc) = make_canvas(&f, f.user, "text", "A doc", "words").await;
    for id in [theirs, doc] {
        for (m, tail, body) in [
            (Method::POST, "duplicate", None),
            (
                Method::POST,
                "versions",
                Some(json!({ "base_seq": 1, "body": design_body() })),
            ),
            (Method::GET, "render", None),
            (
                Method::POST,
                &*format!("proposals/{pid}/resolve"),
                Some(json!({ "decisions": [] })),
            ),
        ] {
            let (st, _) = call(
                &app,
                m,
                &format!("/api/v1/designs/{id}/{tail}"),
                &cookie,
                body,
            )
            .await;
            assert_eq!(st, StatusCode::NOT_FOUND, "{id} {tail}");
        }
        let r = upload(
            &app,
            &format!("/api/v1/designs/{id}/library"),
            &cookie,
            "x.png",
            PNG,
        )
        .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn design_render_validates_and_reports_an_unavailable_worker() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (_, cv) = make_canvas(
        &f,
        f.user,
        "design",
        "Landing",
        &vesper_knowledge::design::starter("diagram").unwrap(),
    )
    .await;
    let base = format!("/api/v1/designs/{cv}/render");

    let (st, e) = call(
        &app,
        Method::GET,
        &format!("{base}?node=n_a&page=p_a"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(e["field"], "page");
    let (st, e) = call(&app, Method::GET, &format!("{base}?scale=9"), &cookie, None).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(e["field"], "scale");
    let (st, e) = call(
        &app,
        Method::GET,
        &format!("{base}?node=n_missing"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(e["field"], "node");
    let (st, e) = call(
        &app,
        Method::GET,
        &format!("{base}?page=p_missing"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(e["field"], "page");

    // The in-process Rust design engine renders directly without an external worker.
    let req = Request::builder()
        .uri(&base)
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["content-type"], "image/png");
    let body_bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    assert!(body_bytes.len() > 8 && &body_bytes[1..4] == b"PNG");
}

#[tokio::test]
async fn design_export_is_kept_in_the_library_once_per_content() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (chat, cv) = make_canvas(&f, f.user, "design", "Landing", &design_body()).await;
    let url = format!("/api/v1/designs/{cv}/library");

    let r = upload(&app, &url, &cookie, "Hero shot.png", PNG).await;
    assert_eq!(
        r.status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&r.bytes)
    );
    let item = r.json();
    assert_eq!(item["kind"], "export");
    assert_eq!(item["title"], "Hero shot");
    assert_eq!(item["filename"], "Hero shot.png");
    assert_eq!(item["content_type"], "image/png");
    assert_eq!(item["size_bytes"], PNG.len());
    assert_eq!(item["chat_id"], chat.to_string().as_str());
    assert_eq!(item["export_source"]["id"], cv.to_string().as_str());
    assert_eq!(item["export_source"]["kind"], "designs");
    assert_eq!(item["export_source"]["status"], "current");
    assert_eq!(item["export_source"]["title"], "Landing");

    // The same bytes again return the same item.
    let again = upload(&app, &url, &cookie, "Hero shot.png", PNG).await;
    assert_eq!(again.status, StatusCode::CREATED);
    assert_eq!(again.json()["id"], item["id"]);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM library_items WHERE kind = 'export'")
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(n, 1);

    // The file's content decides its type: a PDF named .png is stored as .pdf.
    let pdf = upload(&app, &url, &cookie, "plan.png", b"%PDF-1.7 body").await;
    assert_eq!(pdf.status, StatusCode::CREATED);
    assert_eq!(pdf.json()["filename"], "plan.pdf");
    assert_eq!(pdf.json()["content_type"], "application/pdf");

    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4"/></svg>"#;
    let s = upload(&app, &url, &cookie, "logo.svg", svg).await;
    assert_eq!(
        s.status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&s.bytes)
    );
    assert_eq!(s.json()["content_type"], "image/svg+xml");

    // Refusals store nothing.
    let bad = upload(&app, &url, &cookie, "x.txt", b"plain text").await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad.json()["field"], "file");
    let empty = upload(&app, &url, &cookie, "x.png", b"").await;
    assert_eq!(empty.status, StatusCode::UNPROCESSABLE_ENTITY);
    let none = send(
        &app,
        Method::POST,
        &url,
        &cookie,
        Some(&format!("multipart/form-data; boundary={BOUNDARY}")),
        format!("--{BOUNDARY}--\r\n").into_bytes(),
    )
    .await;
    assert_eq!(none.status, StatusCode::UNPROCESSABLE_ENTITY);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM library_items WHERE kind = 'export'")
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(n, 3);
}

/// A stored-entry zip holding just the named (empty) files.
fn zip_of(names: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for name in names {
        let offset = out.len() as u32;
        out.extend_from_slice(&[0x50, 0x4b, 3, 4, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        out.extend_from_slice(&[0; 12]); // crc, sizes
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(name.as_bytes());
        central.extend_from_slice(&[0x50, 0x4b, 1, 2, 20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        central.extend_from_slice(&[0; 12]);
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0; 12]);
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let start = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&[0x50, 0x4b, 5, 6, 0, 0, 0, 0]);
    out.extend_from_slice(&(names.len() as u16).to_le_bytes());
    out.extend_from_slice(&(names.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out
}

#[tokio::test]
async fn deck_duplicate_and_export() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (_, cv) = make_canvas(&f, f.user, "deck", "Q3 review", &deck_body()).await;

    let (st, dup) = call(
        &app,
        Method::POST,
        &format!("/api/v1/slides/{cv}/duplicate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{dup}");
    assert_eq!(dup["kind"], "deck");
    assert_eq!(dup["title"], "Copy of Q3 review");
    assert_ne!(dup["id"], cv.to_string().as_str());

    let url = format!("/api/v1/slides/{cv}/library");
    let pdf = upload(&app, &url, &cookie, "Q3 review.pdf", b"%PDF-1.4 x").await;
    assert_eq!(
        pdf.status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&pdf.bytes)
    );
    let item = pdf.json();
    assert_eq!(item["content_type"], "application/pdf");
    assert_eq!(item["filename"], "Q3 review.pdf");
    assert_eq!(item["detail"], "1 slide");
    assert_eq!(item["export_source"]["kind"], "slides");
    assert_eq!(item["export_source"]["status"], "current");

    let pptx = upload(
        &app,
        &url,
        &cookie,
        "deck.pptx",
        &zip_of(&["[Content_Types].xml", "ppt/presentation.xml"]),
    )
    .await;
    assert_eq!(
        pptx.status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&pptx.bytes)
    );
    assert_eq!(
        pptx.json()["content_type"],
        "application/vnd.openxmlformats-officedocument.presentationml.presentation"
    );
    assert_eq!(pptx.json()["filename"], "deck.pptx");

    let other_zip = upload(&app, &url, &cookie, "x.zip", &zip_of(&["a.txt"])).await;
    assert_eq!(other_zip.status, StatusCode::UNPROCESSABLE_ENTITY);

    // Someone else's deck, and a doc, are 404s.
    let bob = other_user(&f.db.pool, f.ws).await;
    let (_, theirs) = make_canvas(&f, bob, "deck", "Secret", &deck_body()).await;
    let (_, doc) = make_canvas(&f, f.user, "text", "A doc", "words").await;
    for id in [theirs, doc] {
        let (st, _) = call(
            &app,
            Method::POST,
            &format!("/api/v1/slides/{id}/duplicate"),
            &cookie,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        let r = upload(
            &app,
            &format!("/api/v1/slides/{id}/library"),
            &cookie,
            "x.pdf",
            b"%PDF-1",
        )
        .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn doc_library_reviewed_and_wiki() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (_, cv) = make_canvas(
        &f,
        f.user,
        "text",
        "Rollback runbook",
        "# Steps\n\nRoll back the deploy now.",
    )
    .await;

    // Library: Markdown export; the same text again returns the same item.
    let lib = format!("/api/v1/docs/{cv}/library");
    let (st, item) = call(&app, Method::POST, &lib, &cookie, None).await;
    assert_eq!(st, StatusCode::CREATED, "{item}");
    assert_eq!(item["kind"], "export");
    assert_eq!(item["title"], "Rollback runbook");
    assert_eq!(item["filename"], "Rollback runbook.md");
    assert_eq!(item["content_type"], "text/markdown; charset=utf-8");
    assert_eq!(item["detail"], "6 words");
    assert_eq!(item["export_source"]["kind"], "docs");
    let (_, again) = call(&app, Method::POST, &lib, &cookie, None).await;
    assert_eq!(again["id"], item["id"]);

    // Reviewed: moves up to a real version, never back, 422 past the last.
    let reviewed = format!("/api/v1/docs/{cv}/reviewed");
    let (st, r) = call(
        &app,
        Method::POST,
        &reviewed,
        &cookie,
        Some(json!({ "seq": 1 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r, json!({ "reviewed_seq": 1 }));
    let (st, e) = call(
        &app,
        Method::POST,
        &reviewed,
        &cookie,
        Some(json!({ "seq": 7 })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(e["field"], "seq");

    // Wiki: published as a shared page, 409 when it exists unless replaced.
    let wiki = format!("/api/v1/docs/{cv}/wiki");
    let (st, p) = call(&app, Method::POST, &wiki, &cookie, Some(json!({}))).await;
    assert_eq!(st, StatusCode::CREATED, "{p}");
    assert_eq!(p, json!({ "path": "Rollback runbook", "created": true }));
    let (st, e) = call(&app, Method::POST, &wiki, &cookie, Some(json!({}))).await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    let (st, p) = call(
        &app,
        Method::POST,
        &wiki,
        &cookie,
        Some(json!({ "replace": true })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{p}");
    assert_eq!(p["created"], false);
    let (st, p) = call(
        &app,
        Method::POST,
        &wiki,
        &cookie,
        Some(json!({ "path": "Ops/Rollback" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{p}");
    assert_eq!(p["path"], "Ops/Rollback");
    let (st, _) = call(
        &app,
        Method::POST,
        &wiki,
        &cookie,
        Some(json!({ "path": "Bad#path" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let body: String = sqlx::query_scalar(
        "SELECT v.body_md FROM artifacts a JOIN artifact_versions v ON v.id = a.current_version_id \
         WHERE a.type = 'note' AND a.path = 'Ops/Rollback'",
    )
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert!(body.starts_with("# Steps"), "{body}");
    assert!(
        body.contains("_Promoted from the Doc “Rollback runbook” on "),
        "{body}"
    );

    // Someone else's document, and a deck, are 404 / 422.
    let bob = other_user(&f.db.pool, f.ws).await;
    let (_, theirs) = make_canvas(&f, bob, "text", "Secret", "x").await;
    for tail in ["library", "reviewed", "wiki"] {
        let (st, _) = call(
            &app,
            Method::POST,
            &format!("/api/v1/docs/{theirs}/{tail}"),
            &cookie,
            Some(json!({ "seq": 1 })),
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{tail}");
    }
    let (_, deck) = make_canvas(&f, f.user, "deck", "A deck", &deck_body()).await;
    for tail in ["library", "wiki"] {
        let (st, _) = call(
            &app,
            Method::POST,
            &format!("/api/v1/docs/{deck}/{tail}"),
            &cookie,
            Some(json!({})),
        )
        .await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{tail}");
    }
}

#[tokio::test]
async fn send_canvas_comments_opens_drafts_and_posts_a_message() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (chat, cv) = make_canvas(&f, f.user, "text", "Notes", "Hello brave world").await;
    let canvases = CanvasService::new(f.db.pool.clone());
    let draft = canvases
        .add_comment(
            chat,
            cv,
            vesper_knowledge::canvas::NewComment {
                seq: 1,
                start: Some(6),
                end: Some(11),
                body: "Is brave right?".to_owned(),
                ..Default::default()
            },
            &Actor {
                kind: "user".to_owned(),
                id: f.user,
            },
        )
        .await
        .unwrap();

    let url = format!("/api/v1/chats/{chat}/canvases/{cv}/comments/send");
    let r = send(
        &app,
        Method::POST,
        &url,
        &cookie,
        Some("application/json"),
        json!({ "comment_ids": [draft.id] })
            .to_string()
            .into_bytes(),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&r.bytes)
    );
    assert!(r.headers.get(header::CONTENT_TYPE).is_none());

    let (status, sent): (String, Option<Uuid>) =
        sqlx::query_as("SELECT status, sent_in_message_id FROM chat_canvas_comments WHERE id = $1")
            .bind(draft.id)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    assert_eq!(status, "open");
    let msg = sent.expect("comment is tied to the message");
    let (body, refs): (String, Value) =
        sqlx::query_as("SELECT body_md, context_refs FROM chat_messages WHERE id = $1")
            .bind(msg)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    assert_eq!(body, "I left 1 comment on “Notes”.");
    assert_eq!(refs[0]["kind"], "canvas");
    assert_eq!(refs[0]["id"], cv.to_string().as_str());

    // A custom message is used as written.
    let second = canvases
        .add_comment(
            chat,
            cv,
            vesper_knowledge::canvas::NewComment {
                seq: 1,
                start: Some(0),
                end: Some(5),
                body: "Greeting?".to_owned(),
                ..Default::default()
            },
            &Actor {
                kind: "user".to_owned(),
                id: f.user,
            },
        )
        .await
        .unwrap();
    let (st, e) = call(
        &app,
        Method::POST,
        &url,
        &cookie,
        Some(json!({ "comment_ids": [second.id], "message": "  please look  " })),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{e}");
    let last: String = sqlx::query_scalar(
        "SELECT body_md FROM chat_messages WHERE session_id = $1 AND role = 'user' ORDER BY seq DESC LIMIT 1",
    )
    .bind(chat)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(last, "please look");

    // An unknown comment is refused; an empty list too.
    let (st, e) = call(
        &app,
        Method::POST,
        &url,
        &cookie,
        Some(json!({ "comment_ids": [Uuid::new_v4()] })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    let (st, _) = call(
        &app,
        Method::POST,
        &url,
        &cookie,
        Some(json!({ "comment_ids": [] })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Someone else's chat, and a canvas from another chat, are 404s.
    let bob = other_user(&f.db.pool, f.ws).await;
    let (bobs_chat, bobs_cv) = make_canvas(&f, bob, "text", "Secret", "x").await;
    let body = Some(json!({ "comment_ids": [draft.id] }));
    let (st, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/chats/{bobs_chat}/canvases/{bobs_cv}/comments/send"),
        &cookie,
        body.clone(),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/chats/{chat}/canvases/{bobs_cv}/comments/send"),
        &cookie,
        body,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}
