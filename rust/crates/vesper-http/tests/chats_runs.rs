//! DB-backed HTTP integration tests for `routes/chats_runs.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;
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

impl Fixture {
    fn app(&self) -> Router {
        router(self.state.clone())
    }

    fn pool(&self) -> &PgPool {
        &self.db.pool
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
    let blobs = Arc::new(blob::Store::with_dir(
        dir.path(),
        vec!["artifacts".into(), "run-logs".into()],
    ));
    blobs.ensure_buckets().await.unwrap();
    let state = AppState::new(db.pool.clone(), Hub::new(), blobs, "test-version");
    Some(Fixture {
        db,
        state,
        _blobs: dir,
    })
}

async fn sign_in(f: &Fixture) -> String {
    let code = session::new_sign_in_code(f.pool()).await.unwrap();
    let req = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/v1/sign-in?code={code}"))
        .body(Body::empty())
        .unwrap();
    let resp = f.app().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    resp.headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with("vesper_session="))
        .map(|v| v.split(';').next().unwrap().to_owned())
        .expect("session cookie")
}

async fn send_json(
    app: &Router,
    method: Method,
    path: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> Response {
    let mut b = Request::builder().method(method).uri(path);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    let body = match body {
        Some(v) => {
            b = b.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    app.clone().oneshot(b.body(body).unwrap()).await.unwrap()
}

async fn json_body(resp: Response) -> Value {
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn unauthenticated_requests_are_rejected() {
    let Some(f) = fixture().await else {
        return;
    };
    let app = f.app();
    for (method, path) in [
        (Method::GET, "/api/v1/chats"),
        (Method::POST, "/api/v1/chats"),
        (Method::GET, "/api/v1/chat-search?q=hello"),
        (Method::GET, "/api/v1/chat-suggestions"),
        (Method::GET, "/api/v1/runs"),
        (Method::GET, "/api/v1/costs"),
    ] {
        let resp = send_json(&app, method, path, None, None).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{path}");
    }
}

#[tokio::test]
async fn chat_suggestions_are_scoped_and_expire() {
    let Some(f) = fixture().await else { return };
    let app = f.app();
    let cookie = sign_in(&f).await;
    let space:Uuid=sqlx::query_scalar("INSERT INTO chat_spaces (workspace_id,user_id,name) SELECT workspace_id,id,'Writing' FROM users LIMIT 1 RETURNING id").fetch_one(f.pool()).await.unwrap();
    for (scope, title) in [(None, "Personal"), (Some(space), "Novel")] {
        sqlx::query("INSERT INTO chat_suggestions (workspace_id,user_id,space_id,items,generated_at) SELECT workspace_id,user_id,$1,$2,now() FROM chat_spaces WHERE id=$3")
            .bind(scope).bind(json!([{"title":title,"detail":"Recent chat","prompt":"Edit this","icon":"edit"}])).bind(space).execute(f.pool()).await.unwrap();
    }
    let path = "/api/v1/chat-suggestions";
    for (suffix, title) in [
        (String::new(), "Personal"),
        (format!("?space_id={space}"), "Novel"),
    ] {
        let resp = send_json(
            &app,
            Method::GET,
            &format!("{path}{suffix}"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(json_body(resp).await["suggestions"][0]["title"], title);
    }
    sqlx::query("UPDATE chat_suggestions SET generated_at=now()-interval '15 days'")
        .execute(f.pool())
        .await
        .unwrap();
    let resp = send_json(&app, Method::GET, path, Some(&cookie), None).await;
    assert_eq!(json_body(resp).await["suggestions"], json!([]));
}

#[tokio::test]
async fn chat_crud_messages_search_and_attachments() {
    let Some(f) = fixture().await else {
        return;
    };
    let app = f.app();
    let cookie = sign_in(&f).await;

    // Chat models & refresh respond 200.
    let resp = send_json(
        &app,
        Method::GET,
        "/api/v1/chat-models",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let models = json_body(resp).await;
    assert!(models.is_array());

    let resp = send_json(
        &app,
        Method::POST,
        "/api/v1/chat-models/refresh",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let refreshed = json_body(resp).await;
    assert!(refreshed.is_array());

    let resp = send_json(
        &app,
        Method::GET,
        "/api/v1/chat-suggestions",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["suggestions"], json!([]));

    // Create a chat.
    let resp = send_json(
        &app,
        Method::POST,
        "/api/v1/chats",
        Some(&cookie),
        Some(json!({ "title": "First chat" })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created = json_body(resp).await;
    let chat_id = created["id"].as_str().unwrap().to_owned();
    assert_eq!(created["title"], "First chat");
    let rev = created["revision"].as_i64().unwrap();

    // List chats includes the new chat.
    let resp = send_json(
        &app,
        Method::GET,
        "/api/v1/chats?persona_id=all",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let listed = json_body(resp).await;
    assert!(
        listed["chats"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == chat_id)
    );

    // Get chat.
    let resp = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/chats/{chat_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["title"], "First chat");

    // Update chat title.
    let resp = send_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/chats/{chat_id}"),
        Some(&cookie),
        Some(json!({ "revision": rev, "title": "Renamed chat" })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let updated = json_body(resp).await;
    assert_eq!(updated["title"], "Renamed chat");
    assert_eq!(updated["revision"], rev + 1);

    // Upload a chat attachment and fetch its content.
    let boundary = "----VesperTestBoundary";
    let mp_body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"note.txt\"\r\nContent-Type: text/plain\r\n\r\nhello attachment\r\n--{boundary}--\r\n"
    );
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/chat-attachments")
        .header(header::COOKIE, &cookie)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(mp_body))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let att = json_body(resp).await;
    let att_id = att["id"].as_str().unwrap();
    assert_eq!(att["filename"], "note.txt");

    let resp = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/chat-attachments/{att_id}/content"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let content = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    assert_eq!(content.as_ref(), b"hello attachment");

    // Post a message to the chat.
    let resp = send_json(
        &app,
        Method::POST,
        &format!("/api/v1/chats/{chat_id}/messages"),
        Some(&cookie),
        Some(json!({ "body": "Searchable flamingo message", "attachment_ids": [att_id] })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let posted = json_body(resp).await;
    let msg_id = posted["message"]["id"].as_str().unwrap().to_owned();
    assert_eq!(posted["message"]["body_md"], "Searchable flamingo message");

    // List messages.
    let resp = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/chats/{chat_id}/messages"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let msgs = json_body(resp).await;
    assert_eq!(msgs["messages"].as_array().unwrap().len(), 1);

    // Bookmark message.
    let resp = send_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/chats/{chat_id}/messages/{msg_id}/bookmark"),
        Some(&cookie),
        Some(json!({ "bookmarked": true })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["bookmarked"], true);

    // Search chats.
    let resp = send_json(
        &app,
        Method::GET,
        "/api/v1/chat-search?q=flamingo",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let hits = json_body(resp).await;
    assert_eq!(hits["hits"].as_array().unwrap().len(), 1);
    assert_eq!(hits["hits"][0]["chat_id"], chat_id);

    // Delete chat.
    let resp = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/chats/{chat_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    let resp = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/chats/{chat_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

fn text_upload(cookie: &str, size: usize) -> Request<Body> {
    let boundary = "----VesperTestBoundary";
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"big.txt\"\r\nContent-Type: text/plain\r\n\r\n"
    )
    .into_bytes();
    body.resize(body.len() + size, b'a');
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Request::builder()
        .method(Method::POST)
        .uri("/api/v1/chat-attachments")
        .header(header::COOKIE, cookie)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap()
}

/// The upload route must accept files up to the attachment limit, not stop at
/// axum's default 2 MB request body cap.
#[tokio::test]
async fn chat_attachment_upload_accepts_files_up_to_the_attachment_limit() {
    let Some(f) = fixture().await else {
        return;
    };
    let app = f.app();
    let cookie = sign_in(&f).await;
    let limit =
        usize::try_from(vesper_runner::runs::attachments::MAX_CHAT_ATTACHMENT_BYTES).unwrap();

    let resp = app
        .clone()
        .oneshot(text_upload(&cookie, 10 << 20))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    assert_eq!(json_body(resp).await["size_bytes"], 10 << 20);

    let resp = app
        .clone()
        .oneshot(text_upload(&cookie, limit))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Just past the limit is the handler's explanatory 422, not a bare 413.
    let resp = app.oneshot(text_upload(&cookie, limit + 1)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn runs_list_get_events_cancel_and_costs() {
    let Some(f) = fixture().await else {
        return;
    };
    let app = f.app();
    let cookie = sign_in(&f).await;

    // Create a chat with a message so a real run + turn exists in Postgres.
    let resp = send_json(
        &app,
        Method::POST,
        "/api/v1/chats",
        Some(&cookie),
        Some(json!({
            "title": "Run test chat",
            "message": { "body": "Hello run" }
        })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let chat = json_body(resp).await;
    let run_id = chat["current_run_id"].as_str().unwrap().to_owned();
    let run_uuid = Uuid::parse_str(&run_id).unwrap();

    // Add a run event directly via SQL so events endpoint returns it.
    sqlx::query("INSERT INTO run_events (run_id, type, payload) VALUES ($1, 'message', $2)")
        .bind(run_uuid)
        .bind(json!({"text": "started"}))
        .execute(f.pool())
        .await
        .unwrap();

    // GET /api/v1/runs (chat runs are hidden by default, so 200 with empty array).
    let resp = send_json(
        &app,
        Method::GET,
        "/api/v1/runs?state=all",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let list = json_body(resp).await;
    assert!(list["runs"].is_array());

    // Node Link runs record `workspace_host_path` without setting `workspace_volume`.
    sqlx::query("UPDATE runs SET workspace_host_path = '/tmp/vesper-test-checkout', workspace_volume = NULL WHERE id = $1")
        .bind(uuid::Uuid::parse_str(&run_id).unwrap())
        .execute(f.pool())
        .await
        .unwrap();

    // GET /api/v1/runs/{id}
    let resp = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/runs/{run_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let got = json_body(resp).await;
    assert_eq!(got["run"]["id"], run_id);
    assert_eq!(got["run"]["workspace_path"], "/tmp/vesper-test-checkout");
    assert!(!got["events"].as_array().unwrap().is_empty());

    // GET /api/v1/runs/{id}/events
    let resp = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/runs/{run_id}/events"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let evs = json_body(resp).await;
    assert!(!evs["events"].as_array().unwrap().is_empty());

    // POST /api/v1/runs/{id}/cancel
    let resp = send_json(
        &app,
        Method::POST,
        &format!("/api/v1/runs/{run_id}/cancel"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let cancelled = json_body(resp).await;
    assert!(
        matches!(
            cancelled["state"].as_str(),
            Some("cancelled" | "paused" | "waiting")
        ),
        "unexpected post-cancel chat run state: {}",
        cancelled["state"]
    );

    // GET /api/v1/costs
    let resp = send_json(
        &app,
        Method::GET,
        "/api/v1/costs?from=2026-12-01&to=2026-12-09",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let costs = json_body(resp).await;
    assert_eq!(costs["total"]["key"], "total");
    assert_eq!(costs["days"].as_array().unwrap().len(), 9);

    // Invalid costs range (only `from` given) -> 422.
    let resp = send_json(
        &app,
        Method::GET,
        "/api/v1/costs?from=2026-12-01",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn chat_canvases_use_session_id_and_version_rows() {
    let Some(f) = fixture().await else {
        return;
    };
    let app = f.app();
    let cookie = sign_in(&f).await;
    let resp = send_json(
        &app,
        Method::POST,
        "/api/v1/chats",
        Some(&cookie),
        Some(json!({ "title": "Canvas chat" })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let chat_id: Uuid = json_body(resp).await["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let user_id: Uuid = sqlx::query_scalar("SELECT id FROM users LIMIT 1")
        .fetch_one(f.pool())
        .await
        .unwrap();

    let mut ids = vec![];
    for (kind, title) in [("text", "Notes"), ("design", "Flow")] {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_canvases (session_id, kind, title) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(chat_id)
        .bind(kind)
        .bind(title)
        .fetch_one(f.pool())
        .await
        .unwrap();
        for (seq, body) in [(1, "one"), (2, "two")] {
            sqlx::query(
                "INSERT INTO chat_canvas_versions (canvas_id, seq, body, note, author_type, author_id) \
                 VALUES ($1, $2, $3, '', 'user', $4)",
            )
            .bind(id)
            .bind(seq)
            .bind(body)
            .bind(user_id)
            .execute(f.pool())
            .await
            .unwrap();
        }
        ids.push(id);
    }

    let resp = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/chats/{chat_id}/canvases"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let list = json_body(resp).await;
    let canvases = list["canvases"].as_array().unwrap();
    assert_eq!(canvases.len(), 2);
    assert_eq!(canvases[0]["id"], ids[0].to_string());
    for c in canvases {
        let mut keys: Vec<&str> = c.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["created_at", "id", "kind", "seq", "title", "updated_at"]
        );
        assert_eq!(c["seq"], 2);
    }

    let resp = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/chats/{chat_id}/canvases/{}?seq=1", ids[0]),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let c = json_body(resp).await;
    assert_eq!(
        (c["seq"].as_i64(), c["viewing_seq"].as_i64()),
        (Some(2), Some(1))
    );
    assert_eq!(c["body"], "one");
    assert_eq!(c["versions"][0]["seq"], 2);
    assert!(c["promoted_artifact_id"].is_null());

    let resp = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/canvases/{}", ids[1]),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let c = json_body(resp).await;
    assert_eq!(c["chat_id"], chat_id.to_string());
    assert_eq!(c["chat_title"], "Canvas chat");
    assert_eq!(c["reviewed_seq"], 0);

    let resp = send_json(&app, Method::GET, "/api/v1/designs", Some(&cookie), None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let d = json_body(resp).await;
    assert_eq!(d["designs"][0]["id"], ids[1].to_string());
    assert_eq!(d["designs"][0]["seq"], 2);

    let resp = send_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/designs/{}", ids[1]),
        Some(&cookie),
        Some(json!({ "title": "Renamed" })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["title"], "Renamed");

    let resp = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/designs/{}/versions/2", ids[1]),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["body"], "two");

    let resp = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/designs/{}", ids[1]),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn live_runs_include_chat_surfaces_active_chat_and_coordinator_runs_until_idle() {
    let Some(f) = fixture().await else {
        return;
    };
    let app = f.app();
    let cookie = sign_in(&f).await;

    let resp = send_json(
        &app,
        Method::POST,
        "/api/v1/chats",
        Some(&cookie),
        Some(json!({
            "title": "Sleep blocker chat",
            "message": { "body": "Keep the Mac awake" }
        })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let chat = json_body(resp).await;
    let chat_run_id = chat["current_run_id"].as_str().unwrap().to_owned();
    let chat_run_uuid = Uuid::parse_str(&chat_run_id).unwrap();

    // Simulate the runner actively executing the chat turn.
    sqlx::query("UPDATE runs SET state = 'running', wait_reason = NULL WHERE id = $1")
        .bind(chat_run_uuid)
        .execute(f.pool())
        .await
        .unwrap();

    // Also insert an active space_coordinator run in the same workspace.
    let coord_run_uuid: Uuid = sqlx::query_scalar(
        "INSERT INTO runs (workspace_id, agent_id, mode, state, purpose, resolved_spec, harness, model)
         SELECT workspace_id, agent_id, mode, 'starting', 'space_coordinator', resolved_spec, harness, model
         FROM runs WHERE id = $1
         RETURNING id",
    )
    .bind(chat_run_uuid)
    .fetch_one(f.pool())
    .await
    .unwrap();
    let coord_run_id = coord_run_uuid.to_string();

    // Default GET /api/v1/runs?state=live still hides chat and space_coordinator runs.
    let resp = send_json(
        &app,
        Method::GET,
        "/api/v1/runs?state=live",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        json_body(resp).await["runs"].as_array().unwrap().is_empty(),
        "default runs list hides chat and coordinator runs"
    );

    // RunMonitor / sleep-blocker query includes active chat and space_coordinator runs.
    let resp = send_json(
        &app,
        Method::GET,
        "/api/v1/runs?state=live&include_chat=true",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let ids: Vec<&str> = body["runs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["id"].as_str())
        .collect();
    assert!(
        ids.contains(&chat_run_id.as_str()) && ids.contains(&coord_run_id.as_str()),
        "expected active chat and coordinator runs in live list, got: {ids:?}"
    );

    // Explicit purpose=chat also returns the chat run rather than being masked by hide_chat.
    let resp = send_json(
        &app,
        Method::GET,
        "/api/v1/runs?state=live&purpose=chat",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let purpose_body = json_body(resp).await;
    let purpose_ids: Vec<&str> = purpose_body["runs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["id"].as_str())
        .collect();
    assert_eq!(purpose_ids, vec![chat_run_id.as_str()]);

    // Once both segments finish their turns and settle to idle warm segments waiting on the
    // person's next reply, state=live&include_chat=true omits them so the sleep blocker releases.
    sqlx::query(
        "UPDATE runs SET state = 'waiting', wait_reason = 'human_reply' WHERE id = ANY($1::uuid[])",
    )
    .bind(&[chat_run_uuid, coord_run_uuid][..])
    .execute(f.pool())
    .await
    .unwrap();

    let resp = send_json(
        &app,
        Method::GET,
        "/api/v1/runs?state=live&include_chat=true",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        json_body(resp).await["runs"].as_array().unwrap().is_empty(),
        "idle warm chat segments waiting for human_reply must not keep the live runs list non-empty"
    );
}

async fn enroll_node(pool: &PgPool, ws: Uuid, id: &str, backends: &[&str]) {
    use vesper_db::runner_nodes::{
        MintEnrollmentTokenParams, RedeemEnrollmentParams, mint_enrollment_token,
        redeem_enrollment_token,
    };
    let minted = mint_enrollment_token(
        pool,
        &MintEnrollmentTokenParams {
            workspace_id: ws,
            created_by_user_id: None,
            label: id.into(),
            ttl: Some(std::time::Duration::from_secs(300)),
        },
    )
    .await
    .unwrap();
    redeem_enrollment_token(
        pool,
        &minted.plaintext_token,
        &RedeemEnrollmentParams {
            node_id: id.into(),
            name: format!("{id} name"),
            hostname: format!("{id}.local"),
            os: "macos".into(),
            arch: "aarch64".into(),
            backends: backends.iter().map(|b| (*b).to_owned()).collect(),
            capabilities: vec![],
            slot_limit: 4,
            power_state: "ac".into(),
            ac_only: false,
            tailscale_addrs: vec![],
            disk_stats: json!({}),
            sandbox_kind: "unknown".into(),
            resource_stats: serde_json::json!({}),
            version: "0.1.0".into(),
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn execution_backends_follow_space_defaults_overrides_and_lock() {
    let Some(f) = fixture().await else {
        return;
    };
    let app = f.app();
    let cookie = sign_in(&f).await;
    let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces LIMIT 1")
        .fetch_one(f.pool())
        .await
        .unwrap();
    enroll_node(f.pool(), ws, "mac-host", &["host"]).await;
    enroll_node(f.pool(), ws, "vm-node", &["microvm"]).await;

    // Only host-class nodes are listed.
    let resp = send_json(
        &app,
        Method::GET,
        "/api/v1/execution/host-nodes",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let nodes = json_body(resp).await;
    let ids: Vec<&str> = nodes["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["id"].as_str())
        .collect();
    assert_eq!(ids, vec!["mac-host"]);

    // A Space defaults to microVM; a microVM node can't be its machine.
    let resp = send_json(
        &app,
        Method::POST,
        "/api/v1/chat-spaces",
        Some(&cookie),
        Some(json!({"name": "Host work", "host_node_id": "vm-node"})),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let resp = send_json(
        &app,
        Method::POST,
        "/api/v1/chat-spaces",
        Some(&cookie),
        Some(json!({"name": "Host work"})),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let space = json_body(resp).await;
    assert_eq!(space["default_backend"], "microvm");
    assert_eq!(space["host_locked"], false);
    assert_eq!(space["host_approval_mode"], "prompt");
    let space_id = space["id"].as_str().unwrap().to_owned();

    let resp = send_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/chat-spaces/{space_id}"),
        Some(&cookie),
        Some(json!({"default_backend": "host", "host_node_id": "mac-host"})),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let space = json_body(resp).await;
    assert_eq!(space["default_backend"], "host");
    assert_eq!(space["host_node_id"], "mac-host");

    // A new chat's first message is the person's own, so it runs on host.
    let resp = send_json(
        &app,
        Method::POST,
        "/api/v1/chats",
        Some(&cookie),
        Some(json!({"title": "On my Mac", "space_id": space_id, "message": {"body": "hi"}})),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let chat = json_body(resp).await;
    assert_eq!(chat["execution_backend"], "host");
    assert!(chat.get("backend_override").is_none());
    let chat_id = chat["id"].as_str().unwrap().to_owned();
    let run_id: Uuid =
        sqlx::query_scalar("SELECT current_run_id FROM chat_sessions WHERE id = $1::uuid")
            .bind(&chat_id)
            .fetch_one(f.pool())
            .await
            .unwrap();
    let iso: String = sqlx::query_scalar(
        "SELECT coalesce(resolved_spec->'harness_options'->>'isolation', '') FROM runs WHERE id = $1",
    )
    .bind(run_id)
    .fetch_one(f.pool())
    .await
    .unwrap();
    assert_eq!(iso, "host");

    let exec_path = format!("/api/v1/chats/{chat_id}/execution");
    let resp = send_json(&app, Method::GET, &exec_path, Some(&cookie), None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let exec = json_body(resp).await;
    assert_eq!(exec["backend"], "host");
    assert_eq!(exec["space_default"], "host");
    assert_eq!(exec["locked"], false);
    assert_eq!(exec["host_node"]["id"], "mac-host");

    // The chat switches itself back to microVM without any approval.
    let resp = send_json(
        &app,
        Method::PUT,
        &exec_path,
        Some(&cookie),
        Some(json!({"backend": "microvm"})),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let exec = json_body(resp).await;
    assert_eq!(exec["backend"], "microvm");
    assert_eq!(exec["override"], "microvm");

    let resp = send_json(
        &app,
        Method::PUT,
        &exec_path,
        Some(&cookie),
        Some(json!({"backend": "sideways"})),
    )
    .await;
    assert!(resp.status().is_client_error());

    // The sandboxed host backend is a third choice, kept as `contained`.
    let resp = send_json(
        &app,
        Method::PUT,
        &exec_path,
        Some(&cookie),
        Some(json!({"backend": "contained"})),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let exec = json_body(resp).await;
    assert_eq!(exec["backend"], "contained");
    assert_eq!(exec["override"], "contained");
    let resp = send_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/chat-spaces/{space_id}"),
        Some(&cookie),
        Some(json!({"default_backend": "contained"})),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["default_backend"], "contained");

    // A locked Space can't default to host, and locking it drops host
    // overrides.
    let resp = send_json(
        &app,
        Method::PUT,
        &exec_path,
        Some(&cookie),
        Some(json!({"backend": "host"})),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = send_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/chat-spaces/{space_id}"),
        Some(&cookie),
        Some(json!({"host_locked": true})),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let resp = send_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/chat-spaces/{space_id}"),
        Some(&cookie),
        Some(json!({"host_locked": true, "default_backend": "microvm"})),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = send_json(&app, Method::GET, &exec_path, Some(&cookie), None).await;
    let exec = json_body(resp).await;
    assert_eq!(exec["backend"], "microvm");
    assert_eq!(exec["locked"], true);
    assert!(exec.get("override").is_none());
    let resp = send_json(
        &app,
        Method::PUT,
        &exec_path,
        Some(&cookie),
        Some(json!({"backend": "host"})),
    )
    .await;
    assert!(resp.status().is_client_error());
    let resp = send_json(
        &app,
        Method::PUT,
        &exec_path,
        Some(&cookie),
        Some(json!({"backend": "contained"})),
    )
    .await;
    assert!(resp.status().is_client_error());
    let resp = send_json(
        &app,
        Method::PATCH,
        &format!("/api/v1/chat-spaces/{space_id}"),
        Some(&cookie),
        Some(json!({"default_backend": "contained"})),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Nothing waits for a host machine, and there are no proposals yet.
    let resp = send_json(
        &app,
        Method::POST,
        &format!("{exec_path}/run-in-microvm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let resp = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/chats/{chat_id}/execution-proposals"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["proposals"], json!([]));
}
