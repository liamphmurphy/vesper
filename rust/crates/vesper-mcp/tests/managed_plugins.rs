//! DB-backed integration tests for Wave 2B managed MCP plugins:
//! - `propose_connector` with `server_stdio` and `desktop_stdio` launch specs
//! - `propose_mcp_service` for initial install, update diff, and SHA-256 pinning
//! - `list_connectors` with `kind`, `runtime_state`, `host_online`, `desktop_hosts`, and Space scoping
//! - `handle_connector_mcp` immediate offline fallback when `desktop_stdio` host is offline.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, Request, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;
use vesper_comms::connectors::{LaunchSpec, compute_bundle_sha256};
use vesper_db::testdb::{self, TestDb};
use vesper_mcp::{Deps, ToolContext, ToolRegistry, router};
use vesper_realtime::hub::Hub;
use vesper_runner::agents::store::Agent;
use vesper_runner::agents::tokens::{Caller, TOKEN_KIND_RUN, issue_token};
use vesper_runner::runs::Service as RunsService;

struct Harness {
    _db: TestDb,
    pool: PgPool,
    deps: Deps,
    reg: ToolRegistry,
    ws: Uuid,
    user: Uuid,
    agent: Agent,
    persona: Uuid,
    space: Uuid,
    other_space: Uuid,
    chat_id: Uuid,
    run_id: Uuid,
    token: String,
}

impl Harness {
    async fn new() -> Option<Self> {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return None,
            Err(e) => panic!("testdb::new failed: {e}"),
        };
        let pool = db.pool.clone();

        let ws: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (name, slug) \
             VALUES ('Managed Plugins Test', 'mp-test-' || gen_random_uuid()::text) \
             RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();

        let user: Uuid = sqlx::query_scalar(
            "INSERT INTO users (workspace_id, name, email, initials, password_hash) \
             VALUES ($1, 'Alice', 'alice@example.com', 'AL', 'x') \
             RETURNING id",
        )
        .bind(ws)
        .fetch_one(&pool)
        .await
        .unwrap();

        let agent: Agent = sqlx::query_as(
            "INSERT INTO agents (workspace_id, name, handle, kind) \
             VALUES ($1, 'Assistant', 'assistant', 'assistant') \
             RETURNING id, workspace_id, name, handle, color_index, role, specialty, model, \
                       status, max_concurrency, created_at, updated_at, \
                       current_definition_version_id, kind, archived_at",
        )
        .bind(ws)
        .fetch_one(&pool)
        .await
        .unwrap();

        let persona: Uuid = sqlx::query_scalar(
            "INSERT INTO personas (workspace_id, user_id, name, can_create_connectors) \
             VALUES ($1, $2, 'Scout', true) \
             RETURNING id",
        )
        .bind(ws)
        .bind(user)
        .fetch_one(&pool)
        .await
        .unwrap();

        let space: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_spaces (workspace_id, user_id, name, description, color, space_memory) \
             VALUES ($1, $2, 'Engineering', 'Code and design', 'blue', true) \
             RETURNING id",
        )
        .bind(ws)
        .bind(user)
        .fetch_one(&pool)
        .await
        .unwrap();

        let other_space: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_spaces (workspace_id, user_id, name, description, color, space_memory) \
             VALUES ($1, $2, 'Personal', 'Other space', 'green', true) \
             RETURNING id",
        )
        .bind(ws)
        .bind(user)
        .fetch_one(&pool)
        .await
        .unwrap();

        let run_id: Uuid = sqlx::query_scalar(
            "INSERT INTO runs (workspace_id, agent_id, mode, state, purpose, harness, model, resolved_spec) \
             VALUES ($1, $2, 'managed', 'running', 'chat', 'claude', 'sonnet', '{}'::jsonb) \
             RETURNING id",
        )
        .bind(ws)
        .bind(agent.id)
        .fetch_one(&pool)
        .await
        .unwrap();

        let chat_id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions \
             (workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, persona_id, space_id) \
             VALUES ($1, '', $2, $3, 'claude', 'sonnet', $4, 'running', $5, $6) \
             RETURNING id",
        )
        .bind(ws)
        .bind(user)
        .bind(agent.id)
        .bind(run_id)
        .bind(persona)
        .bind(space)
        .fetch_one(&pool)
        .await
        .unwrap();

        let mut conn = pool.acquire().await.unwrap();
        let (token, _) = issue_token(
            &mut conn,
            agent.id,
            TOKEN_KIND_RUN,
            "test-mp-chat",
            Some(run_id),
            None,
            None,
        )
        .await
        .unwrap();
        drop(conn);

        let reg = ToolRegistry::default_phase3a();
        let runs = Arc::new(RunsService::new(pool.clone()));
        let hub = Hub::with_channel(&format!("mcp_mp_test_{}", Uuid::new_v4().simple()));
        let deps = Deps::new(pool.clone(), runs, hub).with_registry(reg.clone());

        Some(Self {
            _db: db,
            pool,
            deps,
            reg,
            ws,
            user,
            agent,
            persona,
            space,
            other_space,
            chat_id,
            run_id,
            token,
        })
    }

    fn caller(&self) -> Caller {
        Caller {
            agent: self.agent.clone(),
            run_id: Some(self.run_id),
            kind: TOKEN_KIND_RUN.to_owned(),
            token_id: Uuid::new_v4(),
        }
    }

    async fn call_tool(
        &self,
        name: &str,
        args: Value,
    ) -> Result<Value, vesper_mcp::error::McpError> {
        let tool = self.reg.get(name).expect("tool registered");
        let ctx = ToolContext {
            deps: self.deps.clone(),
            caller: self.caller(),
            tool_name: name.to_owned(),
        };
        (tool.handler)(ctx, args).await
    }
}

