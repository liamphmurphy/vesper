#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, Request, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;
use vesper_db::testdb::{self, TestDb};
use vesper_harness::agentdef::{
    Mode, OPTION_ASIDE, OPTION_FEATURES_OFF, Resolved, ResolvedScope, Source,
};
use vesper_mcp::{Deps, ToolDef, ToolRegistry, router};
use vesper_realtime::hub::Hub;
use vesper_runner::agents::store::{CreateAgentParams, create_agent};
use vesper_runner::agents::tokens::{
    TOKEN_KIND_POLICY, TOKEN_KIND_RUN, TOKEN_KIND_UNMANAGED, issue_token,
};
use vesper_runner::runs::Service as RunsService;
use vesper_runner::runs::chat::{ChatInput, ChatMessageInput};
use vesper_runner::store::models::ChatSession;
use vesper_runner::store::runs as run_store;

struct TestEnv {
    pool: PgPool,
    runs: Arc<RunsService>,
    ws: Uuid,
    user: Uuid,
    _db: TestDb,
}

impl TestEnv {
    async fn new() -> Option<Self> {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return None,
            Err(e) => panic!("{e}"),
        };
        let pool = db.pool.clone();
        vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), |p| {
            Ok::<_, std::convert::Infallible>(p.to_string())
        })
        .await
        .unwrap();
        let me = vesper_db::identity::get_local_user(&pool)
            .await
            .unwrap()
            .unwrap();
        let runs = Arc::new(RunsService::new(pool.clone()));
        Some(Self {
            pool,
            runs,
            ws: me.workspace_id,
            user: me.id,
            _db: db,
        })
    }

    fn deps(&self) -> Deps {
        Deps::new(self.pool.clone(), Arc::clone(&self.runs), Hub::new()).with_version("9.9.9-test")
    }

    async fn start_running_chat(&self) -> (ChatSession, Uuid, String) {
        let mut msg = ChatMessageInput::default();
        msg.body = "hello vesper".to_owned();
        let chat = self
            .runs
            .start_chat(
                self.ws,
                self.user,
                ChatInput {
                    message: Some(msg),
                    ..ChatInput::default()
                },
            )
            .await
            .unwrap();
        let run_id = chat
            .current_run_id
            .expect("chat should have current_run_id");
        sqlx::query("UPDATE runs SET state = 'running' WHERE id = $1")
            .bind(run_id)
            .execute(&self.pool)
            .await
            .unwrap();
        let mut conn = self.pool.acquire().await.unwrap();
        let (tok, _) = issue_token(
            &mut conn,
            chat.agent_id,
            TOKEN_KIND_RUN,
            "test-chat",
            Some(run_id),
            None,
            None,
        )
        .await
        .unwrap();
        (chat, run_id, tok)
    }

    async fn set_run_spec(&self, run_id: Uuid, spec: &Resolved) {
        let raw = serde_json::to_value(spec).unwrap();
        run_store::set_run_spec(&self.pool, &raw, run_id)
            .await
            .unwrap();
    }

    async fn create_unmanaged_main_agent_token(&self, handle: &str) -> (Uuid, String) {
        let agent = create_agent(
            &self.pool,
            &CreateAgentParams {
                workspace_id: self.ws,
                name: format!("Agent {handle}"),
                handle: handle.to_owned(),
                color_index: 0,
                role: "builder".to_owned(),
                specialty: "rust".to_owned(),
                model: "sonnet-5.5".to_owned(),
                status: "idle".to_owned(),
                kind: None,
            },
        )
        .await
        .unwrap();
        let mut conn = self.pool.acquire().await.unwrap();
        let (tok, _) = issue_token(
            &mut conn,
            agent.id,
            TOKEN_KIND_UNMANAGED,
            "unmanaged-test",
            None,
            None,
            None,
        )
        .await
        .unwrap();
        (agent.id, tok)
    }
}

fn spec_with_opts(opts: &[(&str, &str)], scopes: &[(&str, Mode)]) -> Resolved {
    let mut map = BTreeMap::new();
    for (k, v) in opts {
        map.insert((*k).to_owned(), (*v).to_owned());
    }
    Resolved {
        harness: "claude-code".to_owned(),
        model: "sonnet-5.5".to_owned(),
        instructions: "Test instructions".to_owned(),
        scopes: scopes
            .iter()
            .map(|(s, m)| ResolvedScope {
                scope: (*s).to_owned(),
                mode: m.clone(),
                source: Source::Agent,
            })
            .collect(),
        harness_options: map,
        ..Resolved::default()
    }
}

