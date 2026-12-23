//! DB-backed HTTP tests for routes whose SQL named columns or tables the schema
//! doesn't have (found by preparing every query against a migrated database):
//! artifacts, canvas comments, highlights, link previews and the runner
//! environment.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use serde_json::{Value, json};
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

const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"/>"#;
const PNG_1X1: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

fn sha256_hex(s: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(s))
}

/// A report artifact with two versions and a mockup awaiting review.
async fn seed_artifacts(f: &Fixture) -> (Uuid, Uuid) {
    let report: Uuid = sqlx::query_scalar(
        "INSERT INTO artifacts (workspace_id, type, title, summary, author_type, author_id) \
         VALUES ($1, 'report', 'Quarterly report', 'sum', 'user', $2) RETURNING id",
    )
    .bind(f.ws)
    .bind(f.user)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    for (seq, label) in [(1, "v1"), (2, "v2")] {
        let v: Uuid = sqlx::query_scalar(
            "INSERT INTO artifact_versions (artifact_id, seq, label, body_md, created_by_type, created_by_id) \
             VALUES ($1, $2, $3, '# Heading\n\nbody', 'user', $4) RETURNING id",
        )
        .bind(report)
        .bind(seq)
        .bind(label)
        .bind(f.user)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
        sqlx::query("UPDATE artifacts SET current_version_id = $2 WHERE id = $1")
            .bind(report)
            .bind(v)
            .execute(&f.db.pool)
            .await
            .unwrap();
    }
    let mockup: Uuid = sqlx::query_scalar(
        "INSERT INTO artifacts (workspace_id, type, title, author_type, author_id) \
         VALUES ($1, 'mockup', 'Login screen', 'user', $2) RETURNING id",
    )
    .bind(f.ws)
    .bind(f.user)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let mv: Uuid = sqlx::query_scalar(
        "INSERT INTO artifact_versions (artifact_id, seq, label, body_md, content_type, review_state, created_by_type, created_by_id) \
         VALUES ($1, 1, 'v1', $2, 'image/svg+xml', 'pending', 'user', $3) RETURNING id",
    )
    .bind(mockup)
    .bind(SVG)
    .bind(f.user)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE artifacts SET current_version_id = $2 WHERE id = $1")
        .bind(mockup)
        .bind(mv)
        .execute(&f.db.pool)
        .await
        .unwrap();
    (report, mockup)
}

