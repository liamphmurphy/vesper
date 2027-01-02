//! DB-backed HTTP integration tests for Personas, Persona Avatars & Characters,
//! Persona Dock, Workflows, Scheduled Tasks, Capability Profiles, and Heartbeat.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use base64::Engine as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use vesper_core::blob;
use vesper_db::testdb::{self, TestDb};
use vesper_http::{AppState, router};
use vesper_realtime::hub::Hub;

/// Valid 1x1 PNG (70 bytes, valid CRCs).
const TINY_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

struct Fixture {
    db: TestDb,
    state: AppState,
    _blobs: tempfile::TempDir,
}

impl Fixture {
    fn app(&self) -> Router {
        router(self.state.clone())
    }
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
        db,
        state,
        _blobs: dir,
    })
}

async fn send(app: &Router, req: Request<Body>) -> Response {
    app.clone().oneshot(req).await.unwrap()
}

async fn req_json(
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
    let resp = send(app, b.body(body).unwrap()).await;
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, val)
}

fn multipart_file(boundary: &str, field_name: &str, filename: &str, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    out.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"{field_name}\"; filename=\"{filename}\"\r\n"
        )
        .as_bytes(),
    );
    out.extend_from_slice(b"Content-Type: application/octet-stream\r\n\r\n");
    out.extend_from_slice(data);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    out
}