async fn send_req(
    app: &Router,
    method: Method,
    uri: &str,
    bearer: Option<&str>,
    body: Option<Value>,
    extra_headers: &[(&str, &str)],
) -> (StatusCode, Value, String) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = bearer {
        builder = builder.header(AUTHORIZATION, format!("Bearer {tok}"));
    }
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let req = if let Some(b) = body {
        builder
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&b).unwrap()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    let text = String::from_utf8_lossy(&bytes).to_string();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json, text)
}

#[tokio::test]
async fn unauthorized_and_method_handling() {
    let Some(env) = TestEnv::new().await else {
        return;
    };
    let app = router(env.deps());

    // Missing Authorization header -> 401
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/mcp",
        None,
        Some(json!({"jsonrpc":"2.0","id":1,"method":"ping"})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "unauthenticated");

    // Unknown bearer token -> 401
    let fake_tok = concat!("vsp_", "invalid_test_token_0123456789abcdef");
    let (status, body, _) = send_req(
        &app,
        Method::GET,
        "/api/v1/agent/tools",
        Some(fake_tok),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "unauthenticated");

    // Policy-only token rejected on /mcp, /api/v1/agent/tools, /api/v1/agent/steers/claim
    let (chat, run_id, run_tok) = env.start_running_chat().await;
    let mut conn = env.pool.acquire().await.unwrap();
    let (policy_tok, _) = issue_token(
        &mut conn,
        chat.agent_id,
        TOKEN_KIND_POLICY,
        "policy-hook",
        Some(run_id),
        None,
        None,
    )
    .await
    .unwrap();
    drop(conn);

    let (status, _, _) = send_req(
        &app,
        Method::POST,
        "/mcp",
        Some(&policy_tok),
        Some(json!({"jsonrpc":"2.0","id":1,"method":"ping"})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/steers/claim",
        Some(&policy_tok),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // GET /mcp -> 405 Method Not Allowed, DELETE /mcp -> 204 No Content
    let (status, _, _) = send_req(&app, Method::GET, "/mcp", Some(&run_tok), None, &[]).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);

    let (status, _, _) = send_req(&app, Method::DELETE, "/mcp", Some(&run_tok), None, &[]).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn mcp_initialize_list_call_batch_and_steers() {
    let Some(env) = TestEnv::new().await else {
        return;
    };
    let app = router(env.deps());
    let (chat, run_id, tok) = env.start_running_chat().await;

    // A spec frozen before Code Mode was removed still says `code_mode`; it
    // must not bring run_script back.
    env.set_run_spec(
        run_id,
        &spec_with_opts(&[("code_mode", "true")], &[("repo:read", Mode::Allowed)]),
    )
    .await;

    // 1. initialize
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/mcp",
        Some(&tok),
        Some(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(body["result"]["capabilities"]["tools"], json!({}));
    assert_eq!(body["result"]["serverInfo"]["name"], "vesper");
    assert_eq!(body["result"]["serverInfo"]["version"], "9.9.9-test");

    // 2. notifications/initialized (no id) -> 202 Accepted
    let (status, _, text) = send_req(
        &app,
        Method::POST,
        "/mcp",
        Some(&tok),
        Some(json!({"jsonrpc":"2.0","method":"notifications/initialized"})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(text.is_empty());

    // 3. Batch request: ping + tools/list
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/mcp",
        Some(&tok),
        Some(json!([
            {"jsonrpc":"2.0","id":"p","method":"ping"},
            {"jsonrpc":"2.0","id":"l","method":"tools/list"}
        ])),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let arr = body.as_array().expect("batch array");
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0]["id"], "p");
    assert_eq!(arr[0]["result"], json!({}));

    let listed: Vec<&str> = arr[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(listed.contains(&"whoami"));
    assert!(listed.contains(&"set_plan"));
    assert!(!listed.contains(&"run_script"));
    assert!(!listed.contains(&"search_tools"));

    // 4. tools/call whoami
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/mcp",
        Some(&tok),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "whoami", "arguments": {} }
        })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["result"].get("isError").is_none());
    let whoami_text = body["result"]["content"][0]["text"].as_str().unwrap();
    let whoami_json: Value = serde_json::from_str(whoami_text).unwrap();
    assert_eq!(whoami_json["chat_id"], chat.id.to_string());
    assert_eq!(whoami_json["session"], TOKEN_KIND_RUN);

    // 5. tools/call set_plan (valid & invalid)
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/mcp",
        Some(&tok),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "set_plan",
                "arguments": {
                    "steps": [
                        { "title": "Inspect transport", "status": "completed" },
                        { "title": "Run tests", "status": "in_progress" }
                    ]
                }
            }
        })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let plan_res: Value =
        serde_json::from_str(body["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(plan_res["steps"], 2);

    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/mcp",
        Some(&tok),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "set_plan",
                "arguments": { "steps": [{ "title": "Bad", "status": "bogus" }] }
            }
        })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], true);
    assert!(
        body["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("status must be")
    );

    // 6. tools/call search_tools: no longer a tool
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/mcp",
        Some(&tok),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "search_tools", "arguments": { "query": "whoami" } }
        })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], true);

    // 7. Queue a mid-turn chat steer and verify MCP tools/call appends it
    env.runs
        .steer_chat(env.ws, env.user, chat.id, "Please focus on error paths.")
        .await
        .unwrap();
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/mcp",
        Some(&tok),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": { "name": "whoami", "arguments": {} }
        })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let content = body["result"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 2);
    let steer_text = content[1]["text"].as_str().unwrap();
    assert!(steer_text.contains("<vesper_mid_turn_steer>"));
    assert!(steer_text.contains("Please focus on error paths."));
}

