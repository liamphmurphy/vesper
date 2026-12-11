//! DB-backed HTTP tests for the GitHub PR workbench routes (`routes/github_prs.rs`),
//! with a local axum server standing in for the GitHub API.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, unsafe_code)]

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
use vesper_realtime::hub::Hub;

const SECRETS_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

static ENV: Once = Once::new();

/// A fake GitHub API: answers by method and path.
async fn fake_github(req: AxumRequest) -> axum::response::Response {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let body: Bytes = to_bytes(req.into_body(), usize::MAX).await.unwrap();
    let body = String::from_utf8_lossy(&body).into_owned();
    let ok = |v: Value| (StatusCode::OK, v.to_string()).into_response();
    let not_found = || (StatusCode::NOT_FOUND, r#"{"message":"Not Found"}"#).into_response();
    match (method.as_str(), path.as_str()) {
        ("GET", "/repos/acme/vesper/pulls/7") => ok(json!({
            "title": "Fix the thing",
            "html_url": "https://github.com/acme/vesper/pull/7",
            "state": "open",
            "head": {"ref": "feat/x", "sha": "abc1234"},
            "base": {"ref": "main", "sha": "def5678"},
            "user": {"login": "alice", "avatar_url": ""},
            "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-02T00:00:00Z"
        })),
        ("GET", p) if p.starts_with("/repos/acme/vesper/pulls/7/") => ok(json!([])),
        ("GET", p) if p.ends_with("/check-runs") => ok(json!({"check_runs": []})),
        ("GET", p) if p.ends_with("/status") => ok(json!({"statuses": []})),
        ("GET", "/repos/acme/vesper") => ok(json!({})),
        ("GET", "/repos/acme/vesper/check-runs/55") => ok(json!({
            "name": "ci", "status": "completed", "conclusion": "failure",
            "output": {"title": "boom", "summary": "it broke", "text": null}
        })),
        ("GET", p) if p.starts_with("/repos/acme/vesper/check-runs/55/") => ok(json!([])),
        ("POST", "/graphql") if body.contains("PRDetailThreads") => ok(json!({
            "data": {"repository": {"pullRequest": {"reviewThreads": {"nodes": [null]}}}}
        })),
        ("POST", "/graphql") if body.contains("resolveReviewThread") => {
            ok(json!({"data": {"resolveReviewThread": null}}))
        }
        ("POST", "/graphql") => ok(json!({
            "data": {
                "viewer": {"login": "liam"},
                "reviewRequested": {"nodes": [null, {
                    "number": 7, "title": "Fix the thing",
                    "url": "https://github.com/acme/vesper/pull/7", "state": "OPEN",
                    "repository": {"nameWithOwner": "acme/vesper"},
                    "author": {"login": "alice", "avatarUrl": ""},
                    "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-02T00:00:00Z"
                }]},
                "authored": null
            }
        })),
        ("PUT", "/repos/acme/vesper/pulls/7/merge") => ok(json!({
            "merged": true, "sha": "feed", "message": "merged"
        })),
        ("POST", "/repos/acme/vesper/pulls/7/reviews") => {
            let sent: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(sent["event"], "COMMENT");
            assert_eq!(sent["comments"].as_array().map(Vec::len), Some(1));
            ok(json!({
                "id": 99, "state": "COMMENTED", "body": "",
                "html_url": "https://github.com/acme/vesper/pull/7#r99",
                "commit_id": "abc1234", "submitted_at": "2026-01-03T00:00:00Z"
            }))
        }
        ("POST", "/repos/acme/vesper/pulls/7/comments/12/replies") => (
            StatusCode::CREATED,
            json!({
                "id": 13, "node_id": "N13", "path": "a.go", "line": 3, "body": "thanks",
                "user": {"login": "liam"},
                "created_at": "2026-01-03T00:00:00Z", "updated_at": "2026-01-03T00:00:00Z"
            })
            .to_string(),
        )
            .into_response(),
        _ => not_found(),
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

async fn call_raw(
    app: &Router,
    method: Method,
    path: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, String) {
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
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

async fn call(
    app: &Router,
    method: Method,
    path: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (status, text) = call_raw(app, method, path, cookie, body).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

#[tokio::test]
async fn every_route_is_registered() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let id = Uuid::new_v4();
    let pr = "/api/v1/github/prs/acme/vesper/7";
    let routes: Vec<(Method, String)> = vec![
        (Method::GET, "/api/v1/github/prs".into()),
        (Method::GET, pr.into()),
        (Method::GET, format!("{pr}/file?path=a.rs&ref=abc")),
        (Method::GET, format!("{pr}/checks/55/log")),
        (Method::POST, format!("{pr}/comments")),
        (Method::POST, format!("{pr}/fix-loop")),
        (Method::POST, format!("{pr}/merge")),
        (Method::POST, format!("{pr}/prereview")),
        (Method::POST, format!("{pr}/threads/reply")),
        (Method::POST, format!("{pr}/threads/resolve")),
        (Method::PUT, format!("{pr}/review")),
        (Method::PUT, format!("{pr}/viewed")),
        (Method::PATCH, format!("/api/v1/github/prs/comments/{id}")),
        (Method::DELETE, format!("/api/v1/github/prs/comments/{id}")),
        (
            Method::POST,
            format!("/api/v1/github/prs/comments/{id}/dismiss"),
        ),
        (
            Method::POST,
            format!("/api/v1/github/prs/comments/{id}/promote"),
        ),
        (
            Method::POST,
            format!("/api/v1/github/prs/reviews/{id}/reject"),
        ),
        (
            Method::POST,
            format!("/api/v1/github/prs/reviews/{id}/submit"),
        ),
    ];
    for (method, path) in routes {
        let (status, text) = call_raw(&app, method.clone(), &path, &cookie, None).await;
        assert_ne!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path} not allowed"
        );
        assert_ne!(text, "404 page not found\n", "{method} {path} not routed");
    }
}

#[tokio::test]
async fn without_a_token_list_is_unconfigured_and_the_rest_conflict() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    let (st, v) = call(&app, Method::GET, "/api/v1/github/prs", &cookie, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["configured"], false);
    assert_eq!(v["scope"], "all");
    assert_eq!(v["items"], json!([]));
    assert_eq!(v["pending_reviews"], json!([]));

    let (st, v) = call(
        &app,
        Method::GET,
        "/api/v1/github/prs/acme/vesper/7",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(v["message"].as_str().unwrap().contains("git:pat"), "{v}");

    // Validation happens before the token is needed.
    let (st, v) = call(
        &app,
        Method::GET,
        "/api/v1/github/prs/acme/vesper/0",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["field"], "pull_request");
    let (st, v) = call(
        &app,
        Method::GET,
        "/api/v1/github/prs/acme/vesper/7/checks/abc/log",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["field"], "check_id");
    let (st, v) = call(
        &app,
        Method::GET,
        "/api/v1/github/prs/acme/vesper/7/file?path=../secret&ref=abc",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["field"], "path");
    let (st, v) = call(
        &app,
        Method::GET,
        "/api/v1/github/prs/acme/vesper/7/file?path=src/a.rs&ref=",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["field"], "ref");
}

#[tokio::test]
async fn local_review_and_comment_lifecycle() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let pr = "/api/v1/github/prs/acme/vesper/7";

    // A body is required, and it must be JSON.
    let (st, v) = call(&app, Method::PUT, &format!("{pr}/review"), &cookie, None).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["field"], "body");

    let (st, review) = call(
        &app,
        Method::PUT,
        &format!("{pr}/review"),
        &cookie,
        Some(json!({"event": "comment", "body": "LGTM", "head_sha": "abc1234", "title": "T"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{review}");
    assert_eq!(review["status"], "draft");
    assert_eq!(review["pr_url"], "https://github.com/acme/vesper/pull/7");
    assert_eq!(review["draft_event"], "COMMENT");
    let review_id = review["id"].as_str().unwrap().to_owned();

    // Adding a comment with no review_id reuses the PR's draft.
    let (st, comment) = call(
        &app,
        Method::POST,
        &format!("{pr}/comments"),
        &cookie,
        Some(
            json!({"path": "a.go", "line": 3, "side": "RIGHT", "body": "nit", "start_line": null}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{comment}");
    assert_eq!(comment["review_id"], review_id);
    assert_eq!(comment["status"], "draft");
    assert_eq!(comment["source"], "user");
    let cid = comment["id"].as_str().unwrap().to_owned();

    let (st, c) = call(
        &app,
        Method::PATCH,
        &format!("/api/v1/github/prs/comments/{cid}"),
        &cookie,
        Some(json!({"body": "better nit", "line": 4})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert_eq!(c["body"], "better nit");
    assert_eq!(c["line"], 4);

    let (st, c) = call(
        &app,
        Method::POST,
        &format!("/api/v1/github/prs/comments/{cid}/dismiss"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(c["status"], "dismissed");
    let (st, c) = call(
        &app,
        Method::POST,
        &format!("/api/v1/github/prs/comments/{cid}/promote"),
        &cookie,
        Some(json!({"body": "edited"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(c["status"], "promoted");
    assert_eq!(c["body"], "edited");

    // Viewed marks.
    let (st, v) = call(
        &app,
        Method::PUT,
        &format!("{pr}/viewed"),
        &cookie,
        Some(json!({"path": " a.go ", "patch_hash": "h1", "viewed": true})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v, json!({"path": "a.go", "view": "viewed"}));
    let (st, v) = call(
        &app,
        Method::PUT,
        &format!("{pr}/viewed"),
        &cookie,
        Some(json!({"path": "a.go"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["view"], "unviewed");

    let (st, _) = call(
        &app,
        Method::DELETE,
        &format!("/api/v1/github/prs/comments/{cid}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, v) = call(
        &app,
        Method::DELETE,
        &format!("/api/v1/github/prs/comments/{cid}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{v}");
    let (st, v) = call(
        &app,
        Method::PATCH,
        "/api/v1/github/prs/comments/not-a-uuid",
        &cookie,
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["field"], "id");

    // The workbench list carries the pending/draft state even unconfigured.
    let (st, rejected) = call(
        &app,
        Method::POST,
        &format!("/api/v1/github/prs/reviews/{review_id}/reject"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rejected}");
    assert_eq!(rejected["status"], "rejected");
    let (st, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/github/prs/reviews/{review_id}/reject"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn github_backed_routes_against_a_fake_github() {
    let Some(f) = fixture().await else { return };
    set_token(&f).await;
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let pr = "/api/v1/github/prs/acme/vesper/7";

    // List: null nodes/objects from GitHub decode; the feed is enriched.
    let (st, v) = call(
        &app,
        Method::GET,
        "/api/v1/github/prs?scope=all&refresh=1",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["configured"], true);
    assert_eq!(v["viewer_login"], "liam");
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["items"][0]["id"], "acme/vesper#7");

    // Detail: pr + active review + linked push request (null) + guide.
    let (st, v) = call(&app, Method::GET, pr, &cookie, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["pr"]["title"], "Fix the thing");
    assert_eq!(v["pr"]["head_ref"], "feat/x");
    assert!(v["linked_push_request"].is_null());
    assert_eq!(v["guide"]["head_sha"], "abc1234");
    assert!(v["active_review"]["pending_reviews"].is_array());

    // Check log falls back to the check run's output.
    let (st, v) = call(
        &app,
        Method::GET,
        &format!("{pr}/checks/55/log"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["source"], "check_run_output");
    assert!(v["log"].as_str().unwrap().contains("it broke"));

    // Thread reply (201) and resolve.
    let (st, v) = call(
        &app,
        Method::POST,
        &format!("{pr}/threads/reply"),
        &cookie,
        Some(json!({"in_reply_to_id": 12, "body": "thanks"})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["id"], 13);
    let (st, v) = call(
        &app,
        Method::POST,
        &format!("{pr}/threads/reply"),
        &cookie,
        Some(json!({"body": "x"})),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    let (st, v) = call(
        &app,
        Method::POST,
        &format!("{pr}/threads/resolve"),
        &cookie,
        Some(json!({"thread_node_id": "T1", "resolved": true})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v, json!({"thread_node_id": "T1", "resolved": true}));

    // Merge.
    let (st, v) = call(
        &app,
        Method::POST,
        &format!("{pr}/merge"),
        &cookie,
        Some(json!({"method": "squash", "expected_head_sha": "abc1234"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["merged"], true);
    assert_eq!(v["method"], "squash");
    let (st, v) = call(
        &app,
        Method::POST,
        &format!("{pr}/merge"),
        &cookie,
        Some(json!({"method": "squash"})),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["field"], "expected_head_sha");

    // Pre-review runs over the (empty) fake diff.
    let (st, v) = call(
        &app,
        Method::POST,
        &format!("{pr}/prereview"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["run"]["status"], "completed");

    // Submit the draft the pre-review pinned findings onto, plus one comment.
    let (_, review) = call(
        &app,
        Method::PUT,
        &format!("{pr}/review"),
        &cookie,
        Some(json!({"event": "COMMENT", "head_sha": "abc1234"})),
    )
    .await;
    let review_id = review["id"].as_str().unwrap().to_owned();
    // Only drafts/promoted comments are sent: drop whatever pre-review added.
    sqlx::query("DELETE FROM pr_review_comments WHERE review_id = $1::uuid")
        .bind(&review_id)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (st, _) = call(
        &app,
        Method::POST,
        &format!("{pr}/comments"),
        &cookie,
        Some(json!({"review_id": review_id, "path": "a.go", "line": 3, "body": "nit"})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, v) = call(
        &app,
        Method::POST,
        &format!("/api/v1/github/prs/reviews/{review_id}/submit"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["review"]["status"], "submitted");
    assert_eq!(v["github_review"]["id"], 99);
    assert_eq!(v["submitted_comments"], 1);

    // Fix-loop starts a chat (no linked push request) with no failing checks.
    let (st, v) = call(
        &app,
        Method::POST,
        &format!("{pr}/fix-loop"),
        &cookie,
        Some(json!({"mode": "review"})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert!(v["chat_id"].is_string());
    assert!(v["message_id"].is_null());
    assert!(v["linked_push_request_id"].is_null());
    assert_eq!(v["repository"], "acme/vesper");
    assert_eq!(v["pr_number"], 7);
    assert_eq!(v["branch"], "feat/x");
    assert_eq!(v["failing_checks"], 0);
    assert_eq!(v["unresolved_threads"], 0);
    let (st, v) = call(
        &app,
        Method::POST,
        &format!("{pr}/fix-loop"),
        &cookie,
        Some(json!({"mode": "bogus"})),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["field"], "mode");
}
