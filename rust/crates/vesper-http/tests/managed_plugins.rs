//! Integration tests for Wave 2A managed MCP plugins:
//! - `server_stdio` CRUD, probe, logs, stop, restart, and `ConnectorCallProvider`
//! - `connector_proposals` install & update approval with SHA-256 verification,
//!   bundle version listing, and rollback
//! - `/api/v1/desktop-plugins/ws` & `/api/v1/desktop-plugins/hosts` presence and
//!   reverse-RPC probe/call round-trip

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as ClientMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt as _;
use uuid::Uuid;
use vesper_comms::connectors::{
    DesktopClientFrame, DesktopServerFrame, LaunchSpec, compute_bundle_sha256,
};
use vesper_core::blob;
use vesper_db::testdb::{self, TestDb};
use vesper_http::{AppState, router, session};
use vesper_realtime::hub::Hub;

const MOCK_MCP_SERVER_PY: &str = r#"
import json, sys

TOOL_NAME = sys.argv[1] if len(sys.argv) > 1 else "echo"
sys.stderr.write(f"mock-mcp-server started tool={TOOL_NAME}\n")
sys.stderr.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method", "")
    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "mock-mcp", "version": "1.0.0"},
            },
        }
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "tools": [
                    {
                        "name": TOOL_NAME,
                        "description": f"Mock tool {TOOL_NAME}",
                        "inputSchema": {"type": "object", "properties": {"msg": {"type": "string"}}},
                        "annotations": {"readOnlyHint": True},
                    }
                ]
            },
        }
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "tools/call":
        params = msg.get("params", {})
        args = params.get("arguments", {})
        resp = {
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "content": [{"type": "text", "text": f"{TOOL_NAME}:{args.get('msg', '')}"}],
                "isError": False,
            },
        }
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif mid is not None:
        resp = {"jsonrpc": "2.0", "id": mid, "result": {}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
"#;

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
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    (status, val)
}

