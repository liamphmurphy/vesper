//! DB-backed tests for the knowledge MCP tools whose SQL touches artifacts,
//! artifact_versions and chat_messages.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

use std::sync::Arc;

use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_db::testdb;
use vesper_mcp::error::McpError;
use vesper_mcp::{Deps, ToolContext, ToolRegistry};
use vesper_realtime::hub::Hub;
use vesper_runner::agents::store::Agent;
use vesper_runner::agents::tokens::Caller;
use vesper_runner::localmodel::Service as LocalModelService;
use vesper_runner::runs::Service as RunsService;

struct Harness {
    _db: testdb::TestDb,
    pool: PgPool,
    deps: Deps,
    reg: ToolRegistry,
    ws: Uuid,
    user: Uuid,
    agent: Agent,
    persona: Uuid,
    other_persona: Uuid,
    space: Uuid,
    chat_id: Uuid,
    run_id: Uuid,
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
             VALUES ('MCP Chat Test', 'mcp-chat-' || gen_random_uuid()::text) \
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
        let agent_id = agent.id;

        let persona: Uuid = sqlx::query_scalar(
            "INSERT INTO personas (workspace_id, user_id, name) \
             VALUES ($1, $2, 'Scout') \
             RETURNING id",
        )
        .bind(ws)
        .bind(user)
        .fetch_one(&pool)
        .await
        .unwrap();

        let other_persona: Uuid = sqlx::query_scalar(
            "INSERT INTO personas (workspace_id, user_id, name) \
             VALUES ($1, $2, 'Sage') \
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

        let run_id: Uuid = sqlx::query_scalar(
            "INSERT INTO runs (workspace_id, agent_id, mode, state, purpose, harness, model, resolved_spec) \
             VALUES ($1, $2, 'managed', 'running', 'chat', 'claude', 'sonnet', '{}'::jsonb) \
             RETURNING id",
        )
        .bind(ws)
        .bind(agent_id)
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
        .bind(agent_id)
        .bind(run_id)
        .bind(persona)
        .bind(space)
        .fetch_one(&pool)
        .await
        .unwrap();

        let reg = ToolRegistry::default_phase3a();
        let runs = Arc::new(RunsService::new(pool.clone()));
        let local_models = Arc::new(LocalModelService::new(pool.clone()));
        let hub = Hub::with_channel(&format!("mcp_chat_test_{}", Uuid::new_v4().simple()));
        let deps = Deps::new(pool.clone(), runs, hub)
            .with_local_models(local_models)
            .with_registry(reg.clone());

        Some(Self {
            _db: db,
            pool,
            deps,
            reg,
            ws,
            user,
            agent,
            persona,
            other_persona,
            space,
            chat_id,
            run_id,
        })
    }

    fn caller_for(&self, run_id: Option<Uuid>) -> Caller {
        Caller {
            agent: self.agent.clone(),
            token_id: Uuid::new_v4(),
            kind: "run".to_owned(),
            run_id,
        }
    }

    async fn call_with_deps(
        &self,
        deps: Deps,
        run_id: Option<Uuid>,
        tool: &str,
        args: Value,
    ) -> Result<Value, McpError> {
        let def = self
            .reg
            .get(tool)
            .unwrap_or_else(|| panic!("tool {tool:?} not registered"));
        let ctx = ToolContext {
            deps,
            caller: self.caller_for(run_id),
            tool_name: tool.to_owned(),
        };
        (def.handler)(ctx, args).await
    }

    /// Calls `tool` through the audited dispatch path, as `/mcp` does.
    async fn dispatch(&self, tool: &str, args: Value) -> Result<Value, McpError> {
        vesper_mcp::transport::dispatch_tool(
            &self.deps,
            &self.caller_for(Some(self.run_id)),
            tool,
            args,
        )
        .await
    }

    async fn call(&self, tool: &str, args: Value) -> Result<Value, McpError> {
        self.call_with_deps(self.deps.clone(), Some(self.run_id), tool, args)
            .await
    }
}

