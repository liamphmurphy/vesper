//! DB-backed HTTP tests for the Knowledge page list (`routes/knowledge.rs`).
//!
//! Regression: the list came back wrapped as `{"pages": …}` (the Mac app
//! decodes a bare `KnowledgePageTable`) and ran without the signed-in user as
//! the knowledge viewer, so private pages were filtered out.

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

fn paths(table: &Value) -> Vec<String> {
    table["rows"]
        .as_array()
        .unwrap_or_else(|| panic!("no rows array in {table}"))
        .iter()
        .map(|r| r["path"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn list_returns_the_users_private_pages_as_a_bare_table() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    for (path, body) in [("Notes/Hello", "# Hello\nworld"), ("Other/Bye", "bye")] {
        let (st, _) = call(
            &app,
            Method::POST,
            "/api/v1/knowledge/pages",
            &cookie,
            Some(json!({ "path": path, "body_md": body })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "create {path}");
    }

    let (st, table) = call(&app, Method::GET, "/api/v1/knowledge/pages", &cookie, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(table.get("pages").is_none(), "must not be wrapped: {table}");
    assert_eq!(table["has_more"], false);
    assert!(table["columns"].is_array());
    let mut all = paths(&table);
    all.sort();
    assert_eq!(all, ["Notes/Hello", "Other/Bye"]);
    assert_eq!(table["rows"][0]["audience"], "private");

    // Query-string filters reach the query, as in Go.
    let (_, by_folder) = call(
        &app,
        Method::GET,
        "/api/v1/knowledge/pages?folder=Notes",
        &cookie,
        None,
    )
    .await;
    assert_eq!(paths(&by_folder), ["Notes/Hello"]);
    let (_, limited) = call(
        &app,
        Method::GET,
        "/api/v1/knowledge/pages?limit=1",
        &cookie,
        None,
    )
    .await;
    assert_eq!(paths(&limited).len(), 1);
    assert_eq!(limited["has_more"], true);

    let (st, queried) = call(
        &app,
        Method::POST,
        "/api/v1/knowledge/query",
        &cookie,
        Some(json!({ "folder": "Other" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(paths(&queried), ["Other/Bye"]);
}