#[tokio::test]
async fn artifacts_list_get_and_content_use_the_real_columns() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (report, _mockup) = seed_artifacts(&f).await;

    // Summaries with counts for the tabs.
    let (st, list) = call(&app, Method::GET, "/api/v1/artifacts", &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert_eq!(list["counts"]["report"], 1);
    assert_eq!(list["counts"]["mockup"], 1);
    assert_eq!(list["counts"]["all"], 2);
    let items = list["artifacts"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let r = items.iter().find(|a| a["type"] == "report").unwrap();
    assert_eq!(r["title"], "Quarterly report");
    assert_eq!(r["version_label"], "v2");
    assert_eq!(r["content"]["kind"], "markdown");
    assert_eq!(r["content"]["sections"], 0);
    assert_eq!(r["author"]["name"], "Liam");
    let (_, only) = call(
        &app,
        Method::GET,
        "/api/v1/artifacts?type=mockup",
        &cookie,
        None,
    )
    .await;
    assert_eq!(only["artifacts"].as_array().unwrap().len(), 1);
    assert_eq!(only["artifacts"][0]["review_state"], "pending");
    assert_eq!(only["artifacts"][0]["content"]["kind"], "svg");
    let (_, found) = call(
        &app,
        Method::GET,
        "/api/v1/artifacts?q=quarterly",
        &cookie,
        None,
    )
    .await;
    assert_eq!(found["artifacts"].as_array().unwrap().len(), 1);

    // The full detail.
    let (st, a) = call(
        &app,
        Method::GET,
        &format!("/api/v1/artifacts/{report}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{a}");
    assert_eq!(a["title"], "Quarterly report");
    assert_eq!(a["body_md"], "# Heading\n\nbody");
    assert_eq!(a["current_version"]["label"], "v2");
    assert_eq!(a["versions"].as_array().unwrap().len(), 2);
    assert_eq!(a["versions"][0]["seq"], 2, "newest first");
    assert_eq!(a["author"]["type"], "user");
    assert!(a["outline"].is_array() && a["read_by"].is_array());
    assert_eq!(a["suggestions"], 0);

    let (st, _) = call(
        &app,
        Method::GET,
        &format!("/api/v1/artifacts/{}", Uuid::new_v4()),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Markdown text is served from the version row.
    let vid = a["current_version"]["id"].as_str().unwrap();
    let r = send(
        &app,
        Method::GET,
        &format!("/api/v1/artifacts/{report}/versions/{vid}/content"),
        &cookie,
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.bytes, b"# Heading\n\nbody");
    assert_eq!(
        r.headers[header::CONTENT_TYPE],
        "text/markdown; charset=utf-8"
    );
    assert_eq!(
        r.headers[header::CONTENT_DISPOSITION],
        "inline; filename=\"quarterly-report-v2.md\""
    );
}

#[tokio::test]
async fn artifact_content_serves_a_stored_file_from_its_blob_key() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let art: Uuid = sqlx::query_scalar(
        "INSERT INTO artifacts (workspace_id, type, title, author_type, author_id) \
         VALUES ($1, 'report', 'Spec PDF', 'user', $2) RETURNING id",
    )
    .bind(f.ws)
    .bind(f.user)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    f.state
        .blobs
        .put(
            "artifacts",
            "files/spec.pdf",
            std::io::Cursor::new(b"%PDF-1.4".to_vec()),
            8,
            "application/pdf",
        )
        .await
        .unwrap();
    let v: Uuid = sqlx::query_scalar(
        "INSERT INTO artifact_versions (artifact_id, seq, label, blob_key, filename, content_type, size_bytes, created_by_type, created_by_id) \
         VALUES ($1, 1, 'v1', 'files/spec.pdf', 'spec.pdf', 'application/pdf', 8, 'user', $2) RETURNING id",
    )
    .bind(art)
    .bind(f.user)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE artifacts SET current_version_id = $2 WHERE id = $1")
        .bind(art)
        .bind(v)
        .execute(&f.db.pool)
        .await
        .unwrap();

    let (st, a) = call(
        &app,
        Method::GET,
        &format!("/api/v1/artifacts/{art}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{a}");
    assert_eq!(a["body_md"], Value::Null);
    assert_eq!(a["current_version"]["content"]["kind"], "file");
    assert_eq!(a["current_version"]["content"]["filename"], "spec.pdf");

    let r = send(
        &app,
        Method::GET,
        &format!("/api/v1/artifacts/{art}/versions/{v}/content?download=true"),
        &cookie,
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.bytes, b"%PDF-1.4");
    assert_eq!(
        r.headers[header::CONTENT_DISPOSITION],
        "attachment; filename=\"spec.pdf\""
    );
}

#[tokio::test]
async fn mockup_review_records_the_decision_and_serves_its_snapshot() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (_, mockup) = seed_artifacts(&f).await;
    let (st, a) = call(
        &app,
        Method::GET,
        &format!("/api/v1/artifacts/{mockup}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{a}");
    let vid = a["current_version"]["id"].as_str().unwrap().to_owned();
    assert_eq!(a["current_version"]["review"]["state"], "pending");

    let url = format!("/api/v1/artifacts/{mockup}/versions/{vid}/review");
    // A snapshot of another source is refused.
    let (st, _) = call(
        &app,
        Method::POST,
        &url,
        &cookie,
        Some(json!({ "decision": "approved", "snapshot": {
            "png_base64": PNG_1X1, "renderer": "webkit", "source_sha256": sha256_hex("other") } })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    // No snapshot yet: 404.
    let r = send(
        &app,
        Method::GET,
        &format!("/api/v1/artifacts/{mockup}/versions/{vid}/review-snapshot"),
        &cookie,
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let (st, out) = call(
        &app,
        Method::POST,
        &url,
        &cookie,
        Some(json!({
            "decision": "changes_requested",
            "note": "Bigger button",
            "pins": [{ "x": 0.5, "y": 0.25, "text": "here" }],
            "snapshot": { "png_base64": PNG_1X1, "renderer": "webkit", "source_sha256": sha256_hex(SVG) },
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{out}");
    let review = &out["current_version"]["review"];
    assert_eq!(review["state"], "changes_requested");
    assert!(
        review["note"]
            .as_str()
            .unwrap()
            .starts_with("Bigger button")
    );
    assert_eq!(review["pins"][0]["text"], "here");
    assert_eq!(review["reviewed_by"]["name"], "Liam");
    assert_eq!(review["snapshot"]["renderer"], "webkit");

    let r = send(
        &app,
        Method::GET,
        &format!("/api/v1/artifacts/{mockup}/versions/{vid}/review-snapshot"),
        &cookie,
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers[header::CONTENT_TYPE], "image/png");
    assert!(r.bytes.starts_with(&[0x89, b'P', b'N', b'G']));

    // Approving without a snapshot clears the earlier one.
    let (st, out) = call(
        &app,
        Method::POST,
        &url,
        &cookie,
        Some(json!({ "decision": "approved" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{out}");
    assert_eq!(out["current_version"]["review"]["state"], "approved");
    assert!(out["current_version"]["review"].get("snapshot").is_none());
}

async fn set_comment_status(f: &Fixture, id: &str, status: &str) {
    sqlx::query("UPDATE chat_canvas_comments SET status = $2 WHERE id = $1::uuid")
        .bind(id)
        .bind(status)
        .execute(&f.db.pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn canvas_comments_follow_the_threaded_comment_schema() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (chat, cv) = make_canvas(&f, f.user, "text", "Notes", "Hello brave world").await;
    let base = format!("/api/v1/chats/{chat}/canvases/{cv}/comments");

    let (st, list) = call(&app, Method::GET, &base, &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert_eq!(list["comments"], json!([]));

    // A draft anchored on "brave".
    let (st, c) = call(
        &app,
        Method::POST,
        &base,
        &cookie,
        Some(json!({ "body": "Is brave right?", "seq": 1, "start": 6, "end": 11 })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{c}");
    assert_eq!(c["status"], "draft");
    assert_eq!(c["author_type"], "user");
    assert_eq!(c["anchor"]["quote"], "brave");
    assert_eq!(c["target_lost"], false);
    let id = c["id"].as_str().unwrap().to_owned();

    // A text canvas needs start and end.
    let (st, _) = call(
        &app,
        Method::POST,
        &base,
        &cookie,
        Some(json!({ "body": "x", "seq": 1 })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (_, list) = call(&app, Method::GET, &base, &cookie, None).await;
    assert_eq!(list["comments"].as_array().unwrap().len(), 1);
    assert_eq!(list["comments"][0]["id"], id.as_str());

    // A draft can't change status until it's sent.
    let (st, _) = call(
        &app,
        Method::PATCH,
        &format!("{base}/{id}"),
        &cookie,
        Some(json!({ "status": "resolved" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Replaces the passage with the suggestion.
    set_comment_status(&f, &id, "open").await;
    sqlx::query("UPDATE chat_canvas_comments SET suggestion = 'bold' WHERE id = $1::uuid")
        .bind(&id)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (st, v) = call(
        &app,
        Method::POST,
        &format!("{base}/{id}/apply"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["seq"], 2);
    assert_eq!(v["author_type"], "user");
    let (_, after) = call(&app, Method::GET, &base, &cookie, None).await;
    assert_eq!(after["comments"][0]["status"], "addressed");
    assert_eq!(after["comments"][0]["suggestion"], Value::Null);

    let (st, r) = call(
        &app,
        Method::PATCH,
        &format!("{base}/{id}"),
        &cookie,
        Some(json!({ "status": "resolved" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["status"], "resolved");
    let (st, _) = call(
        &app,
        Method::PATCH,
        &format!("{base}/{id}"),
        &cookie,
        Some(json!({ "status": "bogus" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Only a draft goes.
    let (st, _) = call(&app, Method::DELETE, &format!("{base}/{id}"), &cookie, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, d) = call(
        &app,
        Method::POST,
        &base,
        &cookie,
        Some(json!({ "body": "second", "seq": 2, "start": 0, "end": 5 })),
    )
    .await;
    let did = d["id"].as_str().unwrap();
    let (st, _) = call(
        &app,
        Method::DELETE,
        &format!("{base}/{did}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    // Someone else's chat is a 404.
    let (st, _) = call(
        &app,
        Method::GET,
        &format!("/api/v1/chats/{}/canvases/{cv}/comments", Uuid::new_v4()),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

/// An assistant reply in a fresh chat, on a chat run.
async fn assistant_reply(f: &Fixture, body: &str) -> (Uuid, Uuid) {
    let chat = f
        .state
        .runs
        .start_chat(
            f.ws,
            f.user,
            ChatInput {
                title: "Chat".to_owned(),
                ..ChatInput::default()
            },
        )
        .await
        .unwrap();
    let run: Uuid = sqlx::query_scalar(
        "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose) \
         SELECT $1, id, 'managed', 'waiting', '{}', 'claude', 'opus', 'chat' FROM agents \
         WHERE workspace_id = $1 LIMIT 1 RETURNING id",
    )
    .bind(f.ws)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let msg: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_messages (session_id, seq, role, body_md, harness, model, run_id) \
         VALUES ($1, (SELECT coalesce(max(seq), 0) + 1 FROM chat_messages WHERE session_id = $1), \
                 'assistant', $2, 'claude', 'opus', $3) RETURNING id",
    )
    .bind(chat.id)
    .bind(body)
    .bind(run)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    (chat.id, msg)
}

#[tokio::test]
async fn highlights_group_reply_turns_without_a_highlights_table() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    let today = chrono::Utc::now().date_naive();
    let url = format!("/api/v1/highlights?from={today}&to={today}");
    let (st, empty) = call(&app, Method::GET, &url, &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{empty}");
    assert_eq!(empty["buckets"], json!([]));

    assistant_reply(&f, "hello").await;
    let (st, out) = call(&app, Method::GET, &url, &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{out}");
    let b = &out["buckets"][0];
    assert_eq!(b["harness"], "claude");
    assert_eq!(b["model"], "opus");
    assert_eq!(b["turns"], 1);
    assert_eq!(b["timed_turns"], 0);
    assert_eq!(b["persona"], "Unknown persona");
    assert_eq!(b["reasons"], json!([]));

    let (st, _) = call(
        &app,
        Method::GET,
        "/api/v1/highlights?from=2025-01-02&to=2025-01-01",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = call(&app, Method::GET, "/api/v1/highlights", &cookie, None).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn link_previews_read_the_workspace_link_previews_table() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let url = "https://a.example/page";
    let (_, msg) =
        assistant_reply(&f, &format!("Try this:\n```recommend\n{url}\nWhy.\n```\n")).await;
    f.state
        .blobs
        .put(
            "artifacts",
            "link-previews/x",
            std::io::Cursor::new(b"\x89PNG".to_vec()),
            4,
            "image/png",
        )
        .await
        .unwrap();
    let preview: Uuid = sqlx::query_scalar(
        "INSERT INTO link_previews (workspace_id, url, kind, title, description, site, blob_key, image_type) \
         VALUES ($1, $2, 'site', 'A page', 'About it', 'A', 'link-previews/x', 'image/png') RETURNING id",
    )
    .bind(f.ws)
    .bind(url)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();

    let path = format!("/api/v1/chat-messages/{msg}/link-previews");
    let (st, out) = call(&app, Method::GET, &path, &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{out}");
    let (_, plan) = call(
        &app,
        Method::GET,
        &format!("{path}?plan=true"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(plan, json!({"count":1,"previews":[]}));
    let (_, one) = call(&app, Method::GET, &format!("{path}?index=0"), &cookie, None).await;
    assert_eq!(one, out);
    let (_, missing) = call(&app, Method::GET, &format!("{path}?index=1"), &cookie, None).await;
    assert_eq!(missing, json!({"previews":[]}));
    let p = &out["previews"][0];
    assert_eq!(p["url"], url);
    assert_eq!(p["kind"], "site");
    assert_eq!(p["title"], "A page");
    assert_eq!(p["saved"], false);
    assert_eq!(
        p["image_url"],
        format!("/api/v1/link-previews/{preview}/image").as_str()
    );

    assert!(p["saved_id"].is_null());
    // Saved once it's in the person's Library.
    let saved_id: Uuid = sqlx::query_scalar(
        "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, url) \
         VALUES ($1, $2, 'link', 'A page', 'link', '', 0, '', $3) RETURNING id",
    )
    .bind(f.ws)
    .bind(f.user)
    .bind(url)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let (_, out) = call(&app, Method::GET, &path, &cookie, None).await;
    assert_eq!(out["previews"][0]["saved"], true);

    assert_eq!(out["previews"][0]["saved_id"], saved_id.to_string());

    let r = send(
        &app,
        Method::GET,
        &format!("/api/v1/link-previews/{preview}/image"),
        &cookie,
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(r.bytes, b"\x89PNG");

    let (st, _) = call(
        &app,
        Method::GET,
        &format!("/api/v1/link-previews/{}/image", Uuid::new_v4()),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(
        &app,
        Method::GET,
        &format!("/api/v1/chat-messages/{}/link-previews", Uuid::new_v4()),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn runner_environment_reads_lifecycle_snapshots() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    assistant_reply(&f, "hi").await;
    let run: Uuid = sqlx::query_scalar("SELECT id FROM runs WHERE workspace_id = $1 LIMIT 1")
        .bind(f.ws)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO run_events (run_id, type, payload) VALUES ($1, 'lifecycle', $2)")
        .bind(run)
        .bind(json!({
            "state": "environment_snapshot", "runner_id": "r1", "backend": "fake",
            "report": { "status": "ready" },
        }))
        .execute(&f.db.pool)
        .await
        .unwrap();

    let (st, out) = call(
        &app,
        Method::GET,
        "/api/v1/runner/environment",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{out}");
    let s = &out["snapshots"][0];
    assert_eq!(s["runner_id"], "r1");
    assert_eq!(s["backend"], "fake");
    assert_eq!(s["report"]["status"], "ready");
    assert_eq!(s["report"]["tools"], json!([]));
}

// ---------------------------------------------------------------------------
// Artifact uploads: `CreateArtifact` / `CreateArtifactVersion` read a
// `multipart/form-data` form.
// ---------------------------------------------------------------------------

const BOUNDARY: &str = "vesperTestBoundary";

fn multipart_ct() -> String {
    format!("multipart/form-data; boundary={BOUNDARY}")
}

/// A multipart body of text fields, then an optional `(filename, part type, bytes)` file part.
fn multipart_body(fields: &[(&str, &str)], file: Option<(&str, Option<&str>, &[u8])>) -> Vec<u8> {
    let mut out = Vec::new();
    for (k, v) in fields {
        out.extend_from_slice(
            format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n")
                .as_bytes(),
        );
    }
    if let Some((name, ct, bytes)) = file {
        out.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n"
            )
            .as_bytes(),
        );
        if let Some(ct) = ct {
            out.extend_from_slice(format!("Content-Type: {ct}\r\n").as_bytes());
        }
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(bytes);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    out
}

async fn post_form(app: &Router, path: &str, cookie: &str, body: Vec<u8>) -> Reply {
    send(app, Method::POST, path, cookie, Some(&multipart_ct()), body).await
}

async fn current_content(app: &Router, cookie: &str, detail: &Value) -> Reply {
    let id = detail["id"].as_str().unwrap();
    let vid = detail["current_version"]["id"].as_str().unwrap();
    send(
        app,
        Method::GET,
        &format!("/api/v1/artifacts/{id}/versions/{vid}/content"),
        cookie,
        None,
        Vec::new(),
    )
    .await
}

#[tokio::test]
async fn artifact_create_and_add_version_accept_multipart() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    // A markdown body field.
    let r = post_form(
        &app,
        "/api/v1/artifacts",
        &cookie,
        multipart_body(
            &[
                ("type", " report "),
                ("title", " Quarterly "),
                ("summary", "Q3"),
                ("version_label", "draft"),
                ("body_md", "# Hello\n\nworld"),
            ],
            None,
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    let a = r.json();
    assert_eq!(a["type"], "report");
    assert_eq!(a["title"], "Quarterly");
    assert_eq!(a["summary"], "Q3");
    assert_eq!(a["current_version"]["label"], "draft");
    assert_eq!(a["current_version"]["content"]["kind"], "markdown");
    assert!(a["versions"].is_array() && a["outline"].is_array() && a["read_by"].is_array());
    let got = current_content(&app, &cookie, &a).await;
    assert_eq!(got.status, StatusCode::OK);
    assert_eq!(got.bytes, b"# Hello\n\nworld");
    let id = a["id"].as_str().unwrap().to_owned();

    // A second version by text, then one by a markdown file.
    let r = post_form(
        &app,
        &format!("/api/v1/artifacts/{id}/versions"),
        &cookie,
        multipart_body(&[("note", "typo"), ("body_md", "# Hello again")], None),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    let a = r.json();
    assert_eq!(a["versions"].as_array().unwrap().len(), 2);
    assert_eq!(a["current_version"]["label"], "v2");
    assert_eq!(
        current_content(&app, &cookie, &a).await.bytes,
        b"# Hello again"
    );

    let r = post_form(
        &app,
        &format!("/api/v1/artifacts/{id}/versions"),
        &cookie,
        multipart_body(
            &[("version_label", "final")],
            Some(("notes.md", None, b"# From a file")),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    let a = r.json();
    assert_eq!(a["current_version"]["label"], "final");
    assert_eq!(a["current_version"]["content"]["kind"], "markdown");
    assert_eq!(
        current_content(&app, &cookie, &a).await.bytes,
        b"# From a file"
    );
}

#[tokio::test]
async fn artifact_create_stores_an_uploaded_file() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    // The part's own type wins.
    let r = post_form(
        &app,
        "/api/v1/artifacts",
        &cookie,
        multipart_body(
            &[("type", "spec"), ("title", "Spec PDF")],
            Some(("dir/spec.pdf", Some("application/pdf"), b"%PDF-1.4 hello")),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    let a = r.json();
    let c = &a["current_version"]["content"];
    assert_eq!(c["kind"], "file");
    assert_eq!(c["filename"], "spec.pdf");
    assert_eq!(c["content_type"], "application/pdf");
    assert_eq!(c["size_bytes"], 14);
    let got = current_content(&app, &cookie, &a).await;
    assert_eq!(got.bytes, b"%PDF-1.4 hello");
    assert_eq!(got.headers[header::CONTENT_TYPE], "application/pdf");

    // Octet-stream falls back to the extension, then to the bytes.
    let r = post_form(
        &app,
        "/api/v1/artifacts",
        &cookie,
        multipart_body(
            &[("type", "report"), ("title", "Image")],
            Some((
                "pic.png",
                Some("application/octet-stream"),
                b"\x89PNG\r\n\x1a\nxx",
            )),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    assert_eq!(
        r.json()["current_version"]["content"]["content_type"],
        "image/png"
    );
    let r = post_form(
        &app,
        "/api/v1/artifacts",
        &cookie,
        multipart_body(
            &[("type", "report"), ("title", "Blob")],
            // No extension (and no part type): only the bytes decide. A .bin
            // name would hit the system MIME table first, as the real reader does.
            Some(("blob", None, b"GIF89a....")),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    assert_eq!(
        r.json()["current_version"]["content"]["content_type"],
        "image/gif"
    );

    // A file version on an existing file artifact.
    let id = a["id"].as_str().unwrap();
    let r = post_form(
        &app,
        &format!("/api/v1/artifacts/{id}/versions"),
        &cookie,
        multipart_body(&[], Some(("spec2.pdf", Some("application/pdf"), b"%PDF-2"))),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    let a2 = r.json();
    assert_eq!(current_content(&app, &cookie, &a2).await.bytes, b"%PDF-2");
}

#[tokio::test]
async fn artifact_uploads_report_go_validation_errors() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let post = |body: Vec<u8>| post_form(&app, "/api/v1/artifacts", &cookie, body);

    let r = post(multipart_body(&[("type", "bogus"), ("title", "x")], None)).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json());
    assert_eq!(r.json()["field"], "type");

    // A note refuses a non-markdown file.
    let r = post(multipart_body(
        &[("type", "note"), ("title", "n")],
        Some(("a.pdf", Some("application/pdf"), b"%PDF")),
    ))
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json());
    assert_eq!(r.json()["field"], "file");

    // Two file parts.
    let mut two = multipart_body(
        &[("type", "report"), ("title", "t")],
        Some(("a.txt", None, b"a")),
    );
    two.truncate(two.len() - format!("--{BOUNDARY}--\r\n").len());
    two.extend_from_slice(&multipart_body(&[], Some(("b.txt", None, b"b"))));
    let r = post(two).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json());
    assert_eq!(r.json()["field"], "file");
    assert!(r.json()["message"].as_str().unwrap().contains("one file"));

    // An oversized text field.
    let big = "x".repeat((2 << 20) + 1);
    let r = post(multipart_body(
        &[("type", "report"), ("title", "t"), ("body_md", &big)],
        None,
    ))
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json());
    assert_eq!(r.json()["field"], "body_md");

    // An oversized file.
    let huge = vec![b'a'; (25 << 20) + 1];
    let r = post(multipart_body(
        &[("type", "report"), ("title", "t")],
        Some(("big.bin", Some("application/pdf"), &huge)),
    ))
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json());
    assert_eq!(r.json()["field"], "file");
    assert!(r.json()["message"].as_str().unwrap().contains("25 MB"));

    // Not multipart at all: the generated handler's 400.
    let r = send(
        &app,
        Method::POST,
        "/api/v1/artifacts",
        &cookie,
        Some("application/json"),
        br#"{"type":"note"}"#.to_vec(),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = send(
        &app,
        Method::POST,
        "/api/v1/artifacts",
        &cookie,
        Some("multipart/form-data"),
        Vec::new(),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // A truncated form.
    let r = post(
        b"--vesperTestBoundary\r\nContent-Disposition: form-data; name=\"type\"\r\n\r\nrep"
            .to_vec(),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json());
    assert_eq!(r.json()["field"], "body");
}

#[tokio::test]
async fn artifact_add_version_is_scoped_to_the_workspace() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let body = multipart_body(&[("body_md", "hi")], None);

    let r = post_form(
        &app,
        &format!("/api/v1/artifacts/{}/versions", Uuid::new_v4()),
        &cookie,
        body.clone(),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (name, slug) VALUES ('Other', 'other') RETURNING id",
    )
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let art: Uuid = sqlx::query_scalar(
        "INSERT INTO artifacts (workspace_id, type, title, author_type, author_id) \
         VALUES ($1, 'report', 'Theirs', 'user', $2) RETURNING id",
    )
    .bind(other)
    .bind(f.user)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let r = post_form(
        &app,
        &format!("/api/v1/artifacts/{art}/versions"),
        &cookie,
        body,
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let n: i64 =
        sqlx::query_scalar("SELECT count(*) FROM artifact_versions WHERE artifact_id = $1")
            .bind(art)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn subject_photo_checks_chat_and_web_access_before_cache_hits() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (chat, msg) = assistant_reply(&f, "Tell me about Florence Pugh").await;
    let path = format!("/api/v1/chat-messages/{msg}/subject-photo");
    let read = || call(&app, Method::GET, &path, &cookie, None);
    let credit = json!({"entity":"Q22277803","source":"https://commons.wikimedia.org/wiki/File:Portrait.jpg","author":"Test","license":"CC0","license_url":"https://creativecommons.org/publicdomain/zero/1.0/"});
    sqlx::query("INSERT INTO link_previews (workspace_id,url,kind,title,description,blob_key,image_type) VALUES ($1,'commons:v1:Florence Pugh','image','Florence Pugh',$2,'photo','image/jpeg')")
        .bind(f.ws).bind(credit.to_string()).execute(&f.db.pool).await.unwrap();
    assert_eq!(read().await.1, json!({"photo":null}));
    sqlx::query("UPDATE chat_messages SET role='user' WHERE id=$1")
        .bind(msg)
        .execute(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(read().await.1, json!({"photo":null}));
    sqlx::query(
        "UPDATE runs SET resolved_spec=$1 WHERE id=(SELECT run_id FROM chat_messages WHERE id=$2)",
    )
    .bind(json!({"harness_options":{"web_search":"true"}}))
    .bind(msg)
    .execute(&f.db.pool)
    .await
    .unwrap();
    // This legacy preview has no dimensions and its blob is gone. An
    // optional metadata upgrade must still serve the original attribution.
    let (status, body) = read().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["photo"]["credit"], credit);
    // The unqualified cache hit must never satisfy a different identity.
    sqlx::query(
        "UPDATE chat_messages SET body_md='Tell me about Florence Pugh from Smosh' WHERE id=$1",
    )
    .bind(msg)
    .execute(&f.db.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO link_previews (workspace_id,url,kind) VALUES ($1,'commons:v1:Florence Pugh:Smosh','image')")
        .bind(f.ws).execute(&f.db.pool).await.unwrap();
    assert_eq!(read().await.1, json!({"photo":null}));
    sqlx::query("UPDATE chat_messages SET body_md='Tell me about Florence Pugh' WHERE id=$1")
        .bind(msg)
        .execute(&f.db.pool)
        .await
        .unwrap();
    for (temp, local) in [(true, false), (false, true), (false, false)] {
        sqlx::query("UPDATE chat_sessions SET temporary=$1,local_only=$2 WHERE id=$3")
            .bind(temp)
            .bind(local)
            .bind(chat)
            .execute(&f.db.pool)
            .await
            .unwrap();
        assert_eq!(read().await.1["photo"].is_null(), temp || local);
    }
}

#[tokio::test]
async fn markdown_link_previews_require_web_access_and_skip_examples() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (_, msg) = assistant_reply(&f, "![Event](https://example.org/event.jpg)\n~~~md\n![Example](https://example.org/example.png)\n~~~").await;
    let path = format!("/api/v1/chat-messages/{msg}/link-previews?plan=true");
    let count = || call(&app, Method::GET, &path, &cookie, None);
    assert_eq!(count().await.1["count"], 0);
    sqlx::query(
        "UPDATE runs SET resolved_spec=$1 WHERE id=(SELECT run_id FROM chat_messages WHERE id=$2)",
    )
    .bind(json!({"harness_options":{"web_search":true}}))
    .bind(msg)
    .execute(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(count().await.1["count"], 1);
}

#[tokio::test]
async fn composed_images_that_do_not_show_their_subject_keep_their_index_without_a_picture() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (good, wrong, direct, logo) = (
        "https://shop.example.org/models/911-gt3",
        "https://news.example.org/story/42",
        "https://cdn.example.org/a8f3.jpg",
        "https://cdn.example.org/brand.png",
    );
    let q = "Porsche 911 GT3";
    let body = format!(
        "```ui\n<Row><Image url=\"{good}\" query=\"{q}\" /><Image url=\"{wrong}\" query=\"{q}\" /><Image url=\"{direct}\" query=\"{q}\" /><Image url=\"{logo}\" query=\"{q}\" /></Row>\n```"
    );
    let (chat, msg) = assistant_reply(&f, &body).await;
    // A web-enabled turn whose question names neither the car nor any page.
    let run: Uuid = sqlx::query_scalar(
        "UPDATE runs SET resolved_spec='{\"harness_options\":{\"web_search\":true}}' \
         WHERE id=(SELECT run_id FROM chat_messages WHERE id=$1) RETURNING id",
    )
    .bind(msg)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let turn: Uuid = sqlx::query_scalar(
        "INSERT INTO run_turns (run_id, seq, trigger, status) VALUES ($1, 1, 'start', 'running') RETURNING id",
    )
    .bind(run)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE chat_messages SET run_turn_id=$2 WHERE id=$1")
        .bind(msg)
        .bind(turn)
        .execute(&f.db.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO chat_messages (session_id, seq, role, body_md, harness, model, run_id, run_turn_id) \
         VALUES ($1, 100, 'user', 'Which track car with snow/ice tires should I buy?', 'claude', 'opus', $2, $3)",
    )
    .bind(chat)
    .bind(run)
    .bind(turn)
    .execute(&f.db.pool)
    .await
    .unwrap();
    for (url, kind, title, source, width) in [
        (
            good,
            "site",
            "911 GT3 | Porsche",
            "https://cdn.example.org/p.jpg",
            1600,
        ),
        (
            wrong,
            "site",
            "Ten road trips in Europe",
            "https://cdn.example.org/r.jpg",
            1600,
        ),
        (direct, "image", "", direct, 1600),
        (logo, "image", "", logo, 200),
    ] {
        sqlx::query(
            "INSERT INTO link_previews (workspace_id, url, kind, title, site, blob_key, image_type, image_source, image_width, image_height) \
             VALUES ($1, $2, $3, $4, 'Example', 'link-previews/x', 'image/jpeg', $5, $6, 900)",
        )
        .bind(f.ws)
        .bind(url)
        .bind(kind)
        .bind(title)
        .bind(source)
        .bind(width)
        .execute(&f.db.pool)
        .await
        .unwrap();
    }
    let path = format!("/api/v1/chat-messages/{msg}/link-previews");
    let (st, plan) = call(
        &app,
        Method::GET,
        &format!("{path}?plan=true"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{plan}");
    assert_eq!(plan["count"], 4, "a rejected picture keeps its slot");
    let mut pictured = vec![];
    for (i, url) in [good, wrong, direct, logo].into_iter().enumerate() {
        let (st, one) = call(
            &app,
            Method::GET,
            &format!("{path}?index={i}"),
            &cookie,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{one}");
        let row = &one["previews"][0];
        assert_eq!(row["url"], url, "index {i} still names the same URL");
        assert!(
            row["image_url"].is_null() || row["width"].is_number(),
            "{row}"
        );
        pictured.push(!row["image_url"].is_null());
    }
    assert_eq!(pictured, [true, false, true, false]);
    // A veto phrase in the question still hides every composed picture.
    sqlx::query(
        "UPDATE chat_messages SET body_md='Text only please' WHERE run_turn_id=$1 AND role='user'",
    )
    .bind(turn)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let (_, plan) = call(
        &app,
        Method::GET,
        &format!("{path}?plan=true"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(plan, json!({"count":0,"previews":[]}));
}
