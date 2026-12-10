//! Integration tests for HTTP core wiring:
//! - Harness usage surfaced in `GET /api/v1/persona-dock`
//! - `POST /api/v1/vm-deps/cache/prune` queuing a `runner_cache_jobs` row (202 Accepted)
//! - `GET /api/v1/codegraph/packages` indexing a real local repo via `Explorer`

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;
use vesper_core::blob;
use vesper_db::testdb::{self, TestDb};
use vesper_harness::agentdef::HARNESS_CLAUDE_CODE;
use vesper_http::{AppState, router};
use vesper_realtime::hub::Hub;
use vesper_runner::codegraph::Explorer;
use vesper_runner::usage::{Kind as UsageKind, Service as UsageService, Snapshot, Window};

struct Fixture {
    db: TestDb,
    state: AppState,
    ws_id: Uuid,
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
    let ws_id: Uuid = sqlx::query_scalar("SELECT id FROM workspaces LIMIT 1")
        .fetch_one(&db.pool)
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
        ws_id,
        _blobs: dir,
    })
}

async fn send_json(app: &Router, method: Method, path: &str, body: Option<Value>) -> Response {
    let mut builder = Request::builder().method(method).uri(path);
    let req_body = if let Some(val) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(serde_json::to_vec(&val).unwrap())
    } else {
        Body::empty()
    };
    app.clone()
        .oneshot(builder.body(req_body).unwrap())
        .await
        .unwrap()
}