#[tokio::test]
async fn propose_connector_supports_server_stdio_and_desktop_stdio() {
    let Some(h) = Harness::new().await else {
        return;
    };

    // 1. server_stdio via nix_flake
    let server_res = h
        .call_tool(
            "propose_connector",
            json!({
                "name": "Nix Code Index",
                "kind": "server_stdio",
                "source_type": "nix_flake",
                "flake_ref": "github:example/mcp-code-index",
                "args": ["--readonly"],
                "space_ids": [h.space.to_string()],
                "requested_capabilities": ["workspace:read"],
                "reason": "Index repository symbols headlessly."
            }),
        )
        .await
        .expect("server_stdio proposal");
    assert_eq!(server_res["state"], "pending");
    assert_eq!(server_res["kind"], "server_stdio");
    let server_prop_id: Uuid = server_res["proposal_id"].as_str().unwrap().parse().unwrap();

    // 2. desktop_stdio via local_binary
    let desktop_res = h
        .call_tool(
            "propose_connector",
            json!({
                "name": "Xcode Build Bridge",
                "kind": "desktop_stdio",
                "source_type": "local_binary",
                "command": "/usr/local/bin/xcode-mcp",
                "args": ["--stdio"],
                "working_dir": "${WORKTREE_LOCAL_PATH}",
                "idle_timeout_sec": 300,
                "requested_capabilities": ["macos:xcode", "workspace:read"],
                "reason": "Run local Xcode builds on the Mac host."
            }),
        )
        .await
        .expect("desktop_stdio proposal");
    assert_eq!(desktop_res["state"], "pending");
    assert_eq!(desktop_res["kind"], "desktop_stdio");
    let desktop_prop_id: Uuid = desktop_res["proposal_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // Verify stored DB columns.
    let (kind, source_type, url, auth_kind, launch_spec, space_ids, req_caps): (
        String,
        String,
        String,
        String,
        Value,
        Option<Vec<Uuid>>,
        Value,
    ) = sqlx::query_as(
        "SELECT kind, source_type, url, auth_kind, launch_spec, space_ids, requested_capabilities \
         FROM connector_proposals WHERE id = $1",
    )
    .bind(server_prop_id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert_eq!(kind, "server_stdio");
    assert_eq!(source_type, "nix_flake");
    assert_eq!(url, "");
    assert_eq!(auth_kind, "none");
    assert_eq!(launch_spec["flake_ref"], "github:example/mcp-code-index");
    assert_eq!(space_ids, Some(vec![h.space]));
    assert_eq!(req_caps, json!(["workspace:read"]));

    let (d_kind, d_source, d_spec): (String, String, Value) = sqlx::query_as(
        "SELECT kind, source_type, launch_spec FROM connector_proposals WHERE id = $1",
    )
    .bind(desktop_prop_id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert_eq!(d_kind, "desktop_stdio");
    assert_eq!(d_source, "local_binary");
    assert_eq!(d_spec["command"], "/usr/local/bin/xcode-mcp");
    assert_eq!(d_spec["idle_timeout_sec"], 300);

    // Invalid spec (nix_flake without flake_ref) is rejected.
    let err = h
        .call_tool(
            "propose_connector",
            json!({
                "name": "Bad Flake",
                "kind": "server_stdio",
                "source_type": "nix_flake"
            }),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("flake_ref"),
        "unexpected err: {err}"
    );
}

#[tokio::test]
async fn propose_mcp_service_install_update_diff_and_sha256() {
    let Some(h) = Harness::new().await else {
        return;
    };

    // 1. Initial install proposal.
    let mut files_v1 = BTreeMap::new();
    files_v1.insert(
        "server.ts".to_owned(),
        "console.log('v1');\nexport const version = 1;\n".to_owned(),
    );
    files_v1.insert(
        "package.json".to_owned(),
        "{\"name\":\"svc\",\"version\":\"1.0.0\"}\n".to_owned(),
    );
    let spec_v1 = LaunchSpec {
        command: "node".to_owned(),
        args: vec!["server.ts".to_owned()],
        requested_capabilities: vec!["workspace:read".to_owned()],
        ..LaunchSpec::default()
    };
    let expected_sha_v1 = compute_bundle_sha256(&spec_v1, &files_v1);

    let install_res = h
        .call_tool(
            "propose_mcp_service",
            json!({
                "name": "Repo Helper",
                "target": "server",
                "command": "node",
                "args": ["server.ts"],
                "files": files_v1,
                "requested_capabilities": ["workspace:read"],
                "space_ids": [h.space.to_string()],
                "reason": "Provide custom repo checks."
            }),
        )
        .await
        .expect("install proposal");
    assert_eq!(install_res["state"], "pending");
    assert_eq!(install_res["proposal_kind"], "install");
    assert_eq!(install_res["target"], "server");
    assert_eq!(install_res["bundle_sha256"], expected_sha_v1);
    assert_eq!(install_res["diff_summary_bytes"], 0);

    // 2. Seed an existing connector + v1 bundle, then propose a version update.
    let conn_id: Uuid = sqlx::query_scalar(
        "INSERT INTO connectors \
         (workspace_id, user_id, name, slug, url, auth_kind, status, kind, source_type, bundle_version, bundle_sha256) \
         VALUES ($1, $2, 'Repo Helper', 'repo-helper', '', 'none', 'connected', 'server_stdio', 'scripted_bundle', 1, $3) \
         RETURNING id",
    )
    .bind(h.ws)
    .bind(h.user)
    .bind(&expected_sha_v1)
    .fetch_one(&h.pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO connector_bundles (connector_id, version, sha256, source_type, launch_spec, files) \
         VALUES ($1, 1, $2, 'scripted_bundle', $3, $4)",
    )
    .bind(conn_id)
    .bind(&expected_sha_v1)
    .bind(serde_json::to_value(&spec_v1).unwrap())
    .bind(serde_json::to_value(&files_v1).unwrap())
    .execute(&h.pool)
    .await
    .unwrap();

    let mut files_v2 = files_v1.clone();
    files_v2.insert(
        "server.ts".to_owned(),
        "console.log('v2');\nexport const version = 2;\n".to_owned(),
    );
    let expected_sha_v2 = compute_bundle_sha256(&spec_v1, &files_v2);

    let update_res = h
        .call_tool(
            "propose_mcp_service",
            json!({
                "name": "Repo Helper",
                "target": "desktop",
                "command": "node",
                "args": ["server.ts"],
                "files": files_v2,
                "requested_capabilities": ["workspace:read", "macos:screen-capture"],
                "update_connector_id": conn_id.to_string(),
                "reason": "Upgrade helper to v2."
            }),
        )
        .await
        .expect("update proposal");
    assert_eq!(update_res["state"], "pending");
    assert_eq!(update_res["proposal_kind"], "update");
    assert_eq!(update_res["target"], "desktop");
    assert_eq!(update_res["bundle_sha256"], expected_sha_v2);
    assert!(update_res["diff_summary_bytes"].as_u64().unwrap() > 0);

    let update_prop_id: Uuid = update_res["id"].as_str().unwrap().parse().unwrap();
    let (p_kind, target_cid, diff_summary, sha): (String, Option<Uuid>, String, String) =
        sqlx::query_as(
            "SELECT proposal_kind, target_connector_id, diff_summary, bundle_sha256 \
             FROM connector_proposals WHERE id = $1",
        )
        .bind(update_prop_id)
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(p_kind, "update");
    assert_eq!(target_cid, Some(conn_id));
    assert_eq!(sha, expected_sha_v2);
    assert!(diff_summary.contains("-console.log('v1');"));
    assert!(diff_summary.contains("+console.log('v2');"));

    // 3. Path traversal in files is rejected.
    let err = h
        .call_tool(
            "propose_mcp_service",
            json!({
                "name": "Evil",
                "target": "server",
                "command": "node",
                "files": { "../escape.js": "bad" }
            }),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("invalid relative path"),
        "unexpected err: {err}"
    );
}

#[tokio::test]
async fn list_connectors_returns_runtime_status_desktop_hosts_and_space_scoping() {
    let Some(h) = Harness::new().await else {
        return;
    };

    // 1. Desktop plugin bound to h.space
    let desktop_id: Uuid = sqlx::query_scalar(
        "INSERT INTO connectors \
         (workspace_id, user_id, name, slug, url, auth_kind, status, kind, source_type, space_ids, host_device_id, host_name, bundle_version) \
         VALUES ($1, $2, 'Desktop Plugin', 'desktop-plugin', '', 'none', 'connected', 'desktop_stdio', 'scripted_bundle', $3, 'dev-1', 'MacBook Pro', 2) \
         RETURNING id",
    )
    .bind(h.ws)
    .bind(h.user)
    .bind(vec![h.space])
    .fetch_one(&h.pool)
    .await
    .unwrap();

    // 2. Server plugin bound to h.other_space (should NOT be usable_here)
    let other_space_id: Uuid = sqlx::query_scalar(
        "INSERT INTO connectors \
         (workspace_id, user_id, name, slug, url, auth_kind, status, kind, source_type, space_ids) \
         VALUES ($1, $2, 'Other Space Plugin', 'other-space-plugin', '', 'none', 'connected', 'server_stdio', 'nix_flake', $3) \
         RETURNING id",
    )
    .bind(h.ws)
    .bind(h.user)
    .bind(vec![h.other_space])
    .fetch_one(&h.pool)
    .await
    .unwrap();

    // Grant both connectors to the persona.
    for cid in [desktop_id, other_space_id] {
        sqlx::query("INSERT INTO connector_personas (connector_id, persona_id) VALUES ($1, $2)")
            .bind(cid)
            .bind(h.persona)
            .execute(&h.pool)
            .await
            .unwrap();
    }

    // Add a pending proposal to verify proposal fields.
    sqlx::query(
        "INSERT INTO connector_proposals \
         (chat_id, run_id, proposed_by, name, url, auth_kind, reason, kind, source_type, proposal_kind) \
         VALUES ($1, $2, $3, 'Pending Plugin', '', 'none', 'test', 'desktop_stdio', 'scripted_bundle', 'install')",
    )
    .bind(h.chat_id)
    .bind(h.run_id)
    .bind(h.persona)
    .execute(&h.pool)
    .await
    .unwrap();

    // Before desktop host connects: offline.
    let out1 = h.call_tool("list_connectors", json!({})).await.unwrap();
    assert_eq!(out1["desktop_hosts"].as_array().unwrap().len(), 0);
    let conns1 = out1["connectors"].as_array().unwrap();
    let d1 = conns1
        .iter()
        .find(|c| c["slug"] == "desktop-plugin")
        .unwrap();
    assert_eq!(d1["kind"], "desktop_stdio");
    assert_eq!(d1["source_type"], "scripted_bundle");
    assert_eq!(d1["runtime_state"], "offline");
    assert_eq!(d1["host_online"], false);
    assert_eq!(d1["host_name"], "MacBook Pro");
    assert_eq!(d1["bundle_version"], 2);
    assert_eq!(d1["usable_here"], true);
    assert!(d1.get("unusable_reason").is_none());

    let o1 = conns1
        .iter()
        .find(|c| c["slug"] == "other-space-plugin")
        .unwrap();
    assert_eq!(o1["kind"], "server_stdio");
    assert_eq!(o1["usable_here"], false);
    assert_eq!(o1["unusable_reason"], "outside_space_scope");

    let pending = out1["pending_proposals"].as_array().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["kind"], "desktop_stdio");
    assert_eq!(pending[0]["source_type"], "scripted_bundle");
    assert_eq!(pending[0]["proposal_kind"], "install");

    // Register a connected desktop host session -> host_online flips to true.
    let conn_svc = h
        .deps
        .services
        .connectors
        .as_ref()
        .expect("connectors service wired");
    let (_session_id, _rx) = conn_svc.desktop_bridge.register_session(
        h.ws,
        h.user,
        "dev-1".to_owned(),
        "MacBook Pro".to_owned(),
        "macos".to_owned(),
    );

    let out2 = h.call_tool("list_connectors", json!({})).await.unwrap();
    let hosts = out2["desktop_hosts"].as_array().unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0]["device_id"], "dev-1");
    assert_eq!(hosts[0]["host_name"], "MacBook Pro");
    assert_eq!(hosts[0]["platform"], "macos");
    assert_eq!(hosts[0]["online"], true);

    let d2 = out2["connectors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["slug"] == "desktop-plugin")
        .unwrap();
    assert_eq!(d2["host_online"], true);
    assert_eq!(d2["host_name"], "MacBook Pro");
}

#[tokio::test]
async fn handle_connector_mcp_returns_immediate_offline_fallback_for_desktop_stdio() {
    let Some(h) = Harness::new().await else {
        return;
    };

    let tools_json = json!([
        {
            "name": "run_xcode_build",
            "description": "Build the macOS app",
            "input_schema": { "type": "object", "properties": {} },
            "policy": "ask"
        }
    ]);

    let desktop_id: Uuid = sqlx::query_scalar(
        "INSERT INTO connectors \
         (workspace_id, user_id, name, slug, url, auth_kind, status, tools, kind, source_type, space_ids, host_device_id, host_name) \
         VALUES ($1, $2, 'Desktop Plugin', 'desktop-plugin', '', 'none', 'connected', $3, 'desktop_stdio', 'local_binary', $4, 'dev-offline', 'MacBook Pro') \
         RETURNING id",
    )
    .bind(h.ws)
    .bind(h.user)
    .bind(&tools_json)
    .bind(vec![h.space])
    .fetch_one(&h.pool)
    .await
    .unwrap();

    let other_space_id: Uuid = sqlx::query_scalar(
        "INSERT INTO connectors \
         (workspace_id, user_id, name, slug, url, auth_kind, status, tools, kind, source_type, space_ids) \
         VALUES ($1, $2, 'Other Space', 'other-space', '', 'none', 'connected', $3, 'server_stdio', 'local_binary', $4) \
         RETURNING id",
    )
    .bind(h.ws)
    .bind(h.user)
    .bind(&tools_json)
    .bind(vec![h.other_space])
    .fetch_one(&h.pool)
    .await
    .unwrap();

    for cid in [desktop_id, other_space_id] {
        sqlx::query("INSERT INTO connector_personas (connector_id, persona_id) VALUES ($1, $2)")
            .bind(cid)
            .bind(h.persona)
            .execute(&h.pool)
            .await
            .unwrap();
    }

    let app = router(h.deps.clone());

    // 1. tools/list annotates offline desktop host while keeping tools visible.
    let list_req = Request::builder()
        .method(Method::POST)
        .uri("/mcp/connectors/desktop-plugin")
        .header(AUTHORIZATION, format!("Bearer {}", h.token))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/list",
                "params": {}
            }))
            .unwrap(),
        ))
        .unwrap();
    let list_resp = app.clone().oneshot(list_req).await.unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_body: Value =
        serde_json::from_slice(&to_bytes(list_resp.into_body(), 1 << 20).await.unwrap()).unwrap();
    let listed_tools = list_body["result"]["tools"].as_array().unwrap();
    assert_eq!(listed_tools.len(), 1);
    assert!(
        listed_tools[0]["description"]
            .as_str()
            .unwrap()
            .contains("Desktop host 'MacBook Pro' offline"),
        "expected offline annotation, got: {:?}",
        listed_tools[0]["description"]
    );

    // 2. tools/call on offline desktop_stdio returns immediate error WITHOUT creating an approval.
    let call_req = Request::builder()
        .method(Method::POST)
        .uri("/mcp/connectors/desktop-plugin")
        .header(AUTHORIZATION, format!("Bearer {}", h.token))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "run_xcode_build",
                    "arguments": {}
                }
            }))
            .unwrap(),
        ))
        .unwrap();
    let call_resp = app.clone().oneshot(call_req).await.unwrap();
    assert_eq!(call_resp.status(), StatusCode::OK);
    let call_body: Value =
        serde_json::from_slice(&to_bytes(call_resp.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(call_body["result"]["isError"], true);
    let err_text = call_body["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        err_text.contains("Desktop host 'MacBook Pro' is offline"),
        "unexpected message: {err_text}"
    );
    assert!(
        err_text.contains("Fall back to headless microVM checks"),
        "unexpected message: {err_text}"
    );

    let approvals: i64 =
        sqlx::query_scalar("SELECT count(*) FROM connector_approvals WHERE connector_id = $1")
            .bind(desktop_id)
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!(
        approvals, 0,
        "offline desktop call must not create approval"
    );

    // 3. Space-scoped connector bound to a different space is 404 via proxy.
    let other_req = Request::builder()
        .method(Method::POST)
        .uri("/mcp/connectors/other-space")
        .header(AUTHORIZATION, format!("Bearer {}", h.token))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/list",
                "params": {}
            }))
            .unwrap(),
        ))
        .unwrap();
    let other_resp = app.oneshot(other_req).await.unwrap();
    assert_eq!(other_resp.status(), StatusCode::NOT_FOUND);
}
