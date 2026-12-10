//! DB-backed HTTP tests for `POST /api/v1/push-requests/{id}`, with a
//! local axum server standing in for the GitHub API.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, unsafe_code)]

use std::sync::{Arc, Mutex, Once};

use axum::Router;
use axum::body::{Body, to_bytes};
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
use vesper_dev::pushreq::staging_branch;
use vesper_http::{AppState, router, session};
use vesper_realtime::hub::Hub;

const SECRETS_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

static ENV: Once = Once::new();

/// Every (method, path) the fake GitHub has been asked for.
static CALLS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn calls_for(repo: &str) -> Vec<(String, String)> {
    CALLS
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, p)| p.starts_with(&format!("/repos/acme/{repo}/")))
        .cloned()
        .collect()
}

/// A fake GitHub API. Creating a branch in a repo named `refuse-*` answers
/// 422; everything else a push needs succeeds.
async fn fake_github(req: AxumRequest) -> axum::response::Response {
    let method = req.method().to_string();
    let path = req.uri().path().to_owned();
    CALLS.lock().unwrap().push((method.clone(), path.clone()));
    let created = |v: Value| (StatusCode::CREATED, v.to_string()).into_response();
    let refuse = path.starts_with("/repos/acme/refuse-");
    match method.as_str() {
        "GET" if path.contains("/git/ref/heads/") => {
            (StatusCode::NOT_FOUND, r#"{"message":"Not Found"}"#).into_response()
        }
        "POST" if path.ends_with("/git/refs") && refuse => (
            StatusCode::UNPROCESSABLE_ENTITY,
            r#"{"message":"Reference update failed"}"#,
        )
            .into_response(),
        "POST" if path.ends_with("/git/refs") => created(json!({"ref": "refs/heads/feat"})),
        "GET" if path.ends_with("/pulls") => (StatusCode::OK, "[]").into_response(),
        "POST" if path.ends_with("/pulls") => created(json!({
            "number": 7, "node_id": "PR_7", "title": "Add feature", "draft": false,
            "html_url": format!("https://github.com{}/7", path.trim_end_matches('s'))
        })),
        "DELETE" => StatusCode::NO_CONTENT.into_response(),
        _ => (StatusCode::NOT_FOUND, r#"{"message":"Not Found"}"#).into_response(),
    }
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

async fn set_token(f: &Fixture) {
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

/// Inserts a chat, its repository and a pending push request for `repo`.
async fn seed_request(f: &Fixture, repo: &str) -> (Uuid, Uuid) {
    let pool = &f.db.pool;
    let agent: Uuid = sqlx::query_scalar(
        "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Bot', 'bot') RETURNING id",
    )
    .bind(f.ws)
    .fetch_one(pool)
    .await
    .unwrap();
    let chat: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, effort) \
         VALUES ($1, 'Chat', $2, $3, 'codex', 'm', 'high') RETURNING id",
    )
    .bind(f.ws)
    .bind(f.user)
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap();
    let url = format!("https://github.com/acme/{repo}.git");
    sqlx::query(
        "INSERT INTO chat_repositories (chat_id, repo_url, directory) VALUES ($1, $2, 'app')",
    )
    .bind(chat)
    .bind(&url)
    .execute(pool)
    .await
    .unwrap();
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO push_requests (id, workspace_id, user_id, chat_id, agent_id, repo_url, branch, \
         base_branch, head_sha, staging_ref, title, body, draft, state) \
         VALUES ($1, $2, $3, $4, $5, $6, 'feat/x', 'main', 'abc1234', $7, 'Add feature', 'body', false, 'pending')",
    )
    .bind(id)
    .bind(f.ws)
    .bind(f.user)
    .bind(chat)
    .bind(agent)
    .bind(&url)
    .bind(staging_branch(id))
    .execute(pool)
    .await
    .unwrap();
    (id, chat)
}

async fn row_state(f: &Fixture, id: Uuid) -> String {
    sqlx::query("SELECT state FROM push_requests WHERE id = $1")
        .bind(id)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
        .get("state")
}

fn staging_deleted(repo: &str, id: Uuid) -> bool {
    let want = format!(
        "/repos/acme/{repo}/git/refs/{}",
        staging_branch(id).trim_start_matches("refs/")
    );
    calls_for(repo)
        .iter()
        .any(|(m, p)| m == "DELETE" && p.starts_with(&want))
}

async fn decide(f: &Fixture, id: Uuid, decision: &str) -> (StatusCode, Value) {
    let app = router(f.state.clone());
    let cookie = sign_in(&app, f).await;
    call(
        &app,
        Method::POST,
        &format!("/api/v1/push-requests/{id}"),
        &cookie,
        Some(json!({"decision": decision})),
    )
    .await
}

#[tokio::test]
async fn push_ships_and_records_the_pr() {
    let Some(f) = fixture().await else { return };
    set_token(&f).await;
    let repo = "ship-ok";
    let (id, chat) = seed_request(&f, repo).await;
    let (status, body) = decide(&f, id, "push").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "pushed");
    assert_eq!(body["pr_number"], 7);
    assert_eq!(body["pr_state"], "open");
    assert!(!body["pr_url"].as_str().unwrap().is_empty());
    assert!(staging_deleted(repo, id));
    let branches: Vec<String> =
        sqlx::query_scalar("SELECT work_branches FROM chat_repositories WHERE chat_id = $1")
            .bind(chat)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    assert!(branches.contains(&"feat/x".to_owned()));
    f.db.close().await;
}

#[tokio::test]
async fn push_rejected_by_github_fails_the_request() {
    let Some(f) = fixture().await else { return };
    set_token(&f).await;
    let (id, _) = seed_request(&f, "refuse-ship").await;
    let (status, body) = decide(&f, id, "push").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "failed");
    assert!(!body["error"].as_str().unwrap_or_default().is_empty());
    assert_eq!(row_state(&f, id).await, "failed");
    f.db.close().await;
}

#[tokio::test]
async fn deny_drops_the_staging_ref() {
    let Some(f) = fixture().await else { return };
    set_token(&f).await;
    let repo = "deny-ok";
    let (id, _) = seed_request(&f, repo).await;
    let (status, body) = decide(&f, id, "deny").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "declined");
    assert!(staging_deleted(repo, id));
    assert_eq!(row_state(&f, id).await, "declined");
    f.db.close().await;
}

#[tokio::test]
async fn push_without_a_token_conflicts_and_stays_pending() {
    let Some(f) = fixture().await else { return };
    let (id, _) = seed_request(&f, "no-token").await;
    let (status, body) = decide(&f, id, "push").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(row_state(&f, id).await, "pending");
    f.db.close().await;
}