async fn body_json(resp: Response) -> Value {
    let bytes = to_bytes(resp.into_body(), 4 << 20).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn persona_dock_includes_wired_harness_usage() {
    let Some(mut fx) = fixture().await else {
        return;
    };
    let usage = Arc::new(UsageService::new(fx.db.pool.clone()));
    let observed = Utc::now();
    let resets = observed + Duration::hours(4);
    let snap = Snapshot {
        harness: HARNESS_CLAUDE_CODE.to_owned(),
        plan: "max".to_owned(),
        available: true,
        windows: vec![Window {
            id: "session".to_owned(),
            kind: UsageKind::Session,
            label: "5h session".to_owned(),
            used_percent: 42.37,
            resets_at: Some(resets),
        }],
        observed_at: observed,
    };
    usage.save(fx.ws_id, &snap).await.unwrap();
    fx.state = fx.state.with_usage(usage);

    let resp = send_json(&fx.app(), Method::GET, "/api/v1/persona-dock", None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;
    let harnesses = body["harnesses"].as_array().unwrap();
    let claude = harnesses
        .iter()
        .find(|h| h["harness"].as_str() == Some(HARNESS_CLAUDE_CODE))
        .expect("claude harness entry");
    assert_eq!(claude["plan"].as_str(), Some("max"));
    assert_eq!(claude["usage_available"].as_bool(), Some(true));
    assert!(claude["usage_checked_at"].as_str().is_some());
    let windows = claude["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0]["id"].as_str(), Some("session"));
    assert_eq!(windows[0]["kind"].as_str(), Some("session"));
    let pct = windows[0]["used_percent"].as_f64().unwrap();
    assert!((pct - 42.4).abs() < 0.05, "expected ~42.4, got {pct}");
}

#[tokio::test]
async fn prune_vm_deps_cache_queues_job_with_202() {
    let Some(fx) = fixture().await else {
        return;
    };
    let app = fx.app();

    let resp = send_json(
        &app,
        Method::POST,
        "/api/v1/vm-deps/cache/prune",
        Some(json!({ "kind": "nix" })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let job = body_json(resp).await;
    assert_eq!(job["op"].as_str(), Some("prune_cache"));
    assert_eq!(job["target"].as_str(), Some("nix"));
    assert_eq!(job["status"].as_str(), Some("queued"));
    assert_eq!(job["error"].as_str(), Some(""));
    let job_id: Uuid = job["id"].as_str().unwrap().parse().unwrap();

    let persisted: Option<(String, String)> =
        sqlx::query_as("SELECT op, target FROM runner_cache_jobs WHERE id = $1")
            .bind(job_id)
            .fetch_optional(&fx.db.pool)
            .await
            .unwrap();
    assert_eq!(
        persisted,
        Some(("prune_cache".to_owned(), "nix".to_owned()))
    );

    let bad = send_json(
        &app,
        Method::POST,
        "/api/v1/vm-deps/cache/prune",
        Some(json!({ "kind": "bogus" })),
    )
    .await;
    assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn runner_storage_endpoints_report_and_queue_prune_job() {
    let Some(fx) = fixture().await else {
        return;
    };
    let app = fx.app();

    // Seed a live runner heartbeat carrying storage breakdown inside cache_stats.
    sqlx::query(
        "INSERT INTO runners (id, backend, max_concurrent, running, version, host_workspaces_dir, cache_stats, heartbeat_at) \
         VALUES ($1, 'microvm', 2, 0, 'test', '', $2, now())",
    )
    .bind("runner-storage-test")
    .bind(json!({
        "total_bytes": 1024,
        "nix_closures": 1,
        "buckets": [],
        "storage": {
            "total_physical_bytes": 4096,
            "total_apparent_bytes": 65536,
            "runs_budget_bytes": 107374182400u64,
            "runs_over_budget": false,
            "categories": [
                {
                    "category": "runs",
                    "path": "/tmp/runs",
                    "physical_bytes": 4096,
                    "apparent_bytes": 65536,
                    "item_count": 1
                }
            ]
        }
    }))
    .execute(&fx.db.pool)
    .await
    .unwrap();

    let resp = send_json(&app, Method::GET, "/api/v1/runner/storage", None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;
    assert_eq!(body["total_physical_bytes"].as_u64(), Some(4096));
    assert_eq!(body["total_apparent_bytes"].as_u64(), Some(65536));
    assert_eq!(body["categories"].as_array().map(|a| a.len()), Some(1));

    let prune_resp = send_json(
        &app,
        Method::POST,
        "/api/v1/runner/storage/prune",
        Some(json!({ "target": "idle_vm_disks" })),
    )
    .await;
    assert_eq!(prune_resp.status(), StatusCode::ACCEPTED);
    let job = body_json(prune_resp).await;
    assert_eq!(job["op"].as_str(), Some("prune_storage"));
    assert_eq!(job["target"].as_str(), Some("idle_vm_disks"));

    let bad = send_json(
        &app,
        Method::POST,
        "/api/v1/runner/storage/prune",
        Some(json!({ "target": "not_a_target" })),
    )
    .await;
    assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn codegraph_packages_indexes_temp_repo() {
    let Some(mut fx) = fixture().await else {
        return;
    };
    let repo_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(repo_dir.path().join("pkg/store")).unwrap();
    std::fs::create_dir_all(repo_dir.path().join("pkg/api")).unwrap();
    std::fs::write(
        repo_dir.path().join("pkg/store/store.go"),
        b"package store\ntype Store interface { Get(id string) error }\n",
    )
    .unwrap();
    std::fs::write(
        repo_dir.path().join("pkg/api/handler.go"),
        b"package api\nimport \"example.com/app/pkg/store\"\nfunc Handle(s store.Store) error { return s.Get(\"1\") }\n",
    )
    .unwrap();

    let explorer = Arc::new(Explorer::new(
        Some(fx.db.pool.clone()),
        Some(repo_dir.path().to_path_buf()),
    ));
    fx.state = fx.state.with_codegraph(explorer);

    let resp = send_json(&fx.app(), Method::GET, "/api/v1/codegraph/packages", None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;
    assert_eq!(body["graph"]["total_packages"].as_u64(), Some(2));
    let edges = body["graph"]["edges"].as_array().unwrap();
    assert!(
        edges
            .iter()
            .any(|e| e["from"].as_str() == Some("pkg/api") && e["to"].as_str() == Some("pkg/store")),
        "expected pkg/api -> pkg/store edge, got {edges:?}"
    );
}