#[tokio::test]
async fn plan_mode_rejects_write_tools_but_keeps_reads_and_the_checklist() {
    let Some(env) = TestEnv::new().await else {
        return;
    };
    let app = router(env.deps());
    let (_chat, run_id, tok) = env.start_running_chat().await;
    env.set_run_spec(
        run_id,
        &spec_with_opts(&[(vesper_harness::agentdef::OPTION_PLAN_MODE, "true")], &[]),
    )
    .await;
    let call = |id: u64, name: &'static str, arguments: Value| {
        let app = app.clone();
        let tok = tok.clone();
        async move {
            let (status, body, _) = send_req(
                &app,
                Method::POST,
                "/mcp",
                Some(&tok),
                Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/call",
                    "params": { "name": name, "arguments": arguments }
                })),
                &[],
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            body
        }
    };
    let blocked = call(1, "save_memory", json!({"title": "t", "body": "b"})).await;
    assert_eq!(blocked["result"]["isError"], true);
    assert!(
        blocked["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("this chat is in Plan mode"),
        "{blocked}"
    );
    for (id, name, args) in [
        (2, "whoami", json!({})),
        (
            3,
            "set_plan",
            json!({"steps": [{"title": "Read the code", "status": "in_progress"}]}),
        ),
    ] {
        let body = call(id, name, args).await;
        let text = body["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(!text.contains("Plan mode"), "{name}: {body}");
    }

    // REST takes the same gate.
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tools/save_memory",
        Some(&tok),
        Some(json!({"title": "t", "body": "b"})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body["message"].as_str().unwrap().contains("Plan mode"));
}

#[tokio::test]
async fn aside_gating_rejects_write_tools_on_mcp_and_rest() {
    let Some(env) = TestEnv::new().await else {
        return;
    };
    let app = router(env.deps());
    let (_chat, run_id, tok) = env.start_running_chat().await;

    // Mark the run as an aside
    env.set_run_spec(run_id, &spec_with_opts(&[(OPTION_ASIDE, "true")], &[]))
        .await;

    // tools/list on aside omits write tools
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/mcp",
        Some(&tok),
        Some(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<&str> = body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"whoami"));
    assert!(!names.contains(&"set_plan"));

    // MCP tools/call set_plan -> isError: true ("aside, which only reads")
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/mcp",
        Some(&tok),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "set_plan", "arguments": { "steps": [] } }
        })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], true);
    assert!(
        body["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("isn't available in an aside, which only reads")
    );

    // REST POST /api/v1/agent/tools/set_plan -> 409 Conflict
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tools/set_plan",
        Some(&tok),
        Some(json!({ "steps": [] })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "conflict");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("isn't available in an aside")
    );

    // REST POST /api/v1/agent/tools/whoami still works in an aside!
    let (status, _, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tools/whoami",
        Some(&tok),
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Terminal chat run rejects even read-only tools with 409 Conflict
    sqlx::query("UPDATE runs SET state = 'completed' WHERE id = $1")
        .bind(run_id)
        .execute(&env.pool)
        .await
        .unwrap();
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tools/whoami",
        Some(&tok),
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("chat run is completed")
    );
}

