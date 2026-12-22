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

#[tokio::test]
async fn find_photos_needs_web_access_and_answers_with_a_gallery_shape() {
    let Some(h) = Harness::new().await else {
        return;
    };
    let err = h
        .call(
            "find_photos",
            json!({"subject": "x1", "intent": "portrait"}),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("web access"), "{err}");

    sqlx::query("UPDATE runs SET resolved_spec = $2 WHERE id = $1")
        .bind(h.run_id)
        .bind(json!({"harness_options": {"web_search": "true"}}))
        .execute(&h.pool)
        .await
        .unwrap();
    let err = h
        .call("find_photos", json!({"subject": "", "intent": "portrait"}))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("subject"), "{err}");
    let err = h
        .call("find_photos", json!({"subject": "x1", "intent": "memes"}))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("intent"), "{err}");

    // A subject Commons cannot be asked about and a portrait intent keep the
    // call off the network; a non-public URL is reported, not fetched.
    let out = h
        .call(
            "find_photos",
            json!({
                "subject": "x1",
                "intent": "portrait",
                "urls": ["http://127.0.0.1:9/page", {"url": "https://127.0.0.1:9/page", "caption": "c"}, "https://127.0.0.1:9/page"]
            }),
        )
        .await
        .unwrap();
    assert_eq!(out["count"], 0);
    assert_eq!(out["gallery"], "");
    assert_eq!(out["skipped_urls"].as_array().unwrap().len(), 2, "{out}");
    assert!(
        out["guidance"]
            .as_str()
            .unwrap()
            .contains("do not mention missing"),
        "{out}"
    );
    let page = "https://example.org/x1";
    let preview: Uuid = sqlx::query_scalar("INSERT INTO link_previews
        (workspace_id,url,final_url,kind,title,blob_key,image_width,image_height,image_source)
        VALUES ($1,$2,$2,'site','X1','fixture',800,1200,'https://cdn.example.org/long-token') RETURNING id")
        .bind(h.ws).bind(page).fetch_one(&h.pool).await.unwrap();
    let result = h
        .call(
            "find_photos",
            json!({"subject":"x1","intent":"portrait","urls":[page]}),
        )
        .await
        .unwrap();
    let gallery = result["gallery"].as_str().unwrap();
    let candidates = vesper_knowledge::photos::gallery_candidates(gallery);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].preview_id, Some(preview));
    assert_eq!(candidates[0].url, page);
    assert!(!gallery.contains("long-token"));
    let element = result["photos"][0]["ui_image"].as_str().unwrap();
    assert!(!element.contains("long-token"));
    let urls = vesper_knowledge::linkpreview::previewable(&format!("```ui\n{element}\n```"));
    assert_eq!(urls.len(), 1);
    assert_eq!(urls[0].url, page);
    assert!(result["guidance"].as_str().unwrap().contains("ui_image"));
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

struct MapWorkspaceReader(std::collections::HashMap<String, Vec<u8>>);

