//! DB-backed HTTP tests for the HTTP client (`routes/customapps.rs`): workspace
//! CRUD, collection import and the request runner.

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

async fn user_ws(f: &Fixture) -> Uuid {
    sqlx::query_scalar("SELECT workspace_id FROM users LIMIT 1")
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

async fn new_workspace(app: &Router, cookie: &str, body: Value) -> Value {
    let (st, ws) = call(
        app,
        Method::POST,
        "/api/v1/http/workspaces",
        cookie,
        Some(body),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{ws}");
    ws
}

#[tokio::test]
async fn workspace_bundle_folders_requests_and_validation() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    let bundle = new_workspace(
        &app,
        &cookie,
        json!({ "name": " API ", "description": "d", "seed_environments": true }),
    )
    .await;
    let ws = bundle["workspace"]["id"].as_str().unwrap().to_owned();
    assert_eq!(bundle["workspace"]["name"], "API");
    assert_eq!(bundle["workspace"]["default_auth"]["type"], "none");
    assert_eq!(bundle["environments"].as_array().unwrap().len(), 2);
    assert_eq!(bundle["environments"][0]["name"], "nonprod");
    assert_eq!(
        bundle["workspace"]["active_environment_id"],
        bundle["environments"][0]["id"]
    );

    let (st, folder) = call(
        &app,
        Method::POST,
        &format!("/api/v1/http/workspaces/{ws}/folders"),
        &cookie,
        Some(json!({ "name": "Users" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{folder}");
    assert_eq!(folder["default_auth"]["type"], "inherit");
    assert!(folder["parent_folder_id"].is_null());
    let fid = folder["id"].as_str().unwrap().to_owned();

    // A folder can't be its own parent.
    let (st, _) = call(
        &app,
        Method::PUT,
        &format!("/api/v1/http/folders/{fid}"),
        &cookie,
        Some(json!({ "name": "Users", "parent_folder_id": fid })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, req) = call(
        &app,
        Method::POST,
        &format!("/api/v1/http/workspaces/{ws}/requests"),
        &cookie,
        Some(json!({
            "name": "List", "method": "post", "url": " {{base_url}}/users ",
            "folder_id": fid, "timeout_ms": 5, "body_mode": "json", "body": "{}",
            "params": [{ "key": "a", "value": "1", "enabled": true }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{req}");
    assert_eq!(req["method"], "POST");
    assert_eq!(req["url"], "{{base_url}}/users");
    assert_eq!(req["timeout_ms"], 100);
    assert_eq!(req["follow_redirects"], true);
    assert_eq!(req["auth"]["type"], "inherit");
    assert_eq!(req["folder_id"], json!(fid));
    let rid = req["id"].as_str().unwrap().to_owned();

    let (st, bad) = call(
        &app,
        Method::POST,
        &format!("/api/v1/http/workspaces/{ws}/requests"),
        &cookie,
        Some(json!({ "name": "x", "method": "TRACE" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    assert_eq!(bad["field"], "method");

    let (st, upd) = call(
        &app,
        Method::PUT,
        &format!("/api/v1/http/requests/{rid}"),
        &cookie,
        Some(json!({ "name": "List2", "method": "GET", "url": "https://x.test", "follow_redirects": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{upd}");
    assert_eq!(upd["name"], "List2");
    assert_eq!(upd["follow_redirects"], false);
    assert!(upd["folder_id"].is_null());

    let (st, full) = call(
        &app,
        Method::GET,
        &format!("/api/v1/http/workspaces/{ws}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(full["folders"].as_array().unwrap().len(), 1);
    assert_eq!(full["requests"].as_array().unwrap().len(), 1);

    // Workspace validation: blank name, `inherit` default auth.
    for body in [
        json!({ "name": " " }),
        json!({ "name": "x", "default_auth": { "type": "inherit" } }),
    ] {
        let (st, _) = call(
            &app,
            Method::POST,
            "/api/v1/http/workspaces",
            &cookie,
            Some(body),
        )
        .await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let (st, _) = call(&app, Method::POST, "/api/v1/http/workspaces", &cookie, None).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Environments: unique names, active-environment switching.
    let (st, dup) = call(
        &app,
        Method::POST,
        &format!("/api/v1/http/workspaces/{ws}/environments"),
        &cookie,
        Some(json!({ "name": "prod" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{dup}");
    let prod = bundle["environments"][1]["id"].clone();
    let (st, upd) = call(
        &app,
        Method::PATCH,
        &format!("/api/v1/http/workspaces/{ws}/active-environment"),
        &cookie,
        Some(json!({ "environment_id": prod })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{upd}");
    assert_eq!(upd["active_environment_id"], prod);
    let (st, _) = call(
        &app,
        Method::PATCH,
        &format!("/api/v1/http/workspaces/{ws}/active-environment"),
        &cookie,
        Some(json!({ "environment_id": Uuid::now_v7() })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = call(
        &app,
        Method::DELETE,
        &format!("/api/v1/http/requests/{rid}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = call(
        &app,
        Method::DELETE,
        &format!("/api/v1/http/requests/{rid}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn import_curl_bruno_and_openapi() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let bundle = new_workspace(&app, &cookie, json!({ "name": "Imp" })).await;
    let ws = bundle["workspace"]["id"].as_str().unwrap().to_owned();
    let url = format!("/api/v1/http/workspaces/{ws}/import");

    let (st, res) = call(
        &app,
        Method::POST,
        &url,
        &cookie,
        Some(json!({
            "format": "curl",
            "content": "curl -X PUT 'https://api.example.com/items/1' -H 'X-Trace: 1' -d '{\"a\":1}'",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{res}");
    assert_eq!(res["requests_created"], 1);
    assert_eq!(res["folders_created"], 0);
    assert!(res.get("warnings").is_none());

    let (st, res) = call(
        &app,
        Method::POST,
        &url,
        &cookie,
        Some(json!({
            "format": "bru",
            "files": [
                { "path": "col/users/get.bru", "content": "meta {\n  name: Get user\n}\nget {\n  url: https://api.example.com/u\n}\n" },
                { "path": "col/users/folder.bru", "content": "headers {\n  X-Team: a\n}\n" },
                { "path": "col/environments/Dev.bru", "content": "vars {\n  host: dev.example.com\n}\nvars:secret [\n  TOKEN\n]\n" },
            ],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{res}");
    assert_eq!(res["requests_created"], 1);
    assert_eq!(res["folders_created"], 1);
    assert_eq!(res["environments_created"], 1);

    let (st, res) = call(
        &app,
        Method::POST,
        &url,
        &cookie,
        Some(json!({
            "format": "openapi",
            "content": "openapi: 3.0.0\nservers:\n  - url: https://api.example.com/v1/\npaths:\n  /pets:\n    get:\n      summary: List pets\n      tags: [Pets]\n      parameters:\n        - { name: limit, in: query }\n    post:\n      operationId: addPet\n      tags: [Pets]\n      requestBody:\n        content:\n          application/json:\n            example: { name: Rex }\n",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{res}");
    assert_eq!(res["requests_created"], 2);
    assert_eq!(res["folders_created"], 1);

    let (_, full) = call(
        &app,
        Method::GET,
        &format!("/api/v1/http/workspaces/{ws}"),
        &cookie,
        None,
    )
    .await;
    let requests = full["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 4);
    let names: Vec<&str> = requests
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    for n in [
        "PUT https://api.example.com/items/1",
        "Get user",
        "List pets",
        "addPet",
    ] {
        assert!(names.contains(&n), "{n} in {names:?}");
    }
    let add = requests.iter().find(|r| r["name"] == "addPet").unwrap();
    assert_eq!(add["url"], "https://api.example.com/v1/pets");
    assert_eq!(add["body_mode"], "json");
    assert!(add["body"].as_str().unwrap().contains("\"name\": \"Rex\""));
    let folders = full["folders"].as_array().unwrap();
    assert_eq!(folders.len(), 2);
    let users = folders.iter().find(|x| x["name"] == "users").unwrap();
    assert_eq!(users["default_headers"][0]["key"], "X-Team");
    let env = &full["environments"][0];
    assert_eq!(env["name"], "Dev");
    assert_eq!(env["color"], "green");
    assert_eq!(env["variables"][1]["secret_handle"], "token");

    for (body, field) in [
        (json!({ "format": "nope" }), "format"),
        (json!({ "format": "curl", "content": "curl -s" }), "content"),
        (json!({ "format": "bru" }), "files"),
        (
            json!({ "format": "openapi", "content": "paths: {}" }),
            "content",
        ),
        (
            json!({ "format": "curl", "content": "curl https://x.test", "folder_id": Uuid::now_v7() }),
            "folder_id",
        ),
    ] {
        let (st, err) = call(&app, Method::POST, &url, &cookie, Some(body.clone())).await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{body}: {err}");
        assert_eq!(err["field"], field, "{body}");
    }
}

#[tokio::test]
async fn adhoc_run_records_masked_execution_with_environment_variables() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let bundle = new_workspace(
        &app,
        &cookie,
        json!({
            "name": "Run",
            "default_vars": [{ "key": "host", "value": "nxdomain.invalid", "enabled": true }],
        }),
    )
    .await;
    let ws = bundle["workspace"]["id"].as_str().unwrap().to_owned();
    let run = format!("/api/v1/http/workspaces/{ws}/run");

    let (st, exec) = call(
        &app,
        Method::POST,
        &run,
        &cookie,
        Some(json!({ "request": {
            "method": "get",
            "url": "https://{{host}}/x?b=2",
            "params": [{ "key": "a", "value": "1 2", "enabled": true }],
            "headers": [{ "key": "x-trace", "value": "t", "enabled": true }],
            "auth": { "type": "bearer", "token": "supersecrettoken" },
            "timeout_ms": 3000,
        } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{exec}");
    assert_eq!(exec["method"], "GET");
    assert_eq!(exec["resolved_url"], "https://nxdomain.invalid/x?a=1+2&b=2");
    assert_eq!(exec["status_code"], 0);
    assert!(!exec["error"].as_str().unwrap().is_empty(), "{exec}");
    assert!(!exec["error"].as_str().unwrap().contains("supersecrettoken"));
    assert_eq!(exec["request_headers"]["Authorization"], "[redacted]");
    assert_eq!(exec["request_headers"]["X-Trace"], "t");
    assert!(exec["request_id"].is_null());
    assert!(exec["environment_id"].is_null());

    // The run is in the workspace's history.
    let (st, hist) = call(
        &app,
        Method::GET,
        &format!("/api/v1/http/workspaces/{ws}/executions"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hist["executions"].as_array().unwrap().len(), 1);
    assert_eq!(hist["executions"][0]["id"], exec["id"]);

    // Local and private addresses are refused and nothing is recorded.
    for url in [
        "http://127.0.0.1:1/",
        "https://localhost/",
        "ftp://example.com/",
    ] {
        let (st, err) = call(
            &app,
            Method::POST,
            &run,
            &cookie,
            Some(json!({ "request": { "url": url } })),
        )
        .await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{url}: {err}");
        assert_eq!(err["field"], "url");
    }
    // An unknown secret handle is a validation error, not a send.
    let (st, err) = call(
        &app,
        Method::POST,
        &run,
        &cookie,
        Some(json!({ "request": { "url": "https://x.test/{{secret:nope}}" } })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_eq!(err["field"], "variables");
    let (st, _) = call(
        &app,
        Method::POST,
        &run,
        &cookie,
        Some(json!({ "environment_id": Uuid::now_v7(), "request": { "url": "https://x.test" } })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (_, hist) = call(
        &app,
        Method::GET,
        &format!("/api/v1/http/workspaces/{ws}/executions"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(hist["executions"].as_array().unwrap().len(), 1);

    // A saved request runs with overrides and shows up in its own history.
    let (_, req) = call(
        &app,
        Method::POST,
        &format!("/api/v1/http/workspaces/{ws}/requests"),
        &cookie,
        Some(json!({ "name": "R", "url": "https://{{host}}/saved", "timeout_ms": 3000 })),
    )
    .await;
    let rid = req["id"].as_str().unwrap().to_owned();
    let (st, exec) = call(
        &app,
        Method::POST,
        &format!("/api/v1/http/requests/{rid}/run"),
        &cookie,
        Some(json!({ "override": { "name": "R", "method": "HEAD", "url": "https://{{host}}/over", "timeout_ms": 3000 } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{exec}");
    assert_eq!(exec["method"], "HEAD");
    assert_eq!(exec["resolved_url"], "https://nxdomain.invalid/over");
    assert_eq!(exec["request_id"], json!(rid));
    let (st, hist) = call(
        &app,
        Method::GET,
        &format!("/api/v1/http/requests/{rid}/executions"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hist["executions"].as_array().unwrap().len(), 1);
    // No body at all is allowed for a saved run.
    let (st, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/http/requests/{rid}/run"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn other_workspaces_http_data_is_not_found() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let my_ws = user_ws(&f).await;

    let other_ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (name, slug) VALUES ('Other', 'other') RETURNING id",
    )
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let other_user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (workspace_id, name, initials, email, password_hash)
         VALUES ($1, 'Other', 'OT', 'o@example.com', 'x') RETURNING id",
    )
    .bind(other_ws)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_ne!(my_ws, other_ws);
    let hw: Uuid = sqlx::query_scalar(
        "INSERT INTO http_workspaces (workspace_id, user_id, name) VALUES ($1, $2, 'Theirs') RETURNING id",
    )
    .bind(other_ws)
    .bind(other_user)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let hr: Uuid = sqlx::query_scalar(
        "INSERT INTO http_requests (http_workspace_id, name, url) VALUES ($1, 'r', 'https://x.test') RETURNING id",
    )
    .bind(hw)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();

    let ws_run = json!({ "request": { "url": "https://x.test" } });
    let ws_import = json!({ "format": "curl", "content": "curl https://x.test" });
    for (method, path, body) in [
        (Method::GET, format!("/api/v1/http/workspaces/{hw}"), None),
        (
            Method::POST,
            format!("/api/v1/http/workspaces/{hw}/run"),
            Some(ws_run),
        ),
        (
            Method::POST,
            format!("/api/v1/http/workspaces/{hw}/import"),
            Some(ws_import),
        ),
        (
            Method::POST,
            format!("/api/v1/http/requests/{hr}/run"),
            None,
        ),
        (
            Method::GET,
            format!("/api/v1/http/workspaces/{hw}/executions"),
            None,
        ),
        (
            Method::GET,
            format!("/api/v1/http/requests/{hr}/executions"),
            None,
        ),
        (
            Method::DELETE,
            format!("/api/v1/http/workspaces/{hw}"),
            None,
        ),
    ] {
        let (st, _) = call(&app, method.clone(), &path, &cookie, body).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{method} {path}");
    }
    let still: i64 = sqlx::query_scalar("SELECT count(*) FROM http_workspaces WHERE id = $1")
        .bind(hw)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(still, 1);
}

#[tokio::test]
async fn run_errors_and_stored_executions_never_carry_secrets() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let bundle = new_workspace(
        &app,
        &cookie,
        json!({ "name": "Mask", "default_vars": [
            { "key": "k", "value": "a\nb", "enabled": true }
        ] }),
    )
    .await;
    let ws = bundle["workspace"]["id"].as_str().unwrap().to_owned();
    let run = format!("/api/v1/http/workspaces/{ws}/run");

    // The line-break error quotes the raw template, not the resolved value.
    let (st, err) = call(
        &app,
        Method::POST,
        &run,
        &cookie,
        Some(json!({ "request": {
            "url": "https://nxdomain.invalid/",
            "headers": [{ "key": "X-Tpl-{{k}}", "value": "v", "enabled": true }],
        } })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    let msg = err["message"].as_str().unwrap();
    assert!(msg.contains("X-Tpl-{{k}}"), "{err}");
    assert!(!msg.contains('\n'), "{err}");

    // A secret with URL-special characters, sent in the query and a form.
    let secret = "ab+/c=d e";
    let (st, exec) = call(
        &app,
        Method::POST,
        &run,
        &cookie,
        Some(json!({ "request": {
            "method": "POST",
            "url": "https://nxdomain.invalid/p",
            "auth": { "type": "apikey", "api_key_name": "api_key",
                      "api_key_value": secret, "api_key_in": "query" },
            "body_mode": "form_urlencoded",
            "body_form": [{ "key": "token", "value": secret, "enabled": true }],
            "timeout_ms": 3000,
        } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{exec}");
    let (st, hist) = call(
        &app,
        Method::GET,
        &format!("/api/v1/http/workspaces/{ws}/executions"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    for doc in [exec.to_string(), hist.to_string()] {
        for enc in [
            secret,
            "ab+/c=d e",
            "ab%2B%2Fc%3Dd+e",
            "ab%2B%2Fc%3Dd%20e",
            "ab%2b%2fc%3dd+e",
            "ab%2B/c=d%20e",
            "d+e",
            "d%20e",
            "ab%2B",
        ] {
            assert!(!doc.contains(enc), "{enc} leaked in {doc}");
        }
    }
    assert!(exec["resolved_url"].as_str().unwrap().contains("[secret]"));
    assert!(exec["request_body"].as_str().unwrap().contains("[secret]"));
}

#[tokio::test]
async fn adhoc_run_request_id_must_belong_to_the_same_http_workspace() {
    let Some(f) = fixture().await else { return };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let a = new_workspace(&app, &cookie, json!({ "name": "A" })).await;
    let b = new_workspace(&app, &cookie, json!({ "name": "B" })).await;
    let a_id = a["workspace"]["id"].as_str().unwrap().to_owned();
    let b_id = b["workspace"]["id"].as_str().unwrap().to_owned();
    let (st, req) = call(
        &app,
        Method::POST,
        &format!("/api/v1/http/workspaces/{b_id}/requests"),
        &cookie,
        Some(json!({ "name": "R", "url": "https://nxdomain.invalid/" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{req}");
    let run = format!("/api/v1/http/workspaces/{a_id}/run");
    let body = |rid: String| json!({ "request_id": rid, "request": { "url": "https://nxdomain.invalid/", "timeout_ms": 3000 } });
    let (st, _) = call(
        &app,
        Method::POST,
        &run,
        &cookie,
        Some(body(req["id"].as_str().unwrap().to_owned())),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(
        &app,
        Method::POST,
        &run,
        &cookie,
        Some(body(Uuid::now_v7().to_string())),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, hist) = call(
        &app,
        Method::GET,
        &format!("/api/v1/http/workspaces/{a_id}/executions"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(hist["executions"].as_array().unwrap().len(), 0);
}