fn listed_tools(body: &Value) -> Vec<String> {
    body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn chats_outside_spaces_get_the_quick_profile_and_a_move_offer() {
    let Some(env) = TestEnv::new().await else {
        return;
    };
    let app = router(env.deps());
    // start_chat files the chat under Chat (no Space), so the spec it
    // freezes is the outside-Space one: no rewriting here.
    let (chat, run_id, tok) = env.start_running_chat().await;
    assert!(chat.space_id.is_none());
    let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});

    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/mcp",
        Some(&tok),
        Some(list.clone()),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let names = listed_tools(&body);
    for kept in ["whoami", "list_spaces", "propose_chat_move", "save_memory"] {
        assert!(names.iter().any(|n| n == kept), "{kept} missing: {names:?}");
    }
    for gone in [
        "use_repository",
        "request_push",
        "run_subagent",
        "run_script",
        "search_tools",
    ] {
        assert!(!names.iter().any(|n| n == gone), "{gone} listed in Chat");
    }

    // A Space-only tool named directly is refused on both transports, with
    // the steer toward moving the chat.
    let call = json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": { "name": "use_repository", "arguments": { "repository": "o/r" } }
    });
    let (_, body, _) = send_req(&app, Method::POST, "/mcp", Some(&tok), Some(call), &[]).await;
    assert_eq!(body["result"]["isError"], true);
    let text = body["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("propose_chat_move"), "{text}");
    let (status, _, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tools/use_repository",
        Some(&tok),
        Some(json!({ "repository": "o/r" })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Proposing a move to a new Space returns the card; nothing moves.
    let (status, body, text) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tools/propose_chat_move",
        Some(&tok),
        Some(json!({ "new_space_name": "Vesper `dev`", "reason": "Code work on Vesper" })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(
        body["chat_block"],
        "```space-move\nnew: Vesper dev\nCode work on Vesper\n```"
    );
    let space_id: Option<Uuid> =
        sqlx::query_scalar("SELECT space_id FROM chat_sessions WHERE id = $1")
            .bind(chat.id)
            .fetch_one(&env.pool)
            .await
            .unwrap();
    assert!(space_id.is_none(), "proposing must not move the chat");

    // In a Space the profile is unchanged: the move tool is gone and the
    // Space's code tools are back.
    let space: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_spaces (workspace_id, user_id, name) VALUES ($1, $2, 'Vesper') \
         RETURNING id",
    )
    .bind(env.ws)
    .bind(env.user)
    .fetch_one(&env.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE chat_sessions SET space_id = $1 WHERE id = $2")
        .bind(space)
        .bind(chat.id)
        .execute(&env.pool)
        .await
        .unwrap();
    env.set_run_spec(
        run_id,
        &spec_with_opts(&[], &[("repo:read", Mode::Allowed)]),
    )
    .await;
    let (_, body, _) = send_req(&app, Method::POST, "/mcp", Some(&tok), Some(list), &[]).await;
    let names = listed_tools(&body);
    assert!(!names.iter().any(|n| n == "propose_chat_move"));
    assert!(names.iter().any(|n| n == "use_repository"), "{names:?}");
    let (status, _, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tools/propose_chat_move",
        Some(&tok),
        Some(json!({ "space_id": space })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
}

// A tool of a feature the workspace turned off is neither listed nor
// callable on either transport, while the chat's other tools, including
// other optional features', stay.
#[tokio::test]
async fn optional_features_off_hide_and_refuse_their_tools() {
    let Some(env) = TestEnv::new().await else {
        return;
    };
    // Stand-ins for the real domain tools, which register outside this crate.
    let mut reg = ToolRegistry::default_phase3a();
    reg.register_domain(
        [
            ("list_recordings", true),
            ("read_recording", true),
            ("search_transcripts", true),
            ("start_war_room", false),
            ("get_war_room_synthesis", true),
            ("list_eval_suites", true),
            ("run_eval", false),
            ("k8s_snapshot", true),
        ]
        .map(|(name, read_only)| {
            ToolDef::new(
                name,
                "Feature tool stand-in for recordings, war rooms, evals and clusters.",
                json!({ "type": "object", "properties": {} }),
                read_only,
                |_ctx, _args| async move { Ok(json!({ "ok": true })) },
            )
        }),
    );
    let app = router(env.deps().with_registry(reg));
    let (_chat, run_id, tok) = env.start_running_chat().await;
    env.set_run_spec(
        run_id,
        &spec_with_opts(
            &[(OPTION_FEATURES_OFF, "recorder,war_room")],
            &[("repo:read", Mode::Allowed)],
        ),
    )
    .await;

    let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
    let (_, body, _) = send_req(&app, Method::POST, "/mcp", Some(&tok), Some(list), &[]).await;
    let names = listed_tools(&body);
    for gone in [
        "start_war_room",
        "get_war_room_synthesis",
        "list_recordings",
        "search_transcripts",
    ] {
        assert!(!names.iter().any(|n| n == gone), "{gone} listed");
    }
    for kept in ["whoami", "run_eval", "k8s_snapshot"] {
        assert!(names.iter().any(|n| n == kept), "{kept} missing: {names:?}");
    }

    // Called anyway, it's refused with where to turn it on.
    let call = json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": { "name": "list_recordings", "arguments": {} }
    });
    let (_, body, _) = send_req(&app, Method::POST, "/mcp", Some(&tok), Some(call), &[]).await;
    assert_eq!(body["result"]["isError"], true);
    let text = body["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("Recorder") && text.contains("Settings → Workspace → Features"),
        "{text}"
    );
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tools/get_war_room_synthesis",
        Some(&tok),
        Some(json!({ "session_id": Uuid::nil() })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        body["message"].as_str().unwrap().contains("War Room"),
        "{body}"
    );
}

#[tokio::test]
async fn rest_tools_steers_claim_and_tool_policy() {
    let Some(env) = TestEnv::new().await else {
        return;
    };
    let app = router(env.deps());
    let (chat, run_id, tok) = env.start_running_chat().await;

    env.set_run_spec(
        run_id,
        &spec_with_opts(
            &[],
            &[("repo:read", Mode::Allowed), ("repo:write", Mode::Denied)],
        ),
    )
    .await;

    // 1. GET /api/v1/agent/tools
    let (status, body, _) = send_req(
        &app,
        Method::GET,
        "/api/v1/agent/tools",
        Some(&tok),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<&str> = body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"whoami"));
    assert!(names.contains(&"set_plan"));

    // 2. POST /api/v1/agent/tools/whoami
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tools/whoami",
        Some(&tok),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["chat_id"], chat.id.to_string());

    // 3. POST /api/v1/agent/tools/nonexistent -> 404
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tools/nonexistent",
        Some(&tok),
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "not_found");

    // 4. POST /api/v1/agent/steers/claim
    env.runs
        .steer_chat(env.ws, env.user, chat.id, "Check edge cases too")
        .await
        .unwrap();

    // With X-Vesper-Subagent-Job header -> does NOT drain parent steers
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/steers/claim",
        Some(&tok),
        None,
        &[("X-Vesper-Subagent-Job", &Uuid::new_v4().to_string())],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["steers"].as_array().unwrap().is_empty());
    assert_eq!(body["combined"], "");

    // Without subagent header -> claims the pending steer
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/steers/claim",
        Some(&tok),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["steers"].as_array().unwrap().len(), 1);
    assert_eq!(body["combined"], "Check edge cases too");

    // Second claim is empty
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/steers/claim",
        Some(&tok),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["steers"].as_array().unwrap().is_empty());

    // 5. POST /api/v1/agent/tool-policy with run token
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tool-policy",
        Some(&tok),
        Some(json!({ "tool": "Read", "input": { "file_path": "README.md" } })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["decision"], "allow");

    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tool-policy",
        Some(&tok),
        Some(json!({ "tool": "Edit", "input": { "file_path": "README.md" } })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["decision"], "deny");

    // 6. POST /api/v1/agent/tool-policy with policy-scoped token (allowed auth, denied without active job)
    let mut conn = env.pool.acquire().await.unwrap();
    let (policy_tok, _) = issue_token(
        &mut conn,
        chat.agent_id,
        TOKEN_KIND_POLICY,
        "policy-test",
        Some(run_id),
        None,
        None,
    )
    .await
    .unwrap();
    drop(conn);

    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tool-policy",
        Some(&policy_tok),
        Some(json!({ "tool": "Read", "input": {} })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["decision"], "deny");
    assert!(
        body["reason"]
            .as_str()
            .unwrap()
            .contains("Policy-scoped token requires an active subagent job")
    );

    // 7. Policy-scoped token WITH an active explorer subagent job allows Read and denies Edit
    let job_id: Uuid = sqlx::query_scalar(
        "INSERT INTO subagent_jobs (run_id, agent_type, role, prompt, status) \
         VALUES ($1, 'explorer', 'Codebase Explorer', 'find handlers', 'running') RETURNING id",
    )
    .bind(run_id)
    .fetch_one(&env.pool)
    .await
    .unwrap();
    let job_hdr = job_id.to_string();

    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tool-policy",
        Some(&policy_tok),
        Some(json!({ "tool": "Read", "input": { "file_path": "README.md" } })),
        &[("X-Vesper-Subagent-Job", &job_hdr)],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["decision"], "allow");

    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tool-policy",
        Some(&policy_tok),
        Some(json!({ "tool": "Edit", "input": { "file_path": "README.md" } })),
        &[("X-Vesper-Subagent-Job", &job_hdr)],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["decision"], "deny");
}