impl vesper_mcp::WorkspaceFileReader for MapWorkspaceReader {
    fn read_file(
        &self,
        _run_id: Uuid,
        path: String,
        _max_bytes: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<u8>, McpError>> + Send>>
    {
        let res = self
            .0
            .get(&path)
            .cloned()
            .ok_or_else(|| McpError::invalid(format!("source_path: file {path:?} not found")));
        Box::pin(async move { res })
    }
}

#[tokio::test]
async fn source_path_uploads_work_across_large_payload_mcp_tools() {
    let Some(mut h) = Harness::new().await else {
        return;
    };
    let blob_dir = tempfile::tempdir().unwrap();
    let blobs = Arc::new(vesper_core::blob::Store::with_dir(
        blob_dir.path(),
        vec!["artifacts".to_owned(), "knowledge".to_owned()],
    ));
    blobs.ensure_buckets().await.unwrap();
    let services = Arc::new(vesper_mcp::ApplicationServices::new(
        vesper_mcp::ApplicationServicesConfig::new(h.pool.clone())
            .with_blobs(Some(Arc::clone(&blobs))),
    ));
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 100" width="200" height="100"><rect x="10" y="10" width="180" height="80" fill="#2563eb"/></svg>"##;
    let mermaid = "flowchart LR\n  A[Start] --> B[End]\n";
    let files = std::collections::HashMap::from([
        ("out/report.csv".to_owned(), b"a,b\n1,2\n".to_vec()),
        ("out/hero.svg".to_owned(), svg.as_bytes().to_vec()),
        ("out/draft.md".to_owned(), b"# Draft\n\nHello".to_vec()),
        ("out/flow.mmd".to_owned(), mermaid.as_bytes().to_vec()),
        (
            "out/doc.html".to_owned(),
            b"<html><body><h1>Quarterly</h1></body></html>".to_vec(),
        ),
    ]);
    h.deps = Deps::new_with_services(
        h.pool.clone(),
        Arc::clone(&h.deps.runs),
        h.deps.hub.clone(),
        services,
    )
    .with_registry(h.reg.clone())
    .with_blobs(blobs)
    .with_workspace_file_reader(Arc::new(MapWorkspaceReader(files)));

    // 1. save_file via source_path (filename inferred from basename).
    let saved = h
        .call("save_file", json!({ "source_path": "out/report.csv" }))
        .await
        .expect("save_file via source_path");
    assert_eq!(saved["filename"], "report.csv");

    // Mutual exclusion rejected on save_file.
    assert!(
        h.call(
            "save_file",
            json!({ "source_path": "out/report.csv", "text": "inline" })
        )
        .await
        .is_err()
    );

    // Path traversal & secret files rejected before hitting reader.
    for bad in ["../etc/passwd", ".vesper-run/mcp.json", ".git/config"] {
        assert!(
            h.call("save_file", json!({ "source_path": bad }))
                .await
                .is_err(),
            "save_file must reject {bad}"
        );
    }

    // 2. attach_file via source_path (filename inferred from basename).
    let attached = h
        .call("attach_file", json!({ "source_path": "out/hero.svg" }))
        .await
        .expect("attach_file via source_path");
    assert!(
        attached["embed"].as_str().unwrap().contains("hero.svg"),
        "expected hero.svg embed, got {attached}"
    );

    // 3. create_mockup via source_path (validates mutual exclusion + reads workspace SVG).
    assert!(
        h.call(
            "create_mockup",
            json!({ "title": "Hero", "svg": svg, "source_path": "out/hero.svg" }),
        )
        .await
        .is_err()
    );
    assert!(
        h.call(
            "create_mockup",
            json!({ "title": "Hero", "source_path": "out/missing.svg" }),
        )
        .await
        .unwrap_err()
        .mcp_message()
        .contains("not found")
    );
    let mockup_err = format!(
        "{:?}",
        h.call(
            "create_mockup",
            json!({ "title": "Hero", "source_path": "out/hero.svg" }),
        )
        .await
        .unwrap_err()
    );
    assert!(
        mockup_err.contains("no artifact store"),
        "expected source_path SVG to reach create_chat_mockup, got: {mockup_err}"
    );

    // 4. canvas_create via source_path.
    let cv = h
        .call(
            "canvas_create",
            json!({ "kind": "text", "title": "Spec", "source_path": "out/draft.md" }),
        )
        .await
        .expect("canvas_create via source_path");
    assert!(cv["canvas_id"].as_str().is_some());

    // 5. design_patch & design_import via source_path.
    let design = h
        .call(
            "design_create",
            json!({ "title": "Flow", "starter": "diagram" }),
        )
        .await
        .expect("design_create");
    let canvas_id = design["canvas_id"].as_str().unwrap().to_owned();
    let version = design["version"].as_i64().unwrap();
    let outline = h
        .call("design_outline", json!({ "canvas_id": canvas_id }))
        .await
        .expect("design_outline");
    let page_id = outline["pages"][0]["id"].as_str().unwrap().to_owned();
    let patch_file = format!(
        r#"{{"ops":[{{"op":"add_node","parent":"{page_id}","node":{{"id":"n_box","type":"frame","name":"Box","x":10,"y":10,"w":120,"h":60,"children":[]}},"why":"Add frame"}}]}}"#
    );
    let mut files2 = std::collections::HashMap::new();
    files2.insert("out/patch_real.json".to_owned(), patch_file.into_bytes());
    files2.insert("out/flow.mmd".to_owned(), mermaid.as_bytes().to_vec());
    files2.insert("out/doc.html".to_owned(), b"<h1>Hi</h1>".to_vec());
    h.deps = h
        .deps
        .with_workspace_file_reader(Arc::new(MapWorkspaceReader(files2)));

    let patched = h
        .call(
            "design_patch",
            json!({
                "canvas_id": canvas_id,
                "base_version": version,
                "summary": "Add box from file",
                "source_path": "out/patch_real.json",
            }),
        )
        .await
        .expect("design_patch via source_path");
    assert!(patched.is_object(), "{patched}");

    // design_import via source_path: mutual exclusion & missing-file rejection,
    // plus confirming a valid workspace file reaches the design worker call.
    assert!(
        h.call(
            "design_import",
            json!({
                "canvas_id": canvas_id,
                "page": page_id,
                "mermaid": mermaid,
                "source_path": "out/flow.mmd",
            }),
        )
        .await
        .is_err()
    );
    assert!(
        h.call(
            "design_import",
            json!({
                "canvas_id": canvas_id,
                "page": page_id,
                "source_path": "out/missing.mmd",
            }),
        )
        .await
        .unwrap_err()
        .mcp_message()
        .contains("not found")
    );
    let import_err = format!(
        "{:?}",
        h.call(
            "design_import",
            json!({
                "canvas_id": canvas_id,
                "page": page_id,
                "source_path": "out/flow.mmd",
                "why": "Import mermaid from file",
            }),
        )
        .await
        .unwrap_err()
    );
    assert!(
        import_err.contains("design worker"),
        "expected source_path Mermaid file to reach design worker, got: {import_err}"
    );

    // 6. render_pdf mutual-exclusion check (both html and source_path refused).
    assert!(
        h.call(
            "render_pdf",
            json!({ "html": "<p>a</p>", "source_path": "out/doc.html" })
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn search_and_read_library_file_items() {
    let Some(mut h) = Harness::new().await else {
        return;
    };
    let blob_dir = tempfile::tempdir().unwrap();
    let blobs = Arc::new(vesper_core::blob::Store::with_dir(
        blob_dir.path(),
        vec!["artifacts".to_owned(), "knowledge".to_owned()],
    ));
    blobs.ensure_buckets().await.unwrap();
    let services = Arc::new(vesper_mcp::ApplicationServices::new(
        vesper_mcp::ApplicationServicesConfig::new(h.pool.clone())
            .with_blobs(Some(Arc::clone(&blobs))),
    ));
    h.deps = Deps::new_with_services(
        h.pool.clone(),
        Arc::clone(&h.deps.runs),
        h.deps.hub.clone(),
        services,
    )
    .with_registry(h.reg.clone())
    .with_blobs(Arc::clone(&blobs));

    // Round-trip a UTF-8 text file through save_file -> search_library -> read_library_item.
    let text_payload = "col1,col2\nalpha,42\n";
    let saved = h
        .call(
            "save_file",
            json!({
                "filename": "chunk-1.txt",
                "title": "Bundle chunk 1",
                "text": text_payload,
            }),
        )
        .await
        .expect("save_file text");
    let text_id = saved["library_item_id"].as_str().unwrap().to_owned();

    let found = h
        .call("search_library", json!({ "q": "chunk-1", "kind": "file" }))
        .await
        .expect("search_library kind=file");
    assert_eq!(found["items"].as_array().unwrap().len(), 1);
    assert_eq!(found["items"][0]["item_id"], text_id);
    assert_eq!(found["items"][0]["kind"], "file");

    assert!(
        h.call("search_library", json!({ "kind": "document" }))
            .await
            .is_err(),
        "documents must remain excluded from search_library kind filter"
    );

    // Metadata-only read omits content/encoding while surfacing file metadata.
    let meta = h
        .call("read_library_item", json!({ "item_id": text_id }))
        .await
        .expect("read_library_item metadata");
    assert_eq!(meta["item"]["kind"], "file");
    assert_eq!(meta["item"]["filename"], "chunk-1.txt");
    assert_eq!(meta["item"]["size_bytes"], text_payload.len() as i64);
    assert!(meta.get("content").is_none());
    assert!(meta.get("encoding").is_none());

    // include_content auto-detects UTF-8 text and supports explicit base64.
    let with_text = h
        .call(
            "read_library_item",
            json!({ "item_id": text_id, "include_content": true }),
        )
        .await
        .expect("read_library_item include_content text");
    assert_eq!(with_text["encoding"], "text");
    assert_eq!(with_text["content"], text_payload);
    assert_eq!(with_text["content_bytes"], text_payload.len() as i64);

    let with_b64 = h
        .call(
            "read_library_item",
            json!({ "item_id": text_id, "include_content": true, "encoding": "base64" }),
        )
        .await
        .expect("read_library_item include_content base64");
    assert_eq!(with_b64["encoding"], "base64");
    let decoded = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        with_b64["content"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(decoded, text_payload.as_bytes());

    assert!(
        h.call(
            "read_library_item",
            json!({ "item_id": text_id, "include_content": true, "encoding": "utf16" }),
        )
        .await
        .is_err(),
        "invalid encoding must be rejected"
    );

    // Binary file auto-encodes as base64 and rejects encoding="text".
    let binary = vec![0x89u8, 0x50, 0x4e, 0x47, 0x00, 0xff, 0x01];
    let bin_key = format!("library-files/{}/{}/bin", h.ws, h.user);
    blobs
        .put(
            "artifacts",
            &bin_key,
            std::io::Cursor::new(binary.clone()),
            binary.len() as u64,
            "application/octet-stream",
        )
        .await
        .unwrap();
    let bin_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, source) \
         VALUES ($1, $2, 'file', 'Binary fixture', 'raw.bin', 'application/octet-stream', $3, $4, 'generated') \
         RETURNING id",
    )
    .bind(h.ws)
    .bind(h.user)
    .bind(binary.len() as i64)
    .bind(&bin_key)
    .fetch_one(&h.pool)
    .await
    .unwrap();

    let bin_auto = h
        .call(
            "read_library_item",
            json!({ "item_id": bin_id, "include_content": true }),
        )
        .await
        .expect("binary auto base64");
    assert_eq!(bin_auto["encoding"], "base64");
    assert_eq!(
        base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            bin_auto["content"].as_str().unwrap(),
        )
        .unwrap(),
        binary
    );
    assert!(
        h.call(
            "read_library_item",
            json!({ "item_id": bin_id, "include_content": true, "encoding": "text" }),
        )
        .await
        .is_err(),
        "binary bytes must reject encoding=text"
    );

    // Oversized file (> 1 MiB) still returns metadata, but rejects inline content reads.
    let big_bytes = vec![b'a'; (1 << 20) + 1];
    let big_key = format!("library-files/{}/{}/big", h.ws, h.user);
    blobs
        .put(
            "artifacts",
            &big_key,
            std::io::Cursor::new(big_bytes.clone()),
            big_bytes.len() as u64,
            "text/plain",
        )
        .await
        .unwrap();
    let big_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, source) \
         VALUES ($1, $2, 'file', 'Oversized', 'big.txt', 'text/plain', $3, $4, 'generated') \
         RETURNING id",
    )
    .bind(h.ws)
    .bind(h.user)
    .bind(big_bytes.len() as i64)
    .bind(&big_key)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert!(
        h.call("read_library_item", json!({ "item_id": big_id }))
            .await
            .is_ok()
    );
    let big_err = h
        .call(
            "read_library_item",
            json!({ "item_id": big_id, "include_content": true }),
        )
        .await
        .unwrap_err()
        .mcp_message();
    assert!(
        big_err.contains("1 MiB"),
        "expected 1 MiB limit error, got: {big_err}"
    );

