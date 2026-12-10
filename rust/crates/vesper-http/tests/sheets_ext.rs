//! DB-backed HTTP tests for the sheet bindings/range/feeds/charts/pivot routes
//! (`routes/sheets_ext.rs`).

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

async fn make_workbook(app: &Router, cookie: &str) -> String {
    let cell = |raw: &str| json!({ "raw": raw });
    let rows = [
        ("A1", "Region"),
        ("B1", "Amount"),
        ("A2", "East"),
        ("B2", "10"),
        ("A3", "West"),
        ("B3", "20"),
        ("A4", "East"),
        ("B4", "5"),
        ("B5", "=SUM(B2:B4)"),
    ];
    let cells: serde_json::Map<String, Value> = rows
        .iter()
        .map(|(k, v)| ((*k).to_owned(), cell(v)))
        .collect();
    let (st, wb) = call(
        app,
        Method::POST,
        "/api/v1/sheets",
        cookie,
        Some(json!({
            "title": "Sales",
            "sheets": [{ "id": "s1", "name": "Sheet1", "cells": cells }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{wb}");
    wb["workbook"]["id"]
        .as_str()
        .or_else(|| wb["id"].as_str())
        .unwrap_or_else(|| panic!("no workbook id in {wb}"))
        .to_owned()
}

#[tokio::test]
async fn range_reads_real_cells_and_pivot_computes() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let id = make_workbook(&app, &cookie).await;

    let (st, r) = call(
        &app,
        Method::GET,
        &format!("/api/v1/sheets/{id}/range?sheet=Sheet1&range=A1:B5"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["workbook_title"], "Sales");
    assert_eq!(r["sheet_name"], "Sheet1");
    assert_eq!(r["rows"][1][0]["raw"], "East");
    // The formula cell is evaluated, not echoed.
    let last = r["rows"].as_array().unwrap().last().unwrap();
    assert_eq!(last[1]["raw"], "=SUM(B2:B4)");
    assert_eq!(last[1]["display"], "35");

    let (st, p) = call(
        &app,
        Method::POST,
        &format!("/api/v1/sheets/{id}/pivot"),
        &cookie,
        Some(json!({
            "sheet_name": "Sheet1", "row_field": "Region",
            "value_field": "Amount", "agg": "sum",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{p}");
    let rows = p["rows"].as_array().unwrap();
    let east = rows.iter().find(|r| r["key"] == "East").expect("East");
    assert_eq!(east["total"], 15.0);
    assert_eq!(east["count"], 2);
}

#[tokio::test]
async fn charts_round_trip_and_persist() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let id = make_workbook(&app, &cookie).await;
    let base = format!("/api/v1/sheets/{id}/charts");

    let (st, c) = call(
        &app,
        Method::POST,
        &base,
        &cookie,
        Some(json!({
            "sheet_name": "Sheet1", "title": "By region", "chart_type": "bar",
            "range_a1": "A1:B4", "category_col": "A", "value_cols": ["B"],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{c}");
    let cid = c["id"].as_str().unwrap().to_owned();

    let (st, list) = call(&app, Method::GET, &base, &cookie, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["charts"].as_array().unwrap().len(), 1);
    assert_eq!(list["charts"][0]["title"], "By region");

    let (st, u) = call(
        &app,
        Method::PATCH,
        &format!("{base}/{cid}"),
        &cookie,
        Some(json!({ "title": "Renamed" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{u}");
    assert_eq!(u["title"], "Renamed");
    let title: String = sqlx::query_scalar("SELECT title FROM sheet_charts WHERE id = $1::uuid")
        .bind(&cid)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(title, "Renamed");

    let (st, d) = call(
        &app,
        Method::GET,
        &format!("{base}/{cid}/data"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{d}");
    assert!(!d["series"].as_array().unwrap().is_empty(), "{d}");

    let (st, _) = call(
        &app,
        Method::DELETE,
        &format!("{base}/{cid}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, list) = call(&app, Method::GET, &base, &cookie, None).await;
    assert!(list["charts"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn feeds_round_trip_import_and_run_validates_kind() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let id = make_workbook(&app, &cookie).await;
    let base = format!("/api/v1/sheets/{id}/feeds");

    let (st, feed) = call(
        &app,
        Method::POST,
        &base,
        &cookie,
        Some(json!({ "sheet_name": "Imports", "name": "Bank", "kind": "csv" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{feed}");
    let fid = feed["id"].as_str().unwrap().to_owned();

    let (st, u) = call(
        &app,
        Method::PATCH,
        &format!("{base}/{fid}"),
        &cookie,
        Some(json!({ "name": "Bank 2", "schedule_minutes": 60 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{u}");
    assert_eq!(u["name"], "Bank 2");
    let (_, list) = call(&app, Method::GET, &base, &cookie, None).await;
    assert_eq!(list["feeds"][0]["name"], "Bank 2");
    assert_eq!(list["feeds"][0]["schedule_minutes"], 60);

    // Non-http feeds can't run remotely (Go `RunHTTPFeed`: invalid `kind`).
    let (st, run) = call(
        &app,
        Method::POST,
        &format!("{base}/{fid}/run"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{run}");
    assert_eq!(run["field"], "kind");

    let (st, imp) = call(
        &app,
        Method::POST,
        &format!("/api/v1/sheets/{id}/import-smart"),
        &cookie,
        Some(json!({
            "sheet_name": "Imports", "kind": "csv",
            "content": "date,amount\n2024-01-01,5\n2024-01-02,7\n",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{imp}");
    assert_eq!(imp["rows_imported"], 2);

    let (st, _) = call(
        &app,
        Method::DELETE,
        &format!("{base}/{fid}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, list) = call(&app, Method::GET, &base, &cookie, None).await;
    assert!(list["feeds"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn bindings_sync_a_knowledge_base_into_the_sheet() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let id = make_workbook(&app, &cookie).await;

    for (path, status) in [("Deals/acme", "Won"), ("Deals/globex", "Open")] {
        let (st, p) = call(
            &app,
            Method::POST,
            "/api/v1/knowledge/pages",
            &cookie,
            Some(json!({ "path": path, "body_md": "x", "properties": { "status": status } })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{p}");
    }
    let (st, kb) = call(
        &app,
        Method::POST,
        "/api/v1/knowledge/bases",
        &cookie,
        Some(json!({
            "name": "Pipeline", "folder": "Deals",
            "spec": { "folder": "Deals", "columns": [{ "key": "title" }, { "key": "status" }] },
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{kb}"); // Go `CreateBase` via `handle`

    let base = format!("/api/v1/sheets/{id}/bindings");
    let (st, b) = call(
        &app,
        Method::POST,
        &base,
        &cookie,
        Some(json!({ "sheet_name": "Pipeline", "base_name": "Pipeline" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    assert_eq!(b["rows_synced"], 2);
    let bid = b["binding"]["id"].as_str().unwrap().to_owned();

    let (st, list) = call(&app, Method::GET, &base, &cookie, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["bindings"][0]["sheet_name"], "Pipeline");

    let (st, s) = call(
        &app,
        Method::POST,
        &format!("{base}/{bid}/sync"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{s}");
    assert_eq!(s["rows_synced"], 2);

    let (st, _) = call(
        &app,
        Method::DELETE,
        &format!("{base}/{bid}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, list) = call(&app, Method::GET, &base, &cookie, None).await;
    assert!(list["bindings"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn unknown_or_foreign_workbook_is_404_and_bad_ids_are_400() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let ghost = Uuid::new_v4();
    for path in [
        format!("/api/v1/sheets/{ghost}/bindings"),
        format!("/api/v1/sheets/{ghost}/feeds"),
        format!("/api/v1/sheets/{ghost}/charts"),
        format!("/api/v1/sheets/{ghost}/range"),
    ] {
        let (st, _) = call(&app, Method::GET, &path, &cookie, None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{path}");
    }
    let (st, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/sheets/{ghost}/pivot"),
        &cookie,
        Some(json!({ "row_field": "A", "agg": "count" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(
        &app,
        Method::GET,
        "/api/v1/sheets/nope/charts",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}
