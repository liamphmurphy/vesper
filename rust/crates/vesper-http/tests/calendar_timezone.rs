//! DB-backed HTTP tests for the optional `timezone` query parameter on
//! `GET /calendar/events` and `GET /calendar/reminders`: bare `YYYY-MM-DD`
//! bounds are the person's days in that zone, UTC when it is absent.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use vesper_core::blob;
use vesper_db::testdb::{self, TestDb};
use vesper_http::{AppState, router};
use vesper_realtime::hub::Hub;

struct Fixture {
    _db: TestDb,
    app: Router,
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
    let mut state = AppState::new(db.pool.clone(), Hub::new(), blobs, "test-version");
    state.anonymous_api = true;
    Some(Fixture {
        app: router(state),
        _db: db,
        _blobs: dir,
    })
}

async fn call(
    app: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(path);
    let body = match body {
        Some(v) => {
            b = b.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 22).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

fn titles(v: &Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["title"].as_str().unwrap().to_owned())
        .collect()
}

/// An event at 05:00Z on 2026-03-10 is 22:00 on the 9th in Los Angeles (PDT).
#[tokio::test]
async fn events_bare_dates_use_timezone() {
    let Some(fx) = fixture().await else { return };
    let (st, body) = call(
        &fx.app,
        Method::POST,
        "/api/v1/calendar/events",
        Some(json!({
            "external_id": "late-evening",
            "title": "late evening",
            "start_at": "2026-03-10T05:00:00Z",
            "end_at": "2026-03-10T05:30:00Z",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{body}");

    // A bare `end` is the start of that day (exclusive), so one day is
    // `start=D&end=D+1`.
    // UTC (default): the 10th starts at 00:00Z, so the event is in range.
    let (st, v) = call(
        &fx.app,
        Method::GET,
        "/api/v1/calendar/events?start=2026-03-10&end=2026-03-11",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(titles(&v, "events"), ["late evening"]);

    // Los Angeles: the day starts at 07:00Z, after the event ended.
    let (st, v) = call(
        &fx.app,
        Method::GET,
        "/api/v1/calendar/events?start=2026-03-10&end=2026-03-11&timezone=America/Los_Angeles",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(titles(&v, "events").is_empty(), "{v}");

    // The previous local day includes it.
    let (st, v) = call(
        &fx.app,
        Method::GET,
        "/api/v1/calendar/events?start=2026-03-09&end=2026-03-10&timezone=America/Los_Angeles",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(titles(&v, "events"), ["late evening"]);

    // Blank timezone keeps the UTC behaviour.
    let (st, v) = call(
        &fx.app,
        Method::GET,
        "/api/v1/calendar/events?start=2026-03-10&end=2026-03-11&timezone=",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(titles(&v, "events"), ["late evening"]);
}

#[tokio::test]
async fn invalid_timezone_is_rejected() {
    let Some(fx) = fixture().await else { return };
    for path in [
        "/api/v1/calendar/events?start=2026-03-10&timezone=Not/AZone",
        "/api/v1/calendar/events?timezone=Not/AZone",
        "/api/v1/calendar/reminders?due_before=2026-03-10&timezone=Not/AZone",
        "/api/v1/calendar/reminders?timezone=Not/AZone",
    ] {
        let (st, v) = call(&fx.app, Method::GET, path, None).await;
        assert!(
            st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY,
            "{path}: {st} {v}"
        );
    }
    // Same status as the free-slots route.
    let (free, _) = call(
        &fx.app,
        Method::GET,
        "/api/v1/calendar/free-slots?start=2026-03-10&timezone=Not/AZone",
        None,
    )
    .await;
    let (ev, _) = call(
        &fx.app,
        Method::GET,
        "/api/v1/calendar/events?start=2026-03-10&timezone=Not/AZone",
        None,
    )
    .await;
    assert_eq!(ev, free);
}

/// A reminder due 05:00Z on 2026-03-10 is before 07:00Z (Los Angeles
/// midnight) but after 00:00Z (UTC midnight).
#[tokio::test]
async fn reminders_due_before_uses_timezone() {
    let Some(fx) = fixture().await else { return };
    let (st, body) = call(
        &fx.app,
        Method::POST,
        "/api/v1/calendar/reminders",
        Some(json!({
            "external_id": "r1",
            "title": "evening reminder",
            "due_at": "2026-03-10T05:00:00Z",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{body}");

    let (st, v) = call(
        &fx.app,
        Method::GET,
        "/api/v1/calendar/reminders?due_before=2026-03-10",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(titles(&v, "reminders").is_empty(), "{v}");

    let (st, v) = call(
        &fx.app,
        Method::GET,
        "/api/v1/calendar/reminders?due_before=2026-03-10&timezone=America/Los_Angeles",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(titles(&v, "reminders"), ["evening reminder"]);
}