#[tokio::test]
async fn personas_crud_and_avatar_round_trip() {
    let Some(fx) = fixture().await else {
        return;
    };
    let app = fx.app();

    // Create persona
    let (st, created) = req_json(
        &app,
        Method::POST,
        "/api/v1/personas",
        Some(json!({
            "name": "Reviewer",
            "tone": "concise",
            "color": "#336699",
            "custom_instructions": "Be thorough."
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    let rev = created["revision"].as_i64().unwrap();
    assert_eq!(created["name"], "Reviewer");
    assert_eq!(created["color"], "#336699");
    assert_eq!(created["stream_enabled"], false);

    // List personas
    let (st, list) = req_json(&app, Method::GET, "/api/v1/personas", None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert!(
        list["personas"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == id)
    );

    // Get persona
    let (st, got) = req_json(&app, Method::GET, &format!("/api/v1/personas/{id}"), None).await;
    assert_eq!(st, StatusCode::OK, "{got}");
    assert_eq!(got["id"], id);

    // Patch persona
    let (st, patched) = req_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/personas/{id}"),
        Some(json!({
            "revision": rev,
            "name": "Senior Reviewer",
            "tone": "formal"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{patched}");
    assert_eq!(patched["name"], "Senior Reviewer");
    let rev2 = patched["revision"].as_i64().unwrap();
    assert!(rev2 > rev);

    // Stale revision fails with 409
    let (st, _) = req_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/personas/{id}"),
        Some(json!({ "revision": rev, "name": "Stale" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Set default
    let (st, def) = req_json(
        &app,
        Method::POST,
        &format!("/api/v1/personas/{id}/default"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{def}");
    assert_eq!(def["is_default"], true);

    // Upload avatar (rejects non-image with 415)
    let boundary = "vespertestboundary";
    let bad_body = multipart_file(boundary, "file", "bad.txt", b"not an image");
    let bad_req = Request::builder()
        .method(Method::PUT)
        .uri(format!("/api/v1/personas/{id}/avatar"))
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(bad_body))
        .unwrap();
    let bad_resp = send(&app, bad_req).await;
    assert_eq!(bad_resp.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

    // Upload valid PNG avatar
    let png = base64::engine::general_purpose::STANDARD
        .decode(TINY_PNG_B64)
        .unwrap();
    let mp = multipart_file(boundary, "file", "avatar.png", &png);
    let up_req = Request::builder()
        .method(Method::PUT)
        .uri(format!("/api/v1/personas/{id}/avatar"))
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(mp))
        .unwrap();
    let up_resp = send(&app, up_req).await;
    assert_eq!(up_resp.status(), StatusCode::OK);
    let up_json: Value =
        serde_json::from_slice(&to_bytes(up_resp.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert!(
        up_json["avatar_url"]
            .as_str()
            .unwrap()
            .starts_with(&format!("/api/v1/personas/{id}/avatar?v="))
    );

    // Get avatar bytes + security headers
    let get_av = send(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri(format!("/api/v1/personas/{id}/avatar"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(get_av.status(), StatusCode::OK);
    assert_eq!(
        get_av.headers().get(header::CONTENT_TYPE).unwrap(),
        "image/png"
    );
    assert_eq!(
        get_av
            .headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .unwrap(),
        "nosniff"
    );
    assert_eq!(
        get_av
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap(),
        "default-src 'none'; sandbox"
    );
    let av_bytes = to_bytes(get_av.into_body(), 1 << 20).await.unwrap();
    assert_eq!(av_bytes.as_ref(), png.as_slice());

    // Delete avatar -> GET avatar is now 404
    let (st, del_av) = req_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/personas/{id}/avatar"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{del_av}");
    assert!(del_av.get("avatar_url").is_none());

    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/api/v1/personas/{id}/avatar"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Persona dock returns valid structure
    let (st, dock) = req_json(&app, Method::GET, "/api/v1/persona-dock", None).await;
    assert_eq!(st, StatusCode::OK, "{dock}");
    assert!(dock["personas"].is_array());
    assert!(dock["space_chats"].is_array());
    assert_eq!(dock["harnesses"].as_array().unwrap().len(), 3);

    // Persona stream: rejected until opted in, then create + idempotent reuse + list
    let (st, blocked) = req_json(
        &app,
        Method::POST,
        &format!("/api/v1/personas/{id}/stream"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{blocked}");

    let (st, current) = req_json(&app, Method::GET, &format!("/api/v1/personas/{id}"), None).await;
    assert_eq!(st, StatusCode::OK, "{current}");
    let cur_rev = current["revision"].as_i64().unwrap();
    let (st, enabled) = req_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/personas/{id}"),
        Some(json!({ "revision": cur_rev, "stream_enabled": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{enabled}");
    assert_eq!(enabled["stream_enabled"], true);

    let (st, stream1) = req_json(
        &app,
        Method::POST,
        &format!("/api/v1/personas/{id}/stream"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{stream1}");
    assert_eq!(stream1["is_stream"], true);
    let stream_id = stream1["id"].as_str().unwrap().to_owned();

    let (st, stream2) = req_json(
        &app,
        Method::POST,
        &format!("/api/v1/personas/{id}/stream"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{stream2}");
    assert_eq!(stream2["id"], stream_id);

    let (st, streams) = req_json(&app, Method::GET, "/api/v1/personas/streams", None).await;
    assert_eq!(st, StatusCode::OK, "{streams}");
    assert!(
        streams["streams"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == stream_id)
    );

    let (st, suggestions) = req_json(
        &app,
        Method::GET,
        &format!("/api/v1/personas/{id}/stream/suggestions"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{suggestions}");
    assert_eq!(suggestions["persona"]["id"], id);
    assert!(
        suggestions["connected_sources"]
            .as_array()
            .is_some_and(|a| a.iter().any(|s| s == "Knowledge"))
    );
    assert!(
        suggestions["suggestions"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
    );

    // Delete persona
    let (st, _) = req_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/personas/{id}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, _) = req_json(&app, Method::GET, &format!("/api/v1/personas/{id}"), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    fx.db.close().await;
}

#[tokio::test]
async fn workflows_crud_and_runs_list() {
    let Some(fx) = fixture().await else {
        return;
    };
    let app = fx.app();

    // Create workflow
    let (st, created) = req_json(
        &app,
        Method::POST,
        "/api/v1/workflows",
        Some(json!({ "name": "Daily Triage", "description": "Summarizes issues" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    assert_eq!(created["name"], "Daily Triage");
    assert_eq!(created["published_version"], 0);
    assert_eq!(created["unpublished_changes"], true);

    // List workflows
    let (st, list) = req_json(&app, Method::GET, "/api/v1/workflows", None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert!(
        list["workflows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["id"] == id)
    );

    // Get workflow
    let (st, got) = req_json(&app, Method::GET, &format!("/api/v1/workflows/{id}"), None).await;
    assert_eq!(st, StatusCode::OK, "{got}");
    assert_eq!(got["id"], id);

    // Patch workflow
    let (st, patched) = req_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/workflows/{id}"),
        Some(json!({ "name": "Hourly Triage", "description": "Updated" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{patched}");
    assert_eq!(patched["name"], "Hourly Triage");

    // List workflow runs (empty)
    let (st, runs) = req_json(&app, Method::GET, "/api/v1/workflow-runs", None).await;
    assert_eq!(st, StatusCode::OK, "{runs}");
    assert!(runs["runs"].as_array().unwrap().is_empty());

    // Delete workflow
    let (st, _) = req_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/workflows/{id}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, _) = req_json(&app, Method::GET, &format!("/api/v1/workflows/{id}"), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    fx.db.close().await;
}

#[tokio::test]
async fn scheduled_tasks_crud() {
    let Some(fx) = fixture().await else {
        return;
    };
    let app = fx.app();

    // Create scheduled task
    let (st, created) = req_json(
        &app,
        Method::POST,
        "/api/v1/scheduled-tasks",
        Some(json!({
            "name": "Morning Brief",
            "kind": "prompt",
            "instructions": "Summarize overnight notifications.",
            "frequency": "daily",
            "at_time": "08:00",
            "timezone": "UTC",
            "enabled": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    let rev = created["revision"].as_i64().unwrap();
    assert_eq!(created["name"], "Morning Brief");
    assert_eq!(created["upcoming"].as_array().unwrap().len(), 3);

    // List scheduled tasks
    let (st, list) = req_json(&app, Method::GET, "/api/v1/scheduled-tasks", None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert!(
        list["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == id)
    );

    // Update scheduled task
    let (st, updated) = req_json(
        &app,
        Method::PUT,
        &format!("/api/v1/scheduled-tasks/{id}"),
        Some(json!({
            "revision": rev,
            "name": "Evening Brief",
            "kind": "prompt",
            "instructions": "Summarize today's highlights.",
            "frequency": "daily",
            "at_time": "18:00",
            "timezone": "UTC",
            "enabled": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{updated}");
    assert_eq!(updated["name"], "Evening Brief");
    assert_eq!(updated["enabled"], false);

    // Delete scheduled task
    let (st, _) = req_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/scheduled-tasks/{id}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    fx.db.close().await;
}

#[tokio::test]
async fn capability_profiles_and_heartbeat() {
    let Some(fx) = fixture().await else {
        return;
    };
    let app = fx.app();

    // List capability profiles
    let (st, caps) = req_json(&app, Method::GET, "/api/v1/capability-profiles", None).await;
    assert_eq!(st, StatusCode::OK, "{caps}");
    assert_eq!(caps["profiles"].as_array().unwrap().len(), 4);

    // Assign capability profile to messaging_bridge
    let (st, assigned) = req_json(
        &app,
        Method::PUT,
        "/api/v1/capability-profiles/assign",
        Some(json!({
            "target_type": "messaging_bridge",
            "profile": "propose_only"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{assigned}");
    assert_eq!(assigned["ok"], true);
    assert_eq!(assigned["profile"]["id"], "propose_only");

    // Verify assignment appears in list
    let (st, caps2) = req_json(&app, Method::GET, "/api/v1/capability-profiles", None).await;
    assert_eq!(st, StatusCode::OK, "{caps2}");
    assert!(
        caps2["assignments"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| { a["target_type"] == "messaging_bridge" && a["profile"] == "propose_only" })
    );

    // Heartbeat config get + update + run + digests
    let (st, cfg) = req_json(&app, Method::GET, "/api/v1/heartbeat/config", None).await;
    assert_eq!(st, StatusCode::OK, "{cfg}");
    assert_eq!(cfg["urgency_threshold"], 60);

    let (st, updated_cfg) = req_json(
        &app,
        Method::PUT,
        "/api/v1/heartbeat/config",
        Some(json!({
            "enabled": true,
            "interval_minutes": 30,
            "urgency_threshold": 75,
            "quiet_hours_enabled": true,
            "quiet_hours_start": "22:00",
            "quiet_hours_end": "07:00"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{updated_cfg}");
    assert_eq!(updated_cfg["interval_minutes"], 30);
    assert_eq!(updated_cfg["urgency_threshold"], 75);

    let (st, digest) = req_json(&app, Method::POST, "/api/v1/heartbeat/run", None).await;
    assert_eq!(st, StatusCode::OK, "{digest}");
    let digest_id = digest["id"].as_str().unwrap().to_owned();

    let (st, digests) =
        req_json(&app, Method::GET, "/api/v1/heartbeat/digests?limit=5", None).await;
    assert_eq!(st, StatusCode::OK, "{digests}");
    assert!(
        digests["digests"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == digest_id)
    );

    fx.db.close().await;
}