#[tokio::test]
async fn register_domain_tools_reach_the_full_profile_and_chats() {
    let Some(env) = TestEnv::new().await else {
        return;
    };

    // Register Phase 3b domain tools via ToolRegistry::register_domain:
    // 1. `search_knowledge` (in static CHAT_TOOLS & ASIDE_TOOLS allowlists)
    // 2. `domain_lookup` (custom read_only tool for the full profile)
    let mut reg = ToolRegistry::default_phase3a();
    reg.register_domain([
        ToolDef::new(
            "search_knowledge",
            "Search workspace knowledge pages.",
            json!({
                "type": "object",
                "properties": { "q": { "type": "string", "description": "Query string" } },
                "required": ["q"]
            }),
            true,
            |_ctx, args| async move {
                Ok(json!({ "hits": [args.get("q").cloned().unwrap_or(json!(""))] }))
            },
        ),
        ToolDef::new(
            "domain_lookup",
            "Custom domain read-only lookup.",
            json!({
                "type": "object",
                "properties": { "key": { "type": "string", "description": "Lookup key" } },
                "required": ["key"]
            }),
            true,
            |_ctx, args| async move {
                Ok(json!({ "found": true, "key": args.get("key").cloned().unwrap_or(Value::Null) }))
            },
        ),
    ]);
    let app = router(env.deps().with_registry(reg));

    // 1. Unmanaged main agent (`PROFILE_FULL`) can list & call custom domain tool directly
    let (_agent_id, unmanaged_tok) = env.create_unmanaged_main_agent_token("domain-tester").await;
    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tools/domain_lookup",
        Some(&unmanaged_tok),
        Some(json!({ "key": "beta" })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "found": true, "key": "beta" }));

    // 2. A chat run calls `search_knowledge` directly, and is refused the
    //    custom tool its allowlist doesn't name.
    let (_chat, run_id, chat_tok) = env.start_running_chat().await;
    env.set_run_spec(run_id, &spec_with_opts(&[], &[])).await;

    let (status, body, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tools/search_knowledge",
        Some(&chat_tok),
        Some(json!({ "q": "architecture" })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "hits": ["architecture"] }));

    let (status, _, _) = send_req(
        &app,
        Method::POST,
        "/api/v1/agent/tools/domain_lookup",
        Some(&chat_tok),
        Some(json!({ "key": "alpha" })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
}
