//! DB-backed HTTP tests for the Knowledge folder, network, heading, template,
//! import and wiki export/import routes (`routes/knowledge_wiki.rs`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt as _;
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

async fn call_raw(
    app: &Router,
    method: Method,
    path: &str,
    cookie: &str,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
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
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, headers, bytes.to_vec())
}

async fn create_page(app: &Router, cookie: &str, path: &str, body: &str) {
    let (st, v) = call(
        app,
        Method::POST,
        "/api/v1/knowledge/pages",
        cookie,
        Some(json!({ "path": path, "body_md": body })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "create {path}: {v}");
}

/// `(id, path)` of the caller's pages, sorted by path.
async fn pages(app: &Router, cookie: &str) -> Vec<(String, String)> {
    let (st, table) = call(app, Method::GET, "/api/v1/knowledge/pages", cookie, None).await;
    assert_eq!(st, StatusCode::OK);
    let mut out: Vec<(String, String)> = table["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["id"].as_str().unwrap().to_owned(),
                r["path"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

fn id_of(all: &[(String, String)], path: &str) -> String {
    all.iter()
        .find(|(_, p)| p == path)
        .unwrap_or_else(|| panic!("no page {path} in {all:?}"))
        .0
        .clone()
}

#[tokio::test]
async fn folder_move_and_delete_act_on_every_page_under_it() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    create_page(&app, &cookie, "Old/One", "# One\nbody").await;
    create_page(&app, &cookie, "Old/Sub/Two", "# Two\nbody").await;
    create_page(&app, &cookie, "Keep/Three", "# Three\nbody").await;
    let before = pages(&app, &cookie).await;

    let (st, out) = call(
        &app,
        Method::POST,
        "/api/v1/knowledge/folders/move",
        &cookie,
        Some(json!({ "from": "Old", "to": "New" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{out}");
    let mut moved: Vec<String> = out["moved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    moved.sort();
    let mut want = vec![id_of(&before, "Old/One"), id_of(&before, "Old/Sub/Two")];
    want.sort();
    assert_eq!(moved, want);
    let after: Vec<String> = pages(&app, &cookie)
        .await
        .into_iter()
        .map(|p| p.1)
        .collect();
    assert_eq!(after, ["Keep/Three", "New/One", "New/Sub/Two"]);

    // Moving a folder into itself, an unknown folder and unknown fields are refused.
    let (st, _) = call(
        &app,
        Method::POST,
        "/api/v1/knowledge/folders/move",
        &cookie,
        Some(json!({ "from": "New", "to": "New/Inside" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = call(
        &app,
        Method::POST,
        "/api/v1/knowledge/folders/move",
        &cookie,
        Some(json!({ "from": "Nope", "to": "Elsewhere" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(
        &app,
        Method::POST,
        "/api/v1/knowledge/folders/move",
        &cookie,
        Some(json!({ "from": "New", "to": "X", "bogus": 1 })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, out) = call(
        &app,
        Method::POST,
        "/api/v1/knowledge/folders/delete",
        &cookie,
        Some(json!({ "folder": "New" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{out}");
    assert_eq!(out["deleted"].as_array().unwrap().len(), 2);
    let after: Vec<String> = pages(&app, &cookie)
        .await
        .into_iter()
        .map(|p| p.1)
        .collect();
    assert_eq!(after, ["Keep/Three"]);
    let (st, _) = call(
        &app,
        Method::POST,
        "/api/v1/knowledge/folders/delete",
        &cookie,
        Some(json!({ "folder": "New" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn network_headings_and_templates_return_real_data() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    create_page(
        &app,
        &cookie,
        "Net/Alpha",
        "# Alpha\n\n## Deep Heading\n\nsee [[Net/Beta]] and [[Ghost Page]]",
    )
    .await;
    create_page(&app, &cookie, "Net/Beta", "# Beta\n\nplain").await;
    let all = pages(&app, &cookie).await;
    let (alpha, beta) = (id_of(&all, "Net/Alpha"), id_of(&all, "Net/Beta"));

    let (st, net) = call(
        &app,
        Method::GET,
        "/api/v1/knowledge/network",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let nodes = net["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 2, "{net}");
    assert_eq!(nodes[0]["path"], "Net/Alpha");
    assert_eq!(nodes[0]["audience"], "private");
    let links = net["links"].as_array().unwrap();
    assert!(
        links
            .iter()
            .any(|l| l["source"] == alpha.as_str() && l["target"] == beta.as_str()),
        "resolved link missing: {net}"
    );
    assert!(
        links
            .iter()
            .any(|l| l["source"] == alpha.as_str() && l["unresolved"] == "Ghost Page"),
        "unresolved link missing: {net}"
    );

    let (st, h) = call(
        &app,
        Method::GET,
        "/api/v1/knowledge/headings?q=deep",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let heads = h["headings"].as_array().unwrap();
    assert_eq!(heads.len(), 1, "{h}");
    assert_eq!(heads[0]["heading"], "Deep Heading");
    assert_eq!(heads[0]["page_id"], alpha.as_str());
    assert_eq!(heads[0]["page_path"], "Net/Alpha");
    assert_eq!(heads[0]["level"], 2);

    let (st, t) = call(
        &app,
        Method::GET,
        "/api/v1/knowledge/templates",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(t["templates"].as_object().unwrap().len(), 6);
    assert!(
        t["templates"]["Daily"]
            .as_str()
            .unwrap()
            .contains("{{date}}")
    );
}

#[tokio::test]
async fn controls_chat_legacy_and_canvas_page_lookups() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    create_page(&app, &cookie, "Wiki/Doc", "# Doc\nbody").await;
    let id = id_of(&pages(&app, &cookie).await, "Wiki/Doc");

    let (st, page) = call(
        &app,
        Method::PUT,
        &format!("/api/v1/knowledge/pages/{id}/controls"),
        &cookie,
        Some(json!({ "direct": true, "paused": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    assert_eq!(page["id"], id.as_str());
    assert_eq!(page["direct"], true);
    assert_eq!(page["paused"], false);
    assert_eq!(page["kind"], "document");
    assert!(page["embeds"].is_array() && page["versions"].is_array());
    let (_, page) = call(
        &app,
        Method::PUT,
        &format!("/api/v1/knowledge/pages/{id}/controls"),
        &cookie,
        Some(json!({ "direct": false, "paused": true })),
    )
    .await;
    assert_eq!(page["direct"], false);
    assert_eq!(page["paused"], true);
    let (st, _) = call(
        &app,
        Method::PUT,
        &format!("/api/v1/knowledge/pages/{}/controls", uuid::Uuid::new_v4()),
        &cookie,
        Some(json!({ "direct": true })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // A chat that isn't the caller's (or doesn't exist) is a 404.
    let (st, _) = call(
        &app,
        Method::PUT,
        &format!("/api/v1/knowledge/pages/{id}/chat"),
        &cookie,
        Some(json!({ "chat_id": uuid::Uuid::new_v4() })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // The caller's own chat attaches to the page and shows as its chat_id.
    let (st, created) = call(
        &app,
        Method::POST,
        "/api/v1/chats",
        &cookie,
        Some(json!({ "title": "Notes chat" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");
    let chat: uuid::Uuid = created["id"].as_str().unwrap().parse().unwrap();
    let (st, page) = call(
        &app,
        Method::PUT,
        &format!("/api/v1/knowledge/pages/{id}/chat"),
        &cookie,
        Some(json!({ "chat_id": chat })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    assert_eq!(page["chat_id"], chat.to_string());
    let docked: i64 = sqlx::query_scalar("SELECT count(*) FROM dock_chats WHERE chat_id = $1")
        .bind(chat)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(docked, 1);

    let (st, legacy) = call(
        &app,
        Method::GET,
        "/api/v1/knowledge/legacy?path=/wiki/Wiki%2FDoc",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{legacy}");
    assert_eq!(legacy["id"], id.as_str());
    assert!(
        legacy["url"]
            .as_str()
            .unwrap()
            .starts_with(&format!("/knowledge/{id}/"))
    );
    let (st, _) = call(
        &app,
        Method::GET,
        "/api/v1/knowledge/legacy?path=/other",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = call(
        &app,
        Method::GET,
        &format!(
            "/api/v1/knowledge/legacy?path=/apps/docs/{}",
            uuid::Uuid::new_v4()
        ),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = call(
        &app,
        Method::GET,
        &format!("/api/v1/wiki/canvas-pages/{}", uuid::Uuid::new_v4()),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, c) = call(
        &app,
        Method::GET,
        &format!("/api/v1/wiki/pages/{id}/citations"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert_eq!(c["runs"], 0);
    assert_eq!(c["chats"], 0);
    assert_eq!(c["citations"], json!([]));
    assert_eq!(c["unlinked"], json!([]));
    let (st, _) = call(
        &app,
        Method::GET,
        &format!("/api/v1/wiki/pages/{}/citations", uuid::Uuid::new_v4()),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn reviews_assets_attachments_and_imports_have_their_shapes() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    let (st, r) = call(
        &app,
        Method::GET,
        "/api/v1/knowledge/reviews",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r, json!({ "reviews": [] }));

    // POST /knowledge/assets (knowledge.rs) and GET (here) share a path.
    let (st, _, _) = call_raw(
        &app,
        Method::POST,
        "/api/v1/knowledge/assets?filename=pic.png",
        &cookie,
        Some("image/png"),
        b"\x89PNG\r\n\x1a\nrest".to_vec(),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, a) = call(
        &app,
        Method::GET,
        "/api/v1/knowledge/assets?q=PIC",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let images = a["images"].as_array().unwrap();
    assert_eq!(images.len(), 1, "{a}");
    assert_eq!(images[0]["title"], "pic.png");
    assert_eq!(images[0]["content_type"], "image/png");
    assert!(
        images[0]["ref"]
            .as_str()
            .unwrap()
            .starts_with("attachment:")
    );

    let (st, att) = call(
        &app,
        Method::GET,
        "/api/v1/knowledge/attachments",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(att["folder"], "attachments");
    let list = att["attachments"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{att}");
    assert_eq!(list[0]["filename"], "pic.png");
    assert_eq!(list[0]["path"], "attachments/pic.png");
    assert_eq!(list[0]["is_owner"], true);
    assert_eq!(list[0]["usage_count"], 0);
    assert_eq!(list[0]["used_in"], json!([]));
    assert!(
        list[0]["url"]
            .as_str()
            .unwrap()
            .starts_with("/api/v1/knowledge/assets/")
    );

    // Imports: none yet; then one in preview that can be confirmed, and one canceled.
    let (st, l) = call(
        &app,
        Method::GET,
        "/api/v1/knowledge/imports",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(l, json!({ "imports": [] }));
    let user: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users LIMIT 1")
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    let ws: uuid::Uuid = sqlx::query_scalar("SELECT workspace_id FROM users WHERE id = $1")
        .bind(user)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    let mut ids = Vec::new();
    for _ in 0..2 {
        let id: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO knowledge_imports (workspace_id, user_id, blob_key, folder, state)
VALUES ($1, $2, 'k', 'Vault', 'preview') RETURNING id",
        )
        .bind(ws)
        .bind(user)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
        ids.push(id);
    }
    let (st, job) = call(
        &app,
        Method::GET,
        &format!("/api/v1/knowledge/imports/{}", ids[0]),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{job}");
    assert_eq!(job["state"], "preview");
    assert_eq!(job["folder"], "Vault");
    assert_eq!(job["files_done"], 0);
    for k in [
        "plan",
        "report",
        "error",
        "policy",
        "created_at",
        "updated_at",
    ] {
        assert!(job.get(k).is_some(), "missing {k}: {job}");
    }
    let (_, l) = call(
        &app,
        Method::GET,
        "/api/v1/knowledge/imports",
        &cookie,
        None,
    )
    .await;
    assert_eq!(l["imports"].as_array().unwrap().len(), 2);

    let (st, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/knowledge/imports/{}/confirm", ids[0]),
        &cookie,
        Some(json!({ "policy": "nonsense" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, job) = call(
        &app,
        Method::POST,
        &format!("/api/v1/knowledge/imports/{}/confirm", ids[0]),
        &cookie,
        Some(json!({ "policy": "keep_both" })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["state"], "queued_commit");
    assert_eq!(job["policy"], "keep_both");
    // Confirming twice is a 404; canceling a confirmed one is a 409.
    let (st, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/knowledge/imports/{}/confirm", ids[0]),
        &cookie,
        Some(json!({ "policy": "skip" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/knowledge/imports/{}/cancel", ids[0]),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, job) = call(
        &app,
        Method::POST,
        &format!("/api/v1/knowledge/imports/{}/cancel", ids[1]),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{job}");
    assert_eq!(job["state"], "undone");
    let (st, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/knowledge/imports/{}/cancel", uuid::Uuid::new_v4()),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

fn multipart(boundary: &str, name: &str, data: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"vault.zip\"\r\nContent-Type: application/zip\r\n\r\n"
    )
    .into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    out
}

#[tokio::test]
async fn wiki_export_zips_pages_and_import_restores_them() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    create_page(&app, &cookie, "Vault/Note", "# Note\nexported body").await;

    let (st, headers, zip) = call_raw(
        &app,
        Method::GET,
        "/api/v1/wiki/export",
        &cookie,
        None,
        vec![],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "application/zip");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        "attachment; filename=\"vesper-wiki.zip\""
    );
    assert!(zip.starts_with(b"PK"), "not a zip");
    assert!(
        zip.windows(13).any(|w| w == b"Vault/Note.md"),
        "export lacks Vault/Note.md"
    );

    // Delete the page, then import the export: it comes back.
    let id = id_of(&pages(&app, &cookie).await, "Vault/Note");
    let (st, _) = call(
        &app,
        Method::DELETE,
        &format!("/api/v1/knowledge/pages/{id}"),
        &cookie,
        None,
    )
    .await;
    assert!(st.is_success(), "delete page: {st}");
    assert!(pages(&app, &cookie).await.is_empty());

    let boundary = "XBOUNDARYX";
    let (st, _, out) = call_raw(
        &app,
        Method::POST,
        "/api/v1/wiki/import",
        &cookie,
        Some(&format!("multipart/form-data; boundary={boundary}")),
        multipart(boundary, "file", &zip),
    )
    .await;
    let out: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(st, StatusCode::OK, "{out}");
    assert_eq!(out["created"], 1);
    assert_eq!(out["updated"], 0);
    assert_eq!(out["unchanged"], 0);
    assert_eq!(out["skipped"], json!([]));
    assert_eq!(
        pages(&app, &cookie)
            .await
            .into_iter()
            .map(|p| p.1)
            .collect::<Vec<_>>(),
        ["Vault/Note"]
    );

    // No `file` part, and a body that isn't a zip.
    let (st, _, _) = call_raw(
        &app,
        Method::POST,
        "/api/v1/wiki/import",
        &cookie,
        Some(&format!("multipart/form-data; boundary={boundary}")),
        multipart(boundary, "other", &zip),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _, _) = call_raw(
        &app,
        Method::POST,
        "/api/v1/wiki/import",
        &cookie,
        Some(&format!("multipart/form-data; boundary={boundary}")),
        multipart(boundary, "file", b"not a zip"),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn resolve_links_returns_openapi_batch_shape() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    create_page(
        &app,
        &cookie,
        "Guides/Launch Plan",
        "# Launch Plan\n\n## Checklist\n\nShip it.",
    )
    .await;
    let id = id_of(&pages(&app, &cookie).await, "Guides/Launch Plan");

    // Batch resolve: path, title with alias, section anchor, UUID, duplicate, and missing page.
    let (st, body) = call(
        &app,
        Method::GET,
        &format!(
            "/api/v1/knowledge/resolve?ref=Guides%2FLaunch%20Plan&ref=Launch%20Plan%7Cthe%20plan&ref=Guides%2FLaunch%20Plan%23Checklist&ref={id}&ref=Guides%2FLaunch%20Plan&ref=Missing%20Page"
        ),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");

    let links = body["links"].as_array().expect("links array");
    // Duplicate ref is deduplicated, leaving 5 distinct entries in order.
    assert_eq!(links.len(), 5, "{body}");

    assert_eq!(links[0]["ref"], "Guides/Launch Plan");
    assert_eq!(links[0]["target"]["kind"], "artifact");
    assert_eq!(links[0]["target"]["id"], id);
    assert_eq!(links[0]["target"]["artifact_type"], "note");
    assert_eq!(links[0]["target"]["href"], "/wiki/Guides/Launch%20Plan");

    assert_eq!(links[1]["ref"], "Launch Plan|the plan");
    assert_eq!(links[1]["target"]["kind"], "artifact");
    assert_eq!(links[1]["target"]["id"], id);
    assert_eq!(links[1]["target"]["href"], "/wiki/Guides/Launch%20Plan");

    assert_eq!(links[2]["ref"], "Guides/Launch Plan#Checklist");
    assert_eq!(links[2]["target"]["kind"], "section");
    assert_eq!(links[2]["target"]["id"], id);
    assert_eq!(links[2]["target"]["anchor"], "checklist");
    assert_eq!(
        links[2]["target"]["href"],
        "/wiki/Guides/Launch%20Plan#checklist"
    );

    assert_eq!(links[3]["ref"], id);
    assert_eq!(links[3]["target"]["kind"], "artifact");
    assert_eq!(links[3]["target"]["id"], id);

    assert_eq!(links[4]["ref"], "Missing Page");
    assert_eq!(links[4]["target"]["kind"], "unresolved");
    assert_eq!(links[4]["target"]["title"], "Missing Page");
    assert!(links[4]["target"].get("href").is_none());

    // Resolved href opens through /knowledge/legacy back to the canonical page URL.
    let resolved_href = links[0]["target"]["href"].as_str().unwrap();
    let encoded_href: String =
        url::form_urlencoded::byte_serialize(resolved_href.as_bytes()).collect();
    let (st, legacy) = call(
        &app,
        Method::GET,
        &format!("/api/v1/knowledge/legacy?path={encoded_href}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{legacy}");
    assert_eq!(legacy["id"], id);

    // Empty ref list returns an empty links array.
    let (st, empty) = call(
        &app,
        Method::GET,
        "/api/v1/knowledge/resolve",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{empty}");
    assert_eq!(empty["links"], json!([]));
}