async fn make_page(h: &Harness, path: &str, audience: &str, owner: Option<Uuid>) -> (Uuid, Uuid) {
    let a: Uuid = sqlx::query_scalar(
        "INSERT INTO artifacts (workspace_id, type, title, path, author_type, author_id, audience, owner_user_id) \
         VALUES ($1, 'note', $2, $2, 'user', $3, $4, $5) RETURNING id",
    )
    .bind(h.ws)
    .bind(path)
    .bind(h.user)
    .bind(audience)
    .bind(owner)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    let v: Uuid = sqlx::query_scalar(
        "INSERT INTO artifact_versions (artifact_id, seq, label, body_md, created_by_type, created_by_id) \
         VALUES ($1, 1, 'v1', 'hello', 'user', $2) RETURNING id",
    )
    .bind(a)
    .bind(h.user)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE artifacts SET current_version_id = $2 WHERE id = $1")
        .bind(a)
        .bind(v)
        .execute(&h.pool)
        .await
        .unwrap();
    (a, v)
}

#[tokio::test]
async fn read_artifact_reads_current_version_and_hides_private() {
    let Some(h) = Harness::new().await else {
        return;
    };
    let (a, _) = make_page(&h, "pub-note", "shared", None).await;
    let (p, _) = make_page(&h, "priv-note", "private", Some(h.user)).await;
    let out = h
        .call("read_artifact", json!({"artifact": a.to_string()}))
        .await
        .unwrap();
    assert!(out.to_string().contains("hello"), "{out}");
    // No viewer in scope: a private page is not visible.
    assert!(
        h.call("read_artifact", json!({"artifact": p.to_string()}))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn page_controls_chat_versions_reviews_and_graph() {
    let Some(h) = Harness::new().await else {
        return;
    };
    let (a, _) = make_page(&h, "ctl-note", "shared", None).await;
    let (_priv, _) = make_page(&h, "mine", "private", Some(h.user)).await;
    let other_user: Uuid = sqlx::query_scalar("INSERT INTO users (workspace_id, name, email, initials, password_hash) VALUES ($1, 'Bob', 'bob@example.com', 'BO', 'x') RETURNING id").bind(h.ws).fetch_one(&h.pool).await.unwrap();
    let (other_priv, _) = make_page(&h, "theirs", "private", Some(other_user)).await;
    let _ = other_priv;

    let out = h
        .call(
            "set_page_controls",
            json!({"ref": a.to_string(), "pause": true}),
        )
        .await
        .unwrap();
    assert_eq!(out["paused"], json!(true), "{out}");
    let (paused,): (bool,) = sqlx::query_as("SELECT persona_paused FROM artifacts WHERE id = $1")
        .bind(a)
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert!(paused);

    h.call("attach_chat_to_page", json!({"ref": a.to_string()}))
        .await
        .unwrap();
    let (chat,): (Option<Uuid>,) =
        sqlx::query_as("SELECT chat_session_id FROM artifacts WHERE id = $1")
            .bind(a)
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!(chat, Some(h.chat_id));

    let out = h
        .call("list_page_versions", json!({"ref": a.to_string()}))
        .await
        .unwrap();
    assert!(out.to_string().contains("v1"), "{out}");

    // A suggested version shows up in list_page_reviews.
    sqlx::query(
        "INSERT INTO artifact_versions (artifact_id, seq, label, body_md, created_by_type, created_by_id, state) \
         VALUES ($1, 2, 'sugg', 'edit', 'agent', $2, 'suggested')",
    )
    .bind(a)
    .bind(h.agent.id)
    .execute(&h.pool)
    .await
    .unwrap();
    let out = h
        .call("list_page_reviews", json!({"ref": a.to_string()}))
        .await
        .unwrap();
    assert!(out.to_string().contains("sugg"), "{out}");

    let out = h.call("knowledge_graph", json!({})).await.unwrap();
    let s = out.to_string();
    assert!(s.contains("ctl-note") && s.contains("mine"), "{out}");
    assert!(!s.contains("theirs"), "{out}");
}

#[tokio::test]
async fn web_search_records_ordered_events_and_authorizes_result_urls() {
    let Some(mut h) = Harness::new().await else {
        return;
    };
    sqlx::query("UPDATE runs SET resolved_spec = $2 WHERE id = $1")
        .bind(h.run_id)
        .bind(json!({"harness_options": {"web_search": "true"}}))
        .execute(&h.pool)
        .await
        .unwrap();

    const URL: &str = "https://example.org/story";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    h.deps.web_search_endpoint = Some(format!("http://{}/", listener.local_addr().unwrap()));
    let app = axum::Router::new().route(
        "/",
        axum::routing::get(|| async {
            axum::Json(json!({"results":[{"title":"Story","url":URL}]}))
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = h
        .call("web_search", json!({"query":"story"}))
        .await
        .unwrap();
    server.abort();
    assert_eq!(result["results"][0]["url"], URL);

    let events: Vec<(String, Value)> = sqlx::query_as(
        "SELECT type, payload FROM run_events WHERE run_id = $1 AND payload->>'tool' = 'WebSearch' ORDER BY seq",
    )
    .bind(h.run_id)
    .fetch_all(&h.pool)
    .await
    .unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].0, "tool_call");
    assert_eq!(events[1].0, "tool_result");
    assert_eq!(events[0].1["id"], events[1].1["id"]);
    let mut conn = h.pool.acquire().await.unwrap();
    assert!(
        vesper_runner::runs::webfetch::run_web_search_returned_url(&mut conn, h.run_id, URL)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn fetch_url_checks_user_chat_messages_for_the_url() {
    let Some(h) = Harness::new().await else {
        return;
    };
    sqlx::query("UPDATE runs SET resolved_spec = $2 WHERE id = $1")
        .bind(h.run_id)
        .bind(json!({"harness_options": {"web_search": "true"}}))
        .execute(&h.pool)
        .await
        .unwrap();
    let url = "https://127.0.0.1:9/mentioned";
    let err = h.call("fetch_url", json!({"url": url})).await.unwrap_err();
    assert!(err.to_string().contains("verbatim"), "{err}");

    sqlx::query(
        "INSERT INTO chat_messages (session_id, seq, role, body_md) VALUES ($1, 1, 'user', $2)",
    )
    .bind(h.chat_id)
    .bind(format!("please read {url} for me"))
    .execute(&h.pool)
    .await
    .unwrap();
    // Authorized now: whatever happens next (network refusal), it is not the
    // authorization refusal and not a SQL error.
    if let Err(e) = h.call("fetch_url", json!({"url": url})).await {
        assert!(!e.to_string().contains("verbatim"), "{e}");
        assert!(!e.to_string().contains("does not exist"), "{e}");
    }
}

// canvas_read used to select chat_canvases.created_by_type and
// chat_canvas_versions.created_by_* (neither exists), so it always failed.
#[tokio::test]
async fn canvas_read_reads_the_chat_canvas_and_its_versions() {
    let Some(h) = Harness::new().await else {
        return;
    };
    let canvas: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_canvases (session_id, kind, title) VALUES ($1, 'text', 'Plan') RETURNING id",
    )
    .bind(h.chat_id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    for (seq, body) in [(1, "first"), (2, "second")] {
        sqlx::query(
            "INSERT INTO chat_canvas_versions (canvas_id, seq, body, author_type, author_id) \
             VALUES ($1, $2, $3, 'user', $4)",
        )
        .bind(canvas)
        .bind(seq)
        .bind(body)
        .bind(h.user)
        .execute(&h.pool)
        .await
        .unwrap();
    }

    let latest = h
        .call("canvas_read", json!({ "canvas_id": canvas }))
        .await
        .expect("canvas_read latest");
    assert_eq!(latest["title"], "Plan");
    assert_eq!(latest["version"], 2);
    assert_eq!(latest["body"], "second");

    let first = h
        .call("canvas_read", json!({ "canvas_id": canvas, "version": 1 }))
        .await
        .expect("canvas_read v1");
    assert_eq!(first["body"], "first");
}

#[tokio::test]
async fn create_page_from_a_persons_chat_publishes_a_page_they_can_open() {
    let Some(h) = Harness::new().await else {
        return;
    };
    let out = h
        .dispatch(
            "create_page",
            json!({"title": "Haircut routine", "folder": "notes", "body": "Curtain flow."}),
        )
        .await
        .expect("create_page");
    assert_eq!(out["state"], "published", "{out}");
    let id = out["id"].as_str().unwrap().to_owned();

    let listed = h
        .dispatch("list_pages", json!({"folder": "notes"}))
        .await
        .expect("list_pages");
    assert!(listed.to_string().contains(&id), "{listed}");
    let read = h
        .dispatch("read_page", json!({"ref": "notes/Haircut routine"}))
        .await
        .expect("read_page by path");
    assert!(read.to_string().contains("Curtain flow."), "{read}");

    // The person's private pages are visible to their chat.
    let (private, _) = make_page(&h, "Private plans", "private", Some(h.user)).await;
    let read = h
        .dispatch("read_artifact", json!({"artifact": private.to_string()}))
        .await
        .expect("read_artifact private");
    assert_eq!(read["title"], "Private plans", "{read}");
}

#[tokio::test]
async fn a_suggested_new_page_can_be_reviewed_and_reaches_the_inbox() {
    let Some(h) = Harness::new().await else {
        return;
    };
    let out = h
        .dispatch(
            "create_page",
            json!({"title": "Proposal", "folder": "notes", "body": "Idea.", "suggest": true}),
        )
        .await
        .expect("create_page suggest");
    assert_eq!(out["state"], "suggested", "{out}");
    let id = out["id"].as_str().unwrap().to_owned();
    let version = out["version_id"].as_str().unwrap().to_owned();

    for reference in [id.as_str(), "notes/Proposal"] {
        let reviews = h
            .dispatch("list_page_reviews", json!({"ref": reference}))
            .await
            .unwrap_or_else(|e| panic!("list_page_reviews {reference}: {e:?}"));
        assert_eq!(reviews["page_id"], json!(id), "{reviews}");
        assert!(reviews.to_string().contains(&version), "{reviews}");
    }

    let inbox = h
        .dispatch("list_inbox", json!({}))
        .await
        .expect("list_inbox");
    assert!(
        inbox.to_string().contains(&format!("suggestion:{version}")),
        "{inbox}"
    );

    h.dispatch(
        "withdraw_suggestion",
        json!({"ref": id, "version_id": version}),
    )
    .await
    .expect("withdraw_suggestion");
}

#[tokio::test]
async fn sync_folder_now_reports_a_request_and_never_runs_on_the_server() {
    let Some(h) = Harness::new().await else {
        return;
    };
    let sync_id: Uuid = sqlx::query_scalar(
        "INSERT INTO knowledge_folder_syncs \
         (workspace_id, user_id, local_path, knowledge_prefix, direction, conflict_policy, enabled) \
         VALUES ($1, $2, '/Users/client/Vault', 'Vault', 'bidirectional', 'keep_both', $3) RETURNING id",
    )
    .bind(h.ws)
    .bind(h.user)
    .bind(true)
    .fetch_one(&h.pool)
    .await
    .unwrap();

    let out = h
        .call("sync_folder_now", json!({"sync_id": sync_id.to_string()}))
        .await
        .unwrap();
    assert_eq!(out["requested"], true, "{out}");
    assert_eq!(out["sync"]["id"], sync_id.to_string());
    assert!(out["note"].as_str().unwrap().contains("Mac"));
    assert!(out["sync"]["last_synced_at"].is_null());

    sqlx::query("UPDATE knowledge_folder_syncs SET enabled = false WHERE id = $1")
        .bind(sync_id)
        .execute(&h.pool)
        .await
        .unwrap();
    assert!(
        h.call("sync_folder_now", json!({"sync_id": sync_id.to_string()}))
            .await
            .unwrap_err()
            .mcp_message()
            .contains("disabled")
    );
    assert!(
        h.call(
            "sync_folder_now",
            json!({"sync_id": Uuid::new_v4().to_string()})
        )
        .await
        .is_err()
    );
}
