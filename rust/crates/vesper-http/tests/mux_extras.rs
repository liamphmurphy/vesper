//! DB-backed HTTP tests for the routes Go registers on the mux outside OpenAPI
//! (`routes/mux_extras.rs`): dock chats, automations, doctor, Mission Control
//! and the message speech stream.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;
use vesper_core::blob;
use vesper_db::testdb::{self, TestDb};
use vesper_http::{AppState, router};
use vesper_realtime::hub::Hub;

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

async fn raw(app: &Router, method: Method, path: &str, body: Option<Value>) -> Response {
    let mut b = Request::builder().method(method).uri(path);
    let body = match body {
        Some(v) => {
            b = b.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    app.clone().oneshot(b.body(body).unwrap()).await.unwrap()
}

async fn call(
    app: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let resp = raw(app, method, path, body).await;
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 22).await.unwrap();
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, val)
}

async fn new_chat(app: &Router, title: &str) -> String {
    let (st, chat) = call(
        app,
        Method::POST,
        "/api/v1/chats",
        Some(json!({ "title": title })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{chat}");
    chat["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn dock_chats_round_trip_and_validation() {
    let Some(fx) = fixture().await else { return };
    let app = fx.app();
    let chat_id = new_chat(&app, "Dock me").await;

    let (st, empty) = call(&app, Method::GET, "/api/v1/dock-chats?scope=app:work", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(empty, json!({ "chats": [] }));

    for scope in ["app:work", "page:0198f2a0-0000-7000-8000-000000000001"] {
        let (st, _) = call(
            &app,
            Method::POST,
            "/api/v1/dock-chats",
            Some(json!({ "scope": scope, "chat_id": chat_id })),
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT, "{scope}");
    }
    // Attaching again just refreshes it.
    let (st, _) = call(
        &app,
        Method::POST,
        "/api/v1/dock-chats",
        Some(json!({ "scope": "app:work", "chat_id": chat_id })),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let resp = raw(&app, Method::GET, "/api/v1/dock-chats?scope=app:work", None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
    let list: Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 1 << 22).await.unwrap()).unwrap();
    let chats = list["chats"].as_array().unwrap();
    assert_eq!(chats.len(), 1, "{list}");
    assert_eq!(chats[0]["id"], chat_id);
    assert_eq!(chats[0]["title"], "Dock me");

    // Another scope keeps its own chats.
    let (_, other) = call(
        &app,
        Method::GET,
        "/api/v1/dock-chats?scope=app:knowledge",
        None,
    )
    .await;
    assert_eq!(other, json!({ "chats": [] }));

    // Archived chats drop out.
    sqlx::query("UPDATE chat_sessions SET archived = true WHERE id = $1")
        .bind(Uuid::parse_str(&chat_id).unwrap())
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let (_, gone) = call(&app, Method::GET, "/api/v1/dock-chats?scope=app:work", None).await;
    assert_eq!(gone, json!({ "chats": [] }));

    // Scope validation: 422 with the field.
    let (st, err) = call(&app, Method::GET, "/api/v1/dock-chats?scope=bogus", None).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(err["field"], "scope");
    let (st, _) = call(
        &app,
        Method::POST,
        "/api/v1/dock-chats",
        Some(json!({ "scope": "App:Bad", "chat_id": chat_id })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    // Unknown JSON fields are refused.
    let (st, _) = call(
        &app,
        Method::POST,
        "/api/v1/dock-chats",
        Some(json!({ "scope": "app:work", "chat_id": chat_id, "extra": 1 })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // A chat that isn't the person's own (or doesn't exist) is a 404.
    let (st, _) = call(
        &app,
        Method::POST,
        "/api/v1/dock-chats",
        Some(json!({ "scope": "app:work", "chat_id": Uuid::new_v4() })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    fx.db.close().await;
}

#[tokio::test]
async fn automations_templates_triggers_and_events() {
    let Some(fx) = fixture().await else { return };
    let app = fx.app();

    let (st, tpls) = call(&app, Method::GET, "/api/v1/automations/templates", None).await;
    assert_eq!(st, StatusCode::OK);
    let tpls = tpls["templates"].as_array().unwrap();
    assert!(!tpls.is_empty());
    let slug = tpls[0]["slug"].as_str().unwrap().to_owned();
    assert!(tpls[0]["graph"].is_object() || tpls[0]["graph"].is_array());

    let (st, none) = call(&app, Method::GET, "/api/v1/automations/triggers", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(none, json!({ "triggers": [] }));

    // Installing a template makes and publishes its workflow and wires its trigger.
    let (st, installed) = call(
        &app,
        Method::POST,
        &format!("/api/v1/automations/templates/{slug}/install"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{installed}");
    let wf_id = installed["workflow"]["id"].as_str().unwrap().to_owned();
    assert_eq!(installed["workflow"]["published_version"], 1);
    let tpl_trigger = installed["trigger"]["id"].as_str().unwrap().to_owned();
    assert_eq!(installed["trigger"]["workflow_id"], wf_id);

    let (st, _) = call(
        &app,
        Method::POST,
        "/api/v1/automations/templates/no-such-template/install",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // PATCH a trigger.
    let (st, patched) = call(
        &app,
        Method::PATCH,
        &format!("/api/v1/automations/triggers/{tpl_trigger}"),
        Some(json!({ "name": "Renamed", "enabled": false, "cooldown_seconds": 30 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{patched}");
    assert_eq!(patched["name"], "Renamed");
    assert_eq!(patched["enabled"], false);
    assert_eq!(patched["cooldown_seconds"], 30);

    // A webhook trigger returns its secret once and can rotate it.
    let (st, created) = call(
        &app,
        Method::POST,
        "/api/v1/automations/triggers",
        Some(json!({ "workflow_id": wf_id, "name": "Hook", "kind": "webhook" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");
    let hook = created["trigger"]["id"].as_str().unwrap().to_owned();
    let first_secret = created["webhook_secret"].as_str().unwrap().to_owned();
    assert!(!first_secret.is_empty());
    assert_eq!(created["trigger"]["has_webhook_secret"], true);

    let (st, rotated) = call(
        &app,
        Method::POST,
        &format!("/api/v1/automations/triggers/{hook}/rotate-secret"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rotated}");
    let second_secret = rotated["webhook_secret"].as_str().unwrap();
    assert_ne!(second_secret, first_secret);
    assert_eq!(rotated["trigger"]["id"], hook);

    // Only webhook triggers have a secret to rotate.
    let (st, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/automations/triggers/{tpl_trigger}/rotate-secret"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // A dry-run test of the webhook trigger logs an event.
    let (st, tested) = call(
        &app,
        Method::POST,
        &format!("/api/v1/automations/triggers/{hook}/test"),
        Some(json!({ "payload": { "hello": "world" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{tested}");
    assert_eq!(tested["dry_run"], true);
    let (st, events) = call(
        &app,
        Method::GET,
        &format!("/api/v1/automations/events?trigger_id={hook}&limit=5"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(events["events"].is_array(), "{events}");
    let (st, _) = call(
        &app,
        Method::GET,
        "/api/v1/automations/events?trigger_id=nope",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // The webhook endpoint wants the secret.
    let (st, body) = call(
        &app,
        Method::POST,
        &format!("/api/v1/webhooks/triggers/{hook}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "unauthorized");
    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1/webhooks/triggers/{hook}"))
        .header("x-vesper-webhook-secret", "wrong")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Unknown, non-webhook and disabled triggers look like a wrong secret.
    let hook_url = format!("/api/v1/webhooks/triggers/{hook}");
    let fire = |url: String, secret: String, body: Vec<u8>| {
        let app = app.clone();
        async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri(url)
                .header("x-vesper-webhook-secret", secret)
                .body(Body::from(body))
                .unwrap();
            let resp = app.oneshot(req).await.unwrap();
            let st = resp.status();
            let bytes = to_bytes(resp.into_body(), 1 << 22).await.unwrap();
            (
                st,
                serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
            )
        }
    };
    let secret = second_secret.to_owned();
    for url in [
        format!("/api/v1/webhooks/triggers/{}", Uuid::new_v4()),
        format!("/api/v1/webhooks/triggers/{tpl_trigger}"),
    ] {
        let (st, b) = fire(url, secret.clone(), b"{}".to_vec()).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{b}");
        assert_eq!(b["code"], "unauthorized");
    }
    let (st, b) = fire(hook_url.clone(), "wrong".into(), b"{}".to_vec()).await;
    assert_eq!(
        (st, &b["code"]),
        (StatusCode::UNAUTHORIZED, &json!("unauthorized"))
    );

    // The body must be a JSON object within the cap; empty is allowed.
    let (st, b) = fire(hook_url.clone(), secret.clone(), b"not json".to_vec()).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    let (st, _) = fire(hook_url.clone(), secret.clone(), b"[1,2]".to_vec()).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = fire(hook_url.clone(), secret.clone(), vec![b' '; (1 << 20) + 1]).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
    let (st, b) = fire(hook_url.clone(), secret.clone(), Vec::new()).await;
    assert_eq!(st, StatusCode::OK, "{b}");

    // Oversized trigger-management bodies are refused.
    let big = format!("{{\"name\":\"{}\"}}", "x".repeat((4 << 20) + 1));
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/automations/triggers")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(big))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // A disabled trigger is indistinguishable too.
    let (st, _) = call(
        &app,
        Method::PATCH,
        &format!("/api/v1/automations/triggers/{hook}"),
        Some(json!({ "enabled": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, b) = fire(hook_url, secret, b"{}".to_vec()).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{b}");
    assert_eq!(b["code"], "unauthorized");

    let (_, listed) = call(&app, Method::GET, "/api/v1/automations/triggers", None).await;
    assert_eq!(listed["triggers"].as_array().unwrap().len(), 2);

    // DELETE, then it's gone.
    let path = format!("/api/v1/automations/triggers/{hook}");
    let (st, _) = call(&app, Method::DELETE, &path, None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = call(&app, Method::DELETE, &path, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(&app, Method::PATCH, &path, Some(json!({ "name": "x" }))).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, err) = call(
        &app,
        Method::DELETE,
        "/api/v1/automations/triggers/not-a-uuid",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(err["field"], "id");

    fx.db.close().await;
}

#[tokio::test]
async fn mission_lists_and_clears_pending_pushes() {
    let Some(fx) = fixture().await else { return };
    let app = fx.app();
    let chat_id = Uuid::parse_str(&new_chat(&app, "Ship it").await).unwrap();

    let (st, empty) = call(&app, Method::GET, "/api/v1/mission/push-requests", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(empty, json!({ "requests": [] }));

    let mut ids = Vec::new();
    for (title, state) in [("Pending one", "pending"), ("Still staging", "staging")] {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state) \
             SELECT workspace_id, created_by, id, agent_id, 'https://github.com/o/r', 'feature', $2, $3 \
             FROM chat_sessions WHERE id = $1 RETURNING id",
        )
        .bind(chat_id)
        .bind(title)
        .bind(state)
        .fetch_one(&fx.db.pool)
        .await
        .unwrap();
        ids.push(id);
    }

    let (st, list) = call(&app, Method::GET, "/api/v1/mission/push-requests", None).await;
    assert_eq!(st, StatusCode::OK);
    let reqs = list["requests"].as_array().unwrap();
    assert_eq!(reqs.len(), 2, "{list}");
    assert_eq!(reqs[0]["chat_id"], chat_id.to_string());
    assert_eq!(reqs[0]["chat_title"], "Ship it");
    assert_eq!(reqs[0]["repository"], "https://github.com/o/r");

    let (st, err) = call(
        &app,
        Method::POST,
        "/api/v1/mission/clear",
        Some(json!({ "scope": "nope" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(err["field"], "scope");

    // Only pending requests are declined; staging ones are left alone.
    let (st, cleared) = call(
        &app,
        Method::POST,
        "/api/v1/mission/clear",
        Some(json!({ "scope": "pushes" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["push_requests_declined"], 1);
    assert_eq!(cleared["cleared_total"], 1);
    assert_eq!(cleared["inbox_cleared_ids"], json!([]));
    assert_eq!(cleared["mail_triage_cleared_ids"], json!([]));
    let states: Vec<(String, String)> =
        sqlx::query_as("SELECT title, state FROM push_requests ORDER BY title")
            .fetch_all(&fx.db.pool)
            .await
            .unwrap();
    assert_eq!(
        states,
        [
            ("Pending one".to_owned(), "declined".to_owned()),
            ("Still staging".to_owned(), "staging".to_owned())
        ]
    );
    let (_, after) = call(&app, Method::GET, "/api/v1/mission/push-requests", None).await;
    assert_eq!(after["requests"].as_array().unwrap().len(), 1);

    // An empty body clears everything in scope "all".
    let resp = raw(&app, Method::POST, "/api/v1/mission/clear", None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let (st, _) = call(
        &app,
        Method::POST,
        "/api/v1/mission/clear",
        Some(json!({ "push_request_ids": ["nope"] })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    fx.db.close().await;
}

#[tokio::test]
async fn doctor_reports_and_repairs() {
    let Some(fx) = fixture().await else { return };
    let app = fx.app();

    let (st, rep) = call(&app, Method::GET, "/api/v1/doctor", None).await;
    assert_eq!(st, StatusCode::OK, "{rep}");
    let checks = rep["checks"].as_array().unwrap();
    let ids: Vec<&str> = checks.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "postgres",
            "vm_runtime",
            "local_models",
            "tailscale",
            "messaging_bridge",
            "heartbeat"
        ]
    );
    assert_eq!(checks[0]["status"], "ok");
    assert!(
        checks[0]["summary"]
            .as_str()
            .unwrap()
            .contains("migration v")
    );
    assert!(rep["overall"].is_string());
    assert!(rep["checked_at"].is_string());
    assert!(rep["host_os"].as_str().unwrap().contains('/'));
    assert_eq!(checks[3]["repair_action"], "refresh_network");

    let (st, fixed) = call(
        &app,
        Method::POST,
        "/api/v1/doctor/repair",
        Some(json!({ "action": "reseed_defaults" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{fixed}");
    assert_eq!(
        fixed["message"],
        "Re-seeded default workspace runtime configs."
    );
    assert_eq!(fixed["report"]["checks"].as_array().unwrap().len(), 6);

    let (st, fixed) = call(
        &app,
        Method::POST,
        "/api/v1/doctor/repair",
        Some(json!({ "action": "refresh_network" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{fixed}");

    let (st, err) = call(
        &app,
        Method::POST,
        "/api/v1/doctor/repair",
        Some(json!({ "action": "format_disk" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(err["field"], "action");
    let (st, err) = call(&app, Method::POST, "/api/v1/doctor/repair", None).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(err["field"], "body");

    fx.db.close().await;
}

#[tokio::test]
async fn speech_stream_errors_without_a_voice() {
    let Some(fx) = fixture().await else { return };
    let app = fx.app();
    let chat_id = Uuid::parse_str(&new_chat(&app, "Talk").await).unwrap();
    let msg_id: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_messages (session_id, seq, role, body_md) \
         VALUES ($1, 1, 'assistant', 'Good morning. Here is a short reply with a few words.') RETURNING id",
    )
    .bind(chat_id)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    let path = format!("/api/v1/chats/{chat_id}/messages/{msg_id}/speech/stream");

    // No persona: the built-in Assistant has no voice. (A new chat may default to a seeded persona.)
    sqlx::query("UPDATE chat_sessions SET persona_id = NULL WHERE id = $1")
        .bind(chat_id)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let (st, err) = call(&app, Method::GET, &path, None).await;
    assert_eq!(st, StatusCode::CONFLICT, "{err}");
    assert!(
        err["message"].as_str().unwrap().contains("no voice"),
        "{err}"
    );

    // A persona whose voice is on, but no speech provider is configured.
    let (st, persona) = call(
        &app,
        Method::POST,
        "/api/v1/personas",
        Some(json!({ "name": "Ada", "description": "talks" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{persona}");
    let pid = Uuid::parse_str(persona["id"].as_str().unwrap()).unwrap();
    sqlx::query("UPDATE personas SET voice_mode = 'always' WHERE id = $1")
        .bind(pid)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE chat_sessions SET persona_id = $1 WHERE id = $2")
        .bind(pid)
        .bind(chat_id)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let resp = raw(&app, Method::GET, &path, None).await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let err: Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(err["code"], "conflict");

    // A voice that's off is a conflict naming the persona.
    sqlx::query("UPDATE personas SET voice_mode = 'off' WHERE id = $1")
        .bind(pid)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let (st, err) = call(&app, Method::GET, &path, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(
        err["message"]
            .as_str()
            .unwrap()
            .contains("Ada's voice is off")
    );

    // Validation: bad ids, unknown message, bad part.
    let (st, err) = call(
        &app,
        Method::GET,
        "/api/v1/chats/nope/messages/x/speech/stream",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(err["field"], "id");
    let (st, _) = call(
        &app,
        Method::GET,
        &format!(
            "/api/v1/chats/{chat_id}/messages/{}/speech/stream",
            Uuid::new_v4()
        ),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(
        &app,
        Method::GET,
        &format!(
            "/api/v1/chats/{}/messages/{msg_id}/speech/stream",
            Uuid::new_v4()
        ),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    fx.db.close().await;
}