    // Link with no blob rejects include_content cleanly.
    let link_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, url, source) \
         VALUES ($1, $2, 'link', 'Saved link', 'saved-link', '', 0, '', 'https://example.com', 'generated') \
         RETURNING id",
    )
    .bind(h.ws)
    .bind(h.user)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert!(
        h.call("read_library_item", json!({ "item_id": link_id }))
            .await
            .is_ok()
    );
    let link_err = h
        .call(
            "read_library_item",
            json!({ "item_id": link_id, "include_content": true }),
        )
        .await
        .unwrap_err()
        .mcp_message();
    assert!(
        link_err.contains("no stored file"),
        "expected no stored file error, got: {link_err}"
    );

    // Private document and another user's file remain inaccessible.
    let doc_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, source) \
         VALUES ($1, $2, 'document', 'Private doc', 'doc.pdf', 'application/pdf', 4, 'k', 'upload') \
         RETURNING id",
    )
    .bind(h.ws)
    .bind(h.user)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert!(
        h.call("read_library_item", json!({ "item_id": doc_id }))
            .await
            .is_err()
    );

    let other_user: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO users (workspace_id, name, email, initials, password_hash) \
         VALUES ($1, 'Other', 'other-lib@example.com', 'OT', 'x') \
         RETURNING id",
    )
    .bind(h.ws)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    let other_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, source) \
         VALUES ($1, $2, 'file', 'Other file', 'secret.txt', 'text/plain', $3, $4, 'generated') \
         RETURNING id",
    )
    .bind(h.ws)
    .bind(other_user)
    .bind(binary.len() as i64)
    .bind(&bin_key)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert!(
        h.call(
            "read_library_item",
            json!({ "item_id": other_id, "include_content": true }),
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn check_ui_reports_fatal_errors_and_lenient_notes() {
    let Some(h) = Harness::new().await else {
        return;
    };
    let ok = h
        .call(
            "check_ui",
            json!({"source": "```ui\n<Card title=\"Plan\" tone=\"accent\"><Text size=\"title\">Hi</Text><Badge label=\"New\"/></Card>\n```"}),
        )
        .await
        .unwrap();
    assert_eq!(ok["ok"], true, "{ok}");
    assert_eq!(ok["notes"].as_array().unwrap().len(), 0, "{ok}");
    let lenient = h
        .call(
            "check_ui",
            json!({"source": "<Row><Image glow=\"1\" query=\"A\"/></Row>"}),
        )
        .await
        .unwrap();
    assert_eq!(lenient["ok"], true);
    assert!(
        lenient["notes"][0]
            .as_str()
            .unwrap()
            .contains("allowed: query"),
        "{lenient}"
    );
    let bad = h
        .call("check_ui", json!({"source": "<Row><Image query=bare/>"}))
        .await
        .unwrap();
    assert_eq!(bad["ok"], false);
    assert!(
        bad["error"].as_str().unwrap().contains("Quote values"),
        "{bad}"
    );
    let err = h
        .call("check_ui", json!({"source": "  "}))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("source"), "{err}");
}