#[tokio::test]
async fn server_stdio_crud_probe_logs_stop_restart() {
    let Some(f) = fixture().await else {
        return;
    };
    let script_dir = tempfile::tempdir().unwrap();
    let script_path = script_dir.path().join("mock_mcp.py");
    std::fs::write(&script_path, MOCK_MCP_SERVER_PY).unwrap();
    let script_str = script_path.to_string_lossy().into_owned();

    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    // 1. Probe server_stdio connector
    let (st, probed) = call(
        &app,
        Method::POST,
        "/api/v1/connectors/probe",
        &cookie,
        Some(json!({
            "kind": "server_stdio",
            "source_type": "local_binary",
            "launch_spec": {
                "command": "python3",
                "args": [&script_str, "ping"]
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "probe failed: {probed}");
    assert_eq!(probed["reachable"], json!(true));
    assert_eq!(probed["tools"], json!(1));

    // 2. Create server_stdio connector
    let (st, created) = call(
        &app,
        Method::POST,
        "/api/v1/connectors",
        &cookie,
        Some(json!({
            "name": "Local Mock MCP",
            "kind": "server_stdio",
            "source_type": "local_binary",
            "launch_spec": {
                "command": "python3",
                "args": [&script_str, "ping"]
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "create failed: {created}");
    let conn = &created["connector"];
    let conn_id = conn["id"].as_str().unwrap().to_owned();
    assert_eq!(conn["kind"], json!("server_stdio"));
    assert_eq!(conn["source_type"], json!("local_binary"));
    assert_eq!(conn["host_online"], json!(true));
    assert_eq!(conn["tools"][0]["name"], json!("ping"));

    // 3. List connectors includes new fields
    let (st, listed) = call(&app, Method::GET, "/api/v1/connectors", &cookie, None).await;
    assert_eq!(st, StatusCode::OK);
    let items = listed["connectors"].as_array().unwrap();
    let found = items.iter().find(|c| c["id"] == conn["id"]).unwrap();
    assert_eq!(found["kind"], json!("server_stdio"));
    assert_eq!(found["space_ids"], json!([]));

    // 4. Update connector launch_spec and space_ids
    let space_id = Uuid::now_v7();
    let rev = found["revision"].as_i64().unwrap();
    let (st, updated) = call(
        &app,
        Method::PATCH,
        &format!("/api/v1/connectors/{conn_id}"),
        &cookie,
        Some(json!({
            "revision": rev,
            "name": "Local Mock MCP v2",
            "space_ids": [space_id.to_string()],
            "launch_spec": {
                "command": "python3",
                "args": [&script_str, "ping"]
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "update failed: {updated}");
    assert_eq!(updated["name"], json!("Local Mock MCP v2"));
    assert_eq!(updated["space_ids"], json!([space_id.to_string()]));
    assert_eq!(updated["revision"], json!(rev + 1));

    // 5. Invoke tool through wired ConnectorCallProvider
    let caller = f
        .state
        .mcp_deps
        .connector_caller
        .as_ref()
        .expect("connector_caller wired");
    let runner_conn: vesper_runner::store::models::Connector =
        sqlx::query_as("SELECT * FROM connectors WHERE id = $1")
            .bind(Uuid::parse_str(&conn_id).unwrap())
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    let call_res = caller
        .call_connector_tool(&runner_conn, "ping", json!({"msg": "hello"}))
        .await
        .expect("connector tool call");
    assert_eq!(call_res["content"][0]["text"], json!("ping:hello"));

    // 6. Fetch logs (stderr line written on startup)
    let (st, logs) = call(
        &app,
        Method::GET,
        &format!("/api/v1/connectors/{conn_id}/logs"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "logs failed: {logs}");
    assert_eq!(logs["runtime_state"], json!("running"));
    assert_eq!(logs["host_online"], json!(true));
    assert!(logs["pid"].as_u64().is_some());
    assert!(
        !logs["lines"].as_array().unwrap().is_empty(),
        "expected stderr logs: {logs}"
    );

    // 7. Stop connector
    let (st, stopped) = call(
        &app,
        Method::POST,
        &format!("/api/v1/connectors/{conn_id}/stop"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "stop failed: {stopped}");
    assert_eq!(stopped["runtime_state"], json!("stopped"));
    assert_eq!(stopped["connector"]["runtime_state"], json!("stopped"));

    // 8. Restart connector
    let (st, restarted) = call(
        &app,
        Method::POST,
        &format!("/api/v1/connectors/{conn_id}/restart"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "restart failed: {restarted}");
    assert_eq!(restarted["runtime_state"], json!("running"));
    assert_eq!(restarted["connector"]["runtime_state"], json!("running"));

    // Cleanup spawned process
    let _ = call(
        &app,
        Method::POST,
        &format!("/api/v1/connectors/{conn_id}/stop"),
        &cookie,
        None,
    )
    .await;
}

#[tokio::test]
async fn connector_proposal_approve_sha256_versions_and_rollback() {
    let Some(f) = fixture().await else {
        return;
    };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    let me = vesper_db::identity::get_local_user(&f.db.pool)
        .await
        .unwrap()
        .unwrap();
    let mut msg = vesper_runner::runs::chat::ChatMessageInput::default();
    msg.body = "propose a plugin".to_owned();
    let chat = f
        .state
        .runs
        .start_chat(
            me.workspace_id,
            me.id,
            vesper_runner::runs::chat::ChatInput {
                message: Some(msg),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let run_id = chat.current_run_id.unwrap();

    // Build v1 bundle
    let spec_v1 = LaunchSpec {
        command: "python3".to_owned(),
        args: vec!["server.py".to_owned(), "v1_tool".to_owned()],
        ..LaunchSpec::default()
    };
    let files_v1 = BTreeMap::from([("server.py".to_owned(), MOCK_MCP_SERVER_PY.to_owned())]);
    let sha_v1 = compute_bundle_sha256(&spec_v1, &files_v1);

    let prop1_id: Uuid = sqlx::query_scalar(
        "INSERT INTO connector_proposals (
            chat_id, run_id, name, url, auth_kind, reason, state,
            kind, source_type, launch_spec, proposal_kind,
            bundle_files, bundle_sha256, requested_capabilities, diff_summary
         )
         VALUES ($1, $2, 'Scripted Plugin', '', 'none', 'Need local tool', 'pending',
                 'server_stdio', 'scripted_bundle', $3, 'install',
                 $4, $5, '[\"stdio\"]'::jsonb, 'Initial install')
         RETURNING id",
    )
    .bind(chat.id)
    .bind(run_id)
    .bind(serde_json::to_value(&spec_v1).unwrap())
    .bind(serde_json::to_value(&files_v1).unwrap())
    .bind(&sha_v1)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();

    // 1. List proposals returns new fields
    let (st, props) = call(
        &app,
        Method::GET,
        &format!("/api/v1/chats/{}/connector-proposals", chat.id),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let p0 = &props["proposals"][0];
    assert_eq!(p0["id"], json!(prop1_id.to_string()));
    assert_eq!(p0["kind"], json!("server_stdio"));
    assert_eq!(p0["source_type"], json!("scripted_bundle"));
    assert_eq!(p0["proposal_kind"], json!("install"));
    assert_eq!(p0["bundle_sha256"], json!(sha_v1));
    assert_eq!(p0["diff_summary"], json!("Initial install"));

    // 2. Approve with mismatched SHA-256 rejects with 409
    let (st, err) = call(
        &app,
        Method::POST,
        &format!("/api/v1/connector-proposals/{prop1_id}/approve"),
        &cookie,
        Some(json!({ "expected_sha256": "deadbeef" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "expected 409 mismatch: {err}");

    // 3. Approve install proposal with matching SHA-256
    let (st, approved1) = call(
        &app,
        Method::POST,
        &format!("/api/v1/connector-proposals/{prop1_id}/approve"),
        &cookie,
        Some(json!({ "expected_sha256": sha_v1 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "approve install failed: {approved1}");
    let conn_id = approved1["connector"]["id"].as_str().unwrap().to_owned();
    assert_eq!(approved1["connector"]["bundle_version"], json!(1));
    assert_eq!(approved1["connector"]["bundle_sha256"], json!(sha_v1));
    assert_eq!(approved1["connector"]["tools"][0]["name"], json!("v1_tool"));

    // 4. Insert and approve an update proposal (v2)
    let spec_v2 = LaunchSpec {
        command: "python3".to_owned(),
        args: vec!["server.py".to_owned(), "v2_tool".to_owned()],
        ..LaunchSpec::default()
    };
    let files_v2 = BTreeMap::from([(
        "server.py".to_owned(),
        format!("{MOCK_MCP_SERVER_PY}\n# v2\n"),
    )]);
    let sha_v2 = compute_bundle_sha256(&spec_v2, &files_v2);

    let prop2_id: Uuid = sqlx::query_scalar(
        "INSERT INTO connector_proposals (
            chat_id, run_id, name, url, auth_kind, reason, state,
            kind, source_type, launch_spec, proposal_kind, target_connector_id,
            bundle_files, bundle_sha256, requested_capabilities, diff_summary
         )
         VALUES ($1, $2, 'Scripted Plugin', '', 'none', 'Upgrade to v2', 'pending',
                 'server_stdio', 'scripted_bundle', $3, 'update', $4,
                 $5, $6, '[\"stdio\"]'::jsonb, 'Updated server.py')
         RETURNING id",
    )
    .bind(chat.id)
    .bind(run_id)
    .bind(serde_json::to_value(&spec_v2).unwrap())
    .bind(Uuid::parse_str(&conn_id).unwrap())
    .bind(serde_json::to_value(&files_v2).unwrap())
    .bind(&sha_v2)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();

    // Approve update with empty body (verifies empty body works too!)
    let (st, approved2) = call(
        &app,
        Method::POST,
        &format!("/api/v1/connector-proposals/{prop2_id}/approve"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "approve update failed: {approved2}");
    assert_eq!(approved2["connector"]["bundle_version"], json!(2));
    assert_eq!(approved2["connector"]["bundle_sha256"], json!(sha_v2));
    assert_eq!(approved2["connector"]["tools"][0]["name"], json!("v2_tool"));

    // 5. List versions
    let (st, versions) = call(
        &app,
        Method::GET,
        &format!("/api/v1/connectors/{conn_id}/versions"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "list versions failed: {versions}");
    let vlist = versions["versions"].as_array().unwrap();
    assert_eq!(vlist.len(), 2);
    assert_eq!(vlist[0]["version"], json!(2));
    assert_eq!(vlist[1]["version"], json!(1));

    // 6. Rollback to v1
    let (st, rolled) = call(
        &app,
        Method::POST,
        &format!("/api/v1/connectors/{conn_id}/rollback"),
        &cookie,
        Some(json!({ "version": 1 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "rollback failed: {rolled}");
    assert_eq!(rolled["bundle_version"], json!(1));
    assert_eq!(rolled["bundle_sha256"], json!(sha_v1));
    assert_eq!(rolled["tools"][0]["name"], json!("v1_tool"));

    // Cleanup
    let _ = call(
        &app,
        Method::POST,
        &format!("/api/v1/connectors/{conn_id}/stop"),
        &cookie,
        None,
    )
    .await;
}

#[tokio::test]
async fn desktop_plugins_ws_presence_and_reverse_rpc() {
    let Some(f) = fixture().await else {
        return;
    };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;

    // Spawn real TCP listener for WebSocket upgrade
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app_for_server = app.clone();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app_for_server).await;
    });

    // 1. Initially no desktop hosts connected
    let (st, hosts_empty) = call(
        &app,
        Method::GET,
        "/api/v1/desktop-plugins/hosts",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hosts_empty["hosts"], json!([]));

    // 2. Connect WS with session cookie
    let ws_url = format!("ws://{addr}/api/v1/desktop-plugins/ws");
    let mut ws_req = ws_url.into_client_request().unwrap();
    ws_req
        .headers_mut()
        .insert(header::COOKIE, cookie.parse().unwrap());
    let (mut ws, _) = connect_async(ws_req).await.expect("ws connect");

    // Expect Welcome frame
    let welcome_raw = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .expect("welcome timeout")
        .expect("ws stream")
        .expect("ws msg");
    let ClientMsg::Text(welcome_text) = welcome_raw else {
        panic!("expected text welcome, got {welcome_raw:?}");
    };
    let welcome: DesktopServerFrame = serde_json::from_str(welcome_text.as_str()).unwrap();
    assert!(matches!(welcome, DesktopServerFrame::Welcome { .. }));

    // 3. Send Hello
    let hello = DesktopClientFrame::Hello {
        device_id: "mac-test-1".to_owned(),
        host_name: "Liam's MacBook".to_owned(),
        platform: "macos".to_owned(),
        worktree_paths: HashMap::from([("vesper".to_owned(), "/Users/liam/vesper".to_owned())]),
        plugin_states: Vec::new(),
    };
    ws.send(ClientMsg::Text(
        serde_json::to_string(&hello).unwrap().into(),
    ))
    .await
    .unwrap();

    // Poll until host shows up in GET /api/v1/desktop-plugins/hosts
    let mut seen = false;
    for _ in 0..30 {
        let (st, hosts) = call(
            &app,
            Method::GET,
            "/api/v1/desktop-plugins/hosts",
            &cookie,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if let Some(arr) = hosts["hosts"].as_array()
            && arr.len() == 1
            && arr[0]["device_id"] == json!("mac-test-1")
        {
            assert_eq!(arr[0]["host_name"], json!("Liam's MacBook"));
            assert_eq!(arr[0]["online"], json!(true));
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        seen,
        "desktop host did not appear in /desktop-plugins/hosts"
    );

    // 4. Spawn desktop WS responder for probe + call_tool reverse RPCs
    let responder = tokio::spawn(async move {
        let mut handled = 0;
        while let Some(Ok(msg)) = ws.next().await {
            if let ClientMsg::Text(txt) = msg
                && let Ok(DesktopServerFrame::RpcRequest {
                    request_id,
                    method,
                    payload,
                }) = serde_json::from_str::<DesktopServerFrame>(txt.as_str())
            {
                let resp = match method.as_str() {
                    "plugin.probe" => DesktopClientFrame::RpcResponse {
                        request_id,
                        ok: true,
                        result: Some(json!({
                            "tools": [{
                                "name": "xcode_build",
                                "description": "Build Xcode scheme",
                                "annotations": { "readOnlyHint": true }
                            }]
                        })),
                        error: None,
                    },
                    "plugin.call_tool" => {
                        let scheme = payload["arguments"]["scheme"].as_str().unwrap_or("");
                        DesktopClientFrame::RpcResponse {
                            request_id,
                            ok: true,
                            result: Some(json!({
                                "content": [{ "type": "text", "text": format!("built:{scheme}") }],
                                "isError": false
                            })),
                            error: None,
                        }
                    }
                    other => DesktopClientFrame::RpcResponse {
                        request_id,
                        ok: false,
                        result: None,
                        error: Some(format!("unexpected method {other}")),
                    },
                };
                ws.send(ClientMsg::Text(
                    serde_json::to_string(&resp).unwrap().into(),
                ))
                .await
                .unwrap();
                handled += 1;
                if handled >= 3 {
                    // 1 probe + 1 create (probes) + 1 call_tool
                    break;
                }
            }
        }
        let _ = ws.close(None).await;
    });

    // 5. Reverse RPC probe via HTTP
    let (st, probed) = call(
        &app,
        Method::POST,
        "/api/v1/connectors/probe",
        &cookie,
        Some(json!({
            "kind": "desktop_stdio",
            "source_type": "local_binary",
            "host_device_id": "mac-test-1",
            "launch_spec": { "command": "/usr/bin/true" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "desktop probe failed: {probed}");
    assert_eq!(probed["reachable"], json!(true));
    assert_eq!(probed["tools"], json!(1));

    // 6. Create desktop_stdio connector & invoke tool via ConnectorCallProvider
    let (st, created) = call(
        &app,
        Method::POST,
        "/api/v1/connectors",
        &cookie,
        Some(json!({
            "name": "Xcode MCP",
            "kind": "desktop_stdio",
            "source_type": "local_binary",
            "host_device_id": "mac-test-1",
            "launch_spec": { "command": "/usr/bin/true" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "desktop create failed: {created}");
    let conn_id = Uuid::parse_str(created["connector"]["id"].as_str().unwrap()).unwrap();
    assert_eq!(created["connector"]["host_online"], json!(true));
    assert_eq!(created["connector"]["host_name"], json!("Liam's MacBook"));

    let caller = f
        .state
        .mcp_deps
        .connector_caller
        .as_ref()
        .expect("connector_caller wired");
    let runner_conn: vesper_runner::store::models::Connector =
        sqlx::query_as("SELECT * FROM connectors WHERE id = $1")
            .bind(conn_id)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    let call_res = caller
        .call_connector_tool(&runner_conn, "xcode_build", json!({"scheme": "Vesper"}))
        .await
        .expect("desktop call_tool");
    assert_eq!(call_res["content"][0]["text"], json!("built:Vesper"));

    responder.await.unwrap();

    // 7. After WS closes, host is unregistered
    let mut gone = false;
    for _ in 0..30 {
        let (st, hosts) = call(
            &app,
            Method::GET,
            "/api/v1/desktop-plugins/hosts",
            &cookie,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if hosts["hosts"].as_array().is_some_and(Vec::is_empty) {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(gone, "desktop host was not unregistered on disconnect");

    server_task.abort();
}

/// Connects a fake desktop host over the real WebSocket, says Hello, and waits
/// until the server lists it as online.
async fn connect_desktop_host(
    app: &Router,
    cookie: &str,
    device_id: &str,
) -> (
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app_for_server = app.clone();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app_for_server).await;
    });

    let mut ws_req = format!("ws://{addr}/api/v1/desktop-plugins/ws")
        .into_client_request()
        .unwrap();
    ws_req
        .headers_mut()
        .insert(header::COOKIE, cookie.parse().unwrap());
    let (mut ws, _) = connect_async(ws_req).await.expect("ws connect");
    let welcome = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .expect("welcome timeout");
    assert!(matches!(welcome, Some(Ok(ClientMsg::Text(_)))));

    let hello = DesktopClientFrame::Hello {
        device_id: device_id.to_owned(),
        host_name: "Test Mac".to_owned(),
        platform: "macos".to_owned(),
        worktree_paths: HashMap::new(),
        plugin_states: Vec::new(),
    };
    ws.send(ClientMsg::Text(
        serde_json::to_string(&hello).unwrap().into(),
    ))
    .await
    .unwrap();

    for _ in 0..50 {
        let (_, hosts) = call(
            app,
            Method::GET,
            "/api/v1/desktop-plugins/hosts",
            cookie,
            None,
        )
        .await;
        if hosts["hosts"]
            .as_array()
            .is_some_and(|hosts| hosts.iter().any(|h| h["device_id"] == json!(device_id)))
        {
            return (ws, server_task);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("desktop host {device_id} never came online");
}

/// A scripted desktop bundle launches from its bundle directory on the Mac. The
/// health probe must name the saved connector (so the Mac reuses its process and
/// keeps the bundle where later launches look), and every RPC that can launch the
/// plugin must carry the bundle, for a Mac that relaunched or never received it.
#[tokio::test]
async fn desktop_scripted_bundle_rpcs_carry_connector_and_bundle() {
    let Some(f) = fixture().await else {
        return;
    };
    let app = router(f.state.clone());
    let cookie = sign_in(&app, &f).await;
    let (mut ws, server_task) = connect_desktop_host(&app, &cookie, "mac-bundle-1").await;

    let seen: Arc<std::sync::Mutex<Vec<(String, Value)>>> = Arc::default();
    let seen_bg = Arc::clone(&seen);
    let responder = tokio::spawn(async move {
        while let Some(Ok(msg)) = ws.next().await {
            let ClientMsg::Text(txt) = msg else {
                continue;
            };
            let Ok(DesktopServerFrame::RpcRequest {
                request_id,
                method,
                payload,
            }) = serde_json::from_str::<DesktopServerFrame>(txt.as_str())
            else {
                continue;
            };
            let result = match method.as_str() {
                "plugin.call_tool" => {
                    json!({ "content": [{ "type": "text", "text": "pong" }], "isError": false })
                }
                "plugin.restart" => json!({ "state": "running" }),
                _ => {
                    json!({ "tools": [{ "name": "ping", "annotations": { "readOnlyHint": true } }] })
                }
            };
            seen_bg.lock().unwrap().push((method, payload));
            let resp = DesktopClientFrame::RpcResponse {
                request_id,
                ok: true,
                result: Some(result),
                error: None,
            };
            ws.send(ClientMsg::Text(
                serde_json::to_string(&resp).unwrap().into(),
            ))
            .await
            .unwrap();
        }
    });
    let last_payload = |method: &str| -> Value {
        seen.lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(m, _)| m == method)
            .map(|(_, p)| p.clone())
            .unwrap_or_else(|| panic!("desktop host never received {method}"))
    };

    let me = vesper_db::identity::get_local_user(&f.db.pool)
        .await
        .unwrap()
        .unwrap();
    let mut msg = vesper_runner::runs::chat::ChatMessageInput::default();
    msg.body = "install a desktop plugin".to_owned();
    let chat = f
        .state
        .runs
        .start_chat(
            me.workspace_id,
            me.id,
            vesper_runner::runs::chat::ChatInput {
                message: Some(msg),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let spec = LaunchSpec {
        command: "/bin/sh".to_owned(),
        args: vec!["server.sh".to_owned()],
        ..LaunchSpec::default()
    };
    let files = BTreeMap::from([("server.sh".to_owned(), "exec cat\n".to_owned())]);
    let sha = compute_bundle_sha256(&spec, &files);
    let proposal_id: Uuid = sqlx::query_scalar(
        "INSERT INTO connector_proposals (
            chat_id, run_id, name, url, auth_kind, reason, state,
            kind, source_type, launch_spec, proposal_kind,
            bundle_files, bundle_sha256, requested_capabilities, diff_summary
         )
         VALUES ($1, $2, 'Bundle Plugin', '', 'none', 'Need a local tool', 'pending',
                 'desktop_stdio', 'scripted_bundle', $3, 'install',
                 $4, $5, '[\"stdio\"]'::jsonb, 'Initial install')
         RETURNING id",
    )
    .bind(chat.id)
    .bind(chat.current_run_id.unwrap())
    .bind(serde_json::to_value(&spec).unwrap())
    .bind(serde_json::to_value(&files).unwrap())
    .bind(&sha)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();

    // Approving deploys the bundle, then health-checks the saved connector.
    let (st, approved) = call(
        &app,
        Method::POST,
        &format!("/api/v1/connector-proposals/{proposal_id}/approve"),
        &cookie,
        Some(json!({ "expected_sha256": sha })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "approve failed: {approved}");
    let conn_id = Uuid::parse_str(approved["connector"]["id"].as_str().unwrap()).unwrap();
    let slug = approved["connector"]["slug"].as_str().unwrap().to_owned();
    assert_eq!(approved["connector"]["tools"][0]["name"], json!("ping"));
    let bundle_files = serde_json::to_value(&files).unwrap();

    let probe = last_payload("plugin.probe");
    assert_eq!(probe["connector_id"], json!(conn_id.to_string()));
    assert_eq!(probe["slug"], json!(slug));
    assert_eq!(probe["bundle_sha256"], json!(sha));
    assert_eq!(probe["bundle_files"], bundle_files);

    let runner_conn: vesper_runner::store::models::Connector =
        sqlx::query_as("SELECT * FROM connectors WHERE id = $1")
            .bind(conn_id)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    let called = f
        .state
        .mcp_deps
        .connector_caller
        .as_ref()
        .expect("connector_caller wired")
        .call_connector_tool(&runner_conn, "ping", json!({}))
        .await
        .expect("desktop call_tool");
    assert_eq!(called["content"][0]["text"], json!("pong"));
    let call_tool = last_payload("plugin.call_tool");
    assert_eq!(call_tool["connector_id"], json!(conn_id.to_string()));
    assert_eq!(call_tool["bundle_sha256"], json!(sha));
    assert_eq!(call_tool["bundle_files"], bundle_files);

    let (st, restarted) = call(
        &app,
        Method::POST,
        &format!("/api/v1/connectors/{conn_id}/restart"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "restart failed: {restarted}");
    let restart = last_payload("plugin.restart");
    assert_eq!(restart["connector_id"], json!(conn_id.to_string()));
    assert_eq!(restart["bundle_sha256"], json!(sha));
    assert_eq!(restart["bundle_files"], bundle_files);

    responder.abort();
    server_task.abort();
}
