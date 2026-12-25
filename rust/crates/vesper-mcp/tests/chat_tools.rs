//! DB-backed integration tests for Phase 0/1 chat, space, history, schedule,
//! local model, and Goal mode MCP tools.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_db::testdb;
use vesper_harness::agentdef::HARNESSES;
use vesper_mcp::error::McpError;
use vesper_mcp::{Deps, ToolContext, ToolRegistry};
use vesper_realtime::hub::Hub;
use vesper_runner::agents::store::Agent;
use vesper_runner::agents::tokens::Caller;
use vesper_runner::localmodel::Service as LocalModelService;
use vesper_runner::runs::Service as RunsService;
use vesper_runner::store::goal_wakes::change_wisp_settings;
use vesper_runner::store::learning;

#[path = "chat_tools/k8s.rs"]
mod k8s;
#[path = "chat_tools/mesh.rs"]
mod mesh;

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

        let _: Uuid = sqlx::query_scalar(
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

    async fn call(&self, tool: &str, args: Value) -> Result<Value, McpError> {
        self.call_with_deps(self.deps.clone(), Some(self.run_id), tool, args)
            .await
    }
}

#[test]
fn registry_has_expected_chat_tools_and_read_only_flags() {
    let reg = ToolRegistry::default_phase3a();
    let expected = [
        ("set_chat_title", false),
        ("generate_image", false),
        ("propose_persona", false),
        ("propose_persona_character", false),
        ("list_connectors", true),
        ("list_secret_names", true),
        ("list_spaces", true),
        ("propose_chat_move", true),
        ("create_space", false),
        ("create_scheduled_task", false),
        ("create_learning_module", false),
        ("search_chats", true),
        ("read_chat", true),
        ("list_turn_timings", true),
        ("list_scheduled_tasks", true),
        ("update_scheduled_task", false),
        ("delete_scheduled_task", false),
        ("list_local_models", true),
        ("send_channel_notification", false),
    ];
    for (name, read_only) in expected {
        let def = reg
            .get(name)
            .unwrap_or_else(|| panic!("missing tool {name}"));
        assert_eq!(def.read_only, read_only, "read_only mismatch for {name}");
        assert!(!def.description.is_empty(), "empty description for {name}");
        assert_eq!(def.input_schema["type"], "object", "schema for {name}");
    }
}

// Learn's "New module" hands off to a persona chat, so this tool is how the app
// makes every module: it must start scoping under the chat's persona.
#[tokio::test]
async fn create_learning_module_starts_scoping_with_the_chat_persona_as_tutor() {
    let Some(h) = Harness::new().await else {
        return;
    };
    let out = h
        .call(
            "create_learning_module",
            json!({"topic": "Postgres MVCC", "goal": "Debug bloat", "level": "some"}),
        )
        .await
        .unwrap();
    let id: Uuid = out["module_id"].as_str().unwrap().parse().unwrap();
    assert_eq!(out["state"], "scoping");
    assert_eq!(out["href"], format!("/learn/{id}"));
    assert!(
        out["tell_the_person"]
            .as_str()
            .unwrap()
            .contains("Don't describe the module as ready"),
        "{out}"
    );
    assert!(
        out["tell_the_person"]
            .as_str()
            .unwrap()
            .contains("card in this chat"),
        "{out}"
    );
    let (minutes, tutor, origin): (i32, Option<Uuid>, Option<Uuid>) = sqlx::query_as(
        "SELECT c.minutes_budget, s.persona_id, c.origin_chat_id FROM learning_courses c \
         JOIN chat_sessions s ON s.id = c.chat_id WHERE c.id = $1",
    )
    .bind(id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert_eq!(minutes, 60, "an unset budget defaults to an hour");
    assert_eq!(tutor, Some(h.persona));
    let calling_chat: Uuid =
        sqlx::query_scalar("SELECT id FROM chat_sessions WHERE current_run_id = $1")
            .bind(h.run_id)
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!(
        origin,
        Some(calling_chat),
        "the module's card belongs to the chat that started it, not its tutor chat"
    );

    // The card shows whether or not the reply links the module: while the
    // turn runs it has no reply to sit under, then it sits under that turn's
    // reply rather than whatever was said last.
    let listed =
        learning::list_learning_courses_for_origin_chat(&h.pool, calling_chat, h.ws, h.user)
            .await
            .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].course.id, id);
    assert_eq!(listed[0].course.origin_run_id, Some(h.run_id));
    assert_eq!(listed[0].message_id, None, "the turn hasn't replied yet");
    let reply: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_messages (session_id, seq, role, body_md, run_id) \
         SELECT $1, COALESCE(MAX(seq), 0) + 1, 'assistant', 'I started a test module for you.', $2 \
         FROM chat_messages WHERE session_id = $1 RETURNING id",
    )
    .bind(calling_chat)
    .bind(h.run_id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO chat_messages (session_id, seq, role, body_md) \
         SELECT $1, MAX(seq) + 1, 'assistant', 'A later reply from another turn.' \
         FROM chat_messages WHERE session_id = $1",
    )
    .bind(calling_chat)
    .execute(&h.pool)
    .await
    .unwrap();
    let listed =
        learning::list_learning_courses_for_origin_chat(&h.pool, calling_chat, h.ws, h.user)
            .await
            .unwrap();
    assert_eq!(listed[0].message_id, Some(reply));
}

#[tokio::test]
async fn wisp_opt_in_applies_to_all_registered_harnesses() {
    let Some(h) = Harness::new().await else {
        return;
    };
    let wisp_chat: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model)
         VALUES ($1, 'Existing Wisp', $2, $3, 'claude-code', 'sonnet') RETURNING id",
    )
    .bind(h.ws)
    .bind(h.user)
    .bind(h.agent.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    let wisp_id: Uuid = sqlx::query_scalar(
        "INSERT INTO goal_runs
            (workspace_id, chat_id, lifetime, surface, status, title, original_prompt, verifier_harness)
         VALUES ($1, $2, 'standing', 'wisp', 'waiting_wake', 'Check CI', 'Watch my PRs', 'codex')
         RETURNING id",
    )
    .bind(h.ws)
    .bind(wisp_chat)
    .fetch_one(&h.pool)
    .await
    .unwrap();

    let wisp_args = json!({"goal_id": wisp_id});
    let standing = json!({
        "mode": "contract",
        "title": "Watch CI",
        "lifetime": " Standing ",
        "character_svg": "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 64 64'><circle cx='32' cy='32' r='25'/></svg>",
        "instructions": "Check my open PRs in the desktop repository. Exclude drafts.",
        "placement":{"mode":"require","targets":["label:always-on"]},
        "notify_policy": "Only when CI fails",
        "wake_sources": [{"kind": "interval", "interval_sec": 3600}]
    });
    let mut revision = 0;
    for harness in HARNESSES {
        sqlx::query("UPDATE runs SET harness = $1 WHERE id = $2")
            .bind(harness)
            .bind(h.run_id)
            .execute(&h.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE chat_sessions SET harness = $1 WHERE current_run_id = $2")
            .bind(harness)
            .bind(h.run_id)
            .execute(&h.pool)
            .await
            .unwrap();

        let listed = h.call("list_wisps", json!({})).await.unwrap();
        assert_eq!(listed["enabled"], false, "{harness}");
        assert_eq!(listed["wisps"][0]["id"], json!(wisp_id), "{harness}");

        let update_err = h
            .call(
                "update_wisp_contract",
                json!({
                    "goal_id": wisp_id, "instructions": "Check twice."
                }),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(update_err, McpError::Forbidden(message) if message.contains("wisps_disabled")),
            "{harness}"
        );

        let err = h.call("propose_goal", standing.clone()).await.unwrap_err();
        assert!(
            matches!(err, McpError::Forbidden(message) if message.contains("wisps_disabled")),
            "{harness}"
        );
        let bounded = h
            .call(
                "propose_goal",
                json!({"mode": "contract", "title": "Fix CI", "criteria": [{"text": "CI passes"}]}),
            )
            .await
            .unwrap();
        assert_eq!(bounded["staged"], true, "{harness}");

        let slept = h.call("sleep_wisp", wisp_args.clone()).await.unwrap();
        assert_eq!(slept["status"], "paused_user", "{harness}");
        for args in [
            wisp_args.clone(),
            json!({"goal_id": wisp_id, "run_now": true, "note": "Check it now"}),
        ] {
            let err = h.call("wake_wisp", args).await.unwrap_err();
            assert!(
                matches!(err, McpError::Forbidden(message) if message.contains("wisps_disabled")),
                "{harness}"
            );
        }
        let listed = h.call("list_wisps", json!({})).await.unwrap();
        assert_eq!(listed["wisps"][0]["status"], "paused_user", "{harness}");

        let enabled_revision = change_wisp_settings(&h.pool, h.ws, h.user, true, revision)
            .await
            .unwrap()
            .unwrap();
        let listed = h.call("list_wisps", json!({})).await.unwrap();
        assert_eq!(listed["enabled"], true, "{harness}");
        let once=h.call("propose_goal",json!({"mode":"contract","title":"Check CI","one_shot_wisp":true,"notify_policy":"Report failures"})).await.unwrap();
        assert_eq!(once["proposal"]["draft_contract"]["surface"], "wisp");
        assert_eq!(once["proposal"]["draft_contract"]["lifetime"], "bounded");
        assert_eq!(once["proposal"]["draft_contract"]["max_spend_usd"], 1.);
        let drafted = h.call("propose_goal", standing.clone()).await.unwrap();
        assert_eq!(drafted["staged"], true, "{harness}");
        assert_eq!(
            drafted["proposal"]["draft_contract"]["lifetime"], "standing",
            "{harness}"
        );
        let contract = &drafted["proposal"]["draft_contract"];
        assert_eq!(contract["placement"], standing["placement"], "{harness}");
        assert_eq!(
            contract["original_prompt"], standing["instructions"],
            "{harness}"
        );
        assert_eq!(
            contract["character_svg"], standing["character_svg"],
            "{harness}"
        );
        let mut unsafe_art = standing.clone();
        unsafe_art["character_svg"] =
            json!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 64 64'><script/></svg>");
        assert!(
            h.call("propose_goal", unsafe_art).await.is_err(),
            "{harness}"
        );
        assert_eq!(contract["worker_speed"], "fast", "{harness}");
        assert_eq!(contract["criteria"], json!([]), "{harness}");
        assert_eq!(drafted["proposal"]["estimate"]["summary"], "", "{harness}");
        let edit = |args| {
            let caller = h.caller_for(Some(h.run_id));
            let deps = &h.deps;
            async move {
                vesper_mcp::transport::dispatch_tool(deps, &caller, "update_wisp_contract", args)
                    .await
            }
        };
        let before = h
            .deps
            .runs
            .get_goal_state_for_chat(h.ws, wisp_chat)
            .await
            .unwrap();
        let old = before.goal.unwrap();
        for invalid in [
            json!({"goal_id": wisp_id}),
            json!({"goal_id": wisp_id, "max_spend_usd": 999, "instructions": "Check CI"}),
            json!({"goal_id": wisp_id, "wake_sources": [{"kind": "interval", "interval_sec": 60}]}),
            json!({"goal_id": wisp_id, "wake_sources": [{"kind": "trigger", "trigger_kind": "webhook"}]}),
            json!({"goal_id": wisp_id, "wake_sources": [{"kind": "trigger", "trigger_kind": "pr_event", "filter": {"repository_contains": "scope"}}]}),
            json!({"goal_id": wisp_id, "notify_policy": {"channel": "external"}}),
        ] {
            assert_eq!(
                edit(invalid).await.unwrap_err().http_parts().0.as_u16(),
                422,
                "{harness}"
            );
        }
        let stale = edit(json!({"goal_id": wisp_id, "instructions": "Check only my open PRs."}))
            .await
            .unwrap();
        let stale_id = serde_json::from_value(stale["proposal"]["id"].clone()).unwrap();
        let updated = edit(json!({
            "goal_id": wisp_id,
            "instructions": format!("Check two consecutive CI failures for {harness}."),
            "wake_sources": [{"kind": "interval", "interval_sec": 600}],
            "placement":{"mode":"prefer","targets":["node:gke-0","label:os=linux"]},
            "notify_policy": "Ping only after two failures."
        }))
        .await
        .unwrap();
        let proposal = &updated["proposal"];
        let proposal_id = serde_json::from_value(proposal["id"].clone()).unwrap();
        assert_eq!(proposal["status"], "pending", "{harness}");
        assert_eq!(
            proposal["draft_contract"]["updates_goal_id"],
            json!(wisp_id),
            "{harness}"
        );

        let pending = h
            .deps
            .runs
            .get_goal_state_for_chat(h.ws, wisp_chat)
            .await
            .unwrap();
        let unchanged = pending.goal.unwrap();
        assert_eq!(unchanged.original_prompt, old.original_prompt, "{harness}");
        assert_eq!(unchanged.notify_policy, old.notify_policy, "{harness}");
        assert_eq!(
            pending.wake_sources.len(),
            before.wake_sources.len(),
            "{harness}"
        );

        let runs = &h.deps.runs;
        assert_eq!(
            runs.approve_wisp_contract_update(h.ws, h.user, wisp_id, stale_id)
                .await
                .unwrap_err()
                .response()
                .status,
            409,
            "{harness}"
        );
        assert_eq!(
            runs.approve_wisp_contract_update(h.ws, Uuid::new_v4(), wisp_id, proposal_id)
                .await
                .unwrap_err()
                .response()
                .status,
            404,
            "{harness}"
        );
        let create_id = serde_json::from_value(drafted["proposal"]["id"].clone()).unwrap();
        assert_eq!(
            runs.approve_wisp_contract_update(h.ws, h.user, wisp_id, create_id)
                .await
                .unwrap_err()
                .response()
                .status,
            409,
            "{harness}"
        );
        vesper_runner::store::goals::transition_goal_run_status(
            &h.pool,
            wisp_id,
            "verifying",
            "",
            "",
            &json!([]),
        )
        .await
        .unwrap();
        let busy = runs
            .approve_wisp_contract_update(h.ws, h.user, wisp_id, proposal_id)
            .await
            .unwrap_err();
        assert_eq!(busy.response().status, 409, "{harness}");
        assert!(busy.to_string().contains("check finishes"), "{harness}");
        vesper_runner::store::goals::transition_goal_run_status(
            &h.pool,
            wisp_id,
            "paused_user",
            "",
            "",
            &json!([]),
        )
        .await
        .unwrap();
        let (first, second) = tokio::join!(
            runs.approve_wisp_contract_update(h.ws, h.user, wisp_id, proposal_id),
            runs.approve_wisp_contract_update(h.ws, h.user, wisp_id, proposal_id)
        );
        let (approved, duplicate) = if first.is_ok() {
            (first, second)
        } else {
            (second, first)
        };
        let approved = approved.unwrap();
        assert_eq!(duplicate.unwrap_err().response().status, 409, "{harness}");
        assert_eq!(approved.id, wisp_id);
        assert_eq!(
            json!(approved.placement),
            proposal["draft_contract"]["placement"],
            "{harness}"
        );
        assert_eq!(approved.status, "paused_user", "{harness}");
        assert_eq!(
            json!(approved.original_prompt),
            proposal["draft_contract"]["original_prompt"],
            "{harness}"
        );
        assert_eq!(
            approved.notify_policy,
            json!({"text": "Ping only after two failures."}),
            "{harness}"
        );
        let after = runs.get_goal_state_for_chat(h.ws, wisp_chat).await.unwrap();
        assert_eq!(after.wake_sources.len(), 1, "{harness}");
        assert_eq!(after.wake_sources[0].interval_sec, 600, "{harness}");
        let source_id = after.wake_sources[0].id;
        let staged =
            edit(json!({"goal_id": wisp_id, "notify_policy": "Ping after three failures."}))
                .await
                .unwrap();
        let staged_id = serde_json::from_value(staged["proposal"]["id"].clone()).unwrap();
        sqlx::query(
            "UPDATE goal_runs SET original_prompt = 'Check only the main branch.' WHERE id = $1",
        )
        .bind(wisp_id)
        .execute(&h.pool)
        .await
        .unwrap();
        assert_eq!(
            runs.approve_wisp_contract_update(h.ws, h.user, wisp_id, staged_id)
                .await
                .unwrap_err()
                .response()
                .status,
            409,
            "{harness}"
        );
        let staged = edit(
            json!({"goal_id": wisp_id, "notify_policy": {"text": "Ping after three failures."}}),
        )
        .await
        .unwrap();
        let staged_id = serde_json::from_value(staged["proposal"]["id"].clone()).unwrap();
        let edited = runs
            .approve_wisp_contract_update(h.ws, h.user, wisp_id, staged_id)
            .await
            .unwrap();
        assert_eq!(
            edited.original_prompt, "Check only the main branch.",
            "{harness}"
        );
        assert_eq!(
            edited.notify_policy,
            json!({"text": "Ping after three failures."}),
            "{harness}"
        );
        let after = runs.get_goal_state_for_chat(h.ws, wisp_chat).await.unwrap();
        assert_eq!(after.wake_sources[0].id, source_id, "{harness}");
        let woken = h.call("wake_wisp", wisp_args.clone()).await.unwrap();
        assert_eq!(woken["status"], "waiting_wake", "{harness}");

        revision = change_wisp_settings(&h.pool, h.ws, h.user, false, enabled_revision)
            .await
            .unwrap()
            .unwrap();
    }
    let stopped = h.deps.runs.stop_goal_run(h.ws, wisp_id).await.unwrap();
    assert_eq!(stopped.status, "stopped");
    let listed = h
        .call("list_wisps", json!({"include_finished": true}))
        .await
        .unwrap();
    assert_eq!(listed["enabled"], false);
    assert_eq!(listed["wisps"][0]["status"], "stopped");
}

#[tokio::test]
async fn set_chat_title_names_once_and_respects_user_title() {
    let Some(h) = Harness::new().await else {
        return;
    };

    // Outside a chat run -> conflict.
    let err = h
        .call_with_deps(
            h.deps.clone(),
            None,
            "set_chat_title",
            json!({"title": "Hi"}),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::Conflict(_)));

    // Empty title -> invalid.
    let err = h
        .call("set_chat_title", json!({"title": "   "}))
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::App(_)));

    // First call on untitled chat applies and strips quotes/trailing period.
    let res = h
        .call(
            "set_chat_title",
            json!({"title": "  \"Rust   MCP Tools.\" "}),
        )
        .await
        .unwrap();
    assert_eq!(res["applied"], true);
    assert_eq!(res["title"], "Rust MCP Tools");

    // Second call does not overwrite the now-named chat.
    let res2 = h
        .call("set_chat_title", json!({"title": "Another Title"}))
        .await
        .unwrap();
    assert_eq!(res2["applied"], false);
    assert_eq!(res2["title"], "Rust MCP Tools");
    assert!(res2["reason"].as_str().unwrap().contains("already named"));
}

#[tokio::test]
async fn list_spaces_and_create_space_round_trip() {
    let Some(h) = Harness::new().await else {
        return;
    };

    let initial = h.call("list_spaces", json!({})).await.unwrap();
    let spaces = initial["spaces"].as_array().unwrap();
    assert_eq!(spaces.len(), 1);
    assert_eq!(spaces[0]["id"], h.space.to_string());
    assert_eq!(spaces[0]["name"], "Engineering");
    assert_eq!(spaces[0]["current"], true);
    assert_eq!(spaces[0]["href"], format!("/spaces/{}", h.space));

    let created = h
        .call(
            "create_space",
            json!({
                "name": "Health",
                "description": "Workouts and nutrition",
                "color": "teal",
                "instructions": "Be encouraging.",
                "space_memory": true
            }),
        )
        .await
        .unwrap();
    let new_id = created["space_id"].as_str().unwrap().to_owned();
    assert_eq!(created["name"], "Health");
    assert_eq!(created["href"], format!("/spaces/{new_id}"));
    assert!(
        created["tell_the_person"]
            .as_str()
            .unwrap()
            .contains("[Health]")
    );

    let after = h.call("list_spaces", json!({})).await.unwrap();
    let list = after["spaces"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert!(
        list.iter()
            .any(|s| s["name"] == "Health" && s.get("current").is_none())
    );
}

#[tokio::test]
async fn propose_chat_move_offers_an_existing_or_new_space_and_never_moves() {
    let Some(h) = Harness::new().await else {
        return;
    };
    // The harness chat is in Engineering: it has nowhere to move to.
    let err = h
        .call("propose_chat_move", json!({"space_id": h.space}))
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::Conflict(_)), "{err:?}");

    let run: Uuid = sqlx::query_scalar(
        "INSERT INTO runs (workspace_id, agent_id, mode, state, purpose, harness, model, resolved_spec) \
         VALUES ($1, $2, 'managed', 'running', 'chat', 'claude', 'sonnet', '{}'::jsonb) \
         RETURNING id",
    )
    .bind(h.ws)
    .bind(h.agent.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    let chat: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_sessions \
         (workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, persona_id) \
         VALUES ($1, 'Quick one', $2, $3, 'claude', 'sonnet', $4, 'running', $5) \
         RETURNING id",
    )
    .bind(h.ws)
    .bind(h.user)
    .bind(h.agent.id)
    .bind(run)
    .bind(h.persona)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    let call = |args: Value| h.call_with_deps(h.deps.clone(), Some(run), "propose_chat_move", args);

    let existing = call(json!({"space_id": h.space, "reason": "Fix\nthe build"}))
        .await
        .unwrap();
    assert_eq!(existing["space"], "Engineering");
    assert_eq!(
        existing["chat_block"],
        format!("```space-move\n{}\nFix the build\n```", h.space)
    );

    let fresh = call(json!({"new_space_name": "  Garden  "})).await.unwrap();
    assert_eq!(fresh["space"], "Garden");
    assert_eq!(fresh["chat_block"], "```space-move\nnew: Garden\n```");

    let dup = call(json!({"new_space_name": "engineering"}))
        .await
        .unwrap_err();
    assert!(
        matches!(&dup, McpError::Conflict(m) if m.contains(&h.space.to_string())),
        "{dup:?}"
    );
    let unknown = call(json!({"space_id": Uuid::new_v4()})).await.unwrap_err();
    assert!(matches!(unknown, McpError::NotFound(_)), "{unknown:?}");
    let both = call(json!({"space_id": h.space, "new_space_name": "Garden"}))
        .await
        .unwrap_err();
    assert!(matches!(both, McpError::InvalidArgument(_)), "{both:?}");

    let (space_id, spaces): (Option<Uuid>, i64) = sqlx::query_as(
        "SELECT (SELECT space_id FROM chat_sessions WHERE id = $1), \
                (SELECT count(*) FROM chat_spaces WHERE workspace_id = $2)",
    )
    .bind(chat)
    .bind(h.ws)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert!(space_id.is_none(), "proposing must not move the chat");
    assert_eq!(spaces, 1, "proposing must not create a Space");
}

#[tokio::test]
async fn search_chats_and_read_chat_enforce_persona_and_temporary_privacy() {
    let Some(h) = Harness::new().await else {
        return;
    };

    // Past chat with the same persona (Scout).
    let same_chat: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, state, persona_id) \
         VALUES ($1, 'Kubernetes Migration', $2, $3, 'claude', 'sonnet', 'idle', $4) \
         RETURNING id",
    )
    .bind(h.ws)
    .bind(h.user)
    .bind(h.agent.id)
    .bind(h.persona)
    .fetch_one(&h.pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO chat_messages (session_id, seq, role, body_md, persona_id) \
         VALUES ($1, 1, 'user', 'How should we migrate our kubernetes ingress controller?', NULL), \
                ($1, 2, 'assistant', 'Start with a canary kubernetes ingress deployment first.', $2)",
    )
    .bind(same_chat)
    .bind(h.persona)
    .execute(&h.pool)
    .await
    .unwrap();

    // Past chat with a different persona (Sage).
    let other_chat: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, state, persona_id) \
         VALUES ($1, 'Sage Kubernetes Notes', $2, $3, 'claude', 'sonnet', 'idle', $4) \
         RETURNING id",
    )
    .bind(h.ws)
    .bind(h.user)
    .bind(h.agent.id)
    .bind(h.other_persona)
    .fetch_one(&h.pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO chat_messages (session_id, seq, role, body_md, persona_id) \
         VALUES ($1, 1, 'user', 'Sage, remember our kubernetes helm values.', NULL)",
    )
    .bind(other_chat)
    .execute(&h.pool)
    .await
    .unwrap();

    // Default search (any_persona = false) returns only Scout's chat.
    let res = h
        .call("search_chats", json!({"query": "kubernetes"}))
        .await
        .unwrap();
    let hits = res["chats"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["chat_id"], same_chat.to_string());
    assert_eq!(hits[0]["persona"], "Scout");
    assert!(hits[0]["snippet"].as_str().unwrap().contains("**"));

    // Reading other_chat without any_persona fails with NotFound.
    let err = h
        .call("read_chat", json!({"chat_id": other_chat.to_string()}))
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::App(_)));

    // With any_persona = true, search returns both and read_chat opens other_chat.
    let res_any = h
        .call(
            "search_chats",
            json!({"query": "kubernetes", "any_persona": true}),
        )
        .await
        .unwrap();
    assert_eq!(res_any["chats"].as_array().unwrap().len(), 2);

    let read = h
        .call(
            "read_chat",
            json!({"chat_id": same_chat.to_string(), "around_seq": 2, "limit": 10}),
        )
        .await
        .unwrap();
    assert_eq!(read["title"], "Kubernetes Migration");
    let msgs = read["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[1]["persona"], "Scout");

    // Temporary chat refuses search_chats.
    let temp_run: Uuid = sqlx::query_scalar(
        "INSERT INTO runs (workspace_id, agent_id, mode, state, purpose, harness, model, resolved_spec) \
         VALUES ($1, $2, 'managed', 'running', 'chat', 'claude', 'sonnet', '{}'::jsonb) \
         RETURNING id",
    )
    .bind(h.ws)
    .bind(h.agent.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO chat_sessions \
         (workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, persona_id, temporary) \
         VALUES ($1, 'Temp', $2, $3, 'claude', 'sonnet', $4, 'running', $5, true)",
    )
    .bind(h.ws)
    .bind(h.user)
    .bind(h.agent.id)
    .bind(temp_run)
    .bind(h.persona)
    .execute(&h.pool)
    .await
    .unwrap();

    let err = h
        .call_with_deps(
            h.deps.clone(),
            Some(temp_run),
            "search_chats",
            json!({"query": "kubernetes"}),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::Conflict(_)));
}

#[tokio::test]
async fn scheduled_task_crud_lifecycle() {
    let Some(h) = Harness::new().await else {
        return;
    };

    // Create a daily prompt task (inherits chat's space when space is omitted).
    let created = h
        .call(
            "create_scheduled_task",
            json!({
                "name": "Morning Digest",
                "instructions": "Summarize open PRs.",
                "frequency": "daily",
                "at_time": "08:30",
                "timezone": "America/Los_Angeles"
            }),
        )
        .await
        .unwrap();
    let task_id = created["task_id"].as_str().unwrap().to_owned();
    assert_eq!(created["name"], "Morning Digest");
    assert_eq!(created["space"], "Engineering");
    assert_eq!(created["space_id"], h.space.to_string());
    assert!(created["next_run_at"].is_string());

    // List tasks.
    let listed = h.call("list_scheduled_tasks", json!({})).await.unwrap();
    let tasks = listed["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["task_id"], task_id);
    assert_eq!(tasks[0]["enabled"], true);
    assert_eq!(tasks[0]["at_time"], "08:30");
    let rev = tasks[0]["revision"].as_i64().unwrap();

    // Update: rename, pause, and clear space.
    let updated = h
        .call(
            "update_scheduled_task",
            json!({
                "task_id": task_id,
                "revision": rev,
                "name": "Paused Digest",
                "enabled": false,
                "space": ""
            }),
        )
        .await
        .unwrap();
    assert_eq!(updated["task"]["name"], "Paused Digest");
    assert_eq!(updated["task"]["enabled"], false);
    assert!(updated["task"].get("space_id").is_none());
    assert!(updated["task"]["revision"].as_i64().unwrap() > rev);

    // Stale revision is refused.
    let err = h
        .call(
            "update_scheduled_task",
            json!({
                "task_id": task_id,
                "revision": rev,
                "name": "Should Fail"
            }),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::App(_)));

    // Delete task.
    let deleted = h
        .call("delete_scheduled_task", json!({"task_id": task_id}))
        .await
        .unwrap();
    assert_eq!(deleted["state"], "deleted");

    let listed_after = h.call("list_scheduled_tasks", json!({})).await.unwrap();
    assert!(listed_after["tasks"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn list_local_models_reports_providers_and_privacy_lock() {
    let Some(h) = Harness::new().await else {
        return;
    };

    // Without LocalModelService configured -> conflict.
    let no_local_deps = Deps::new(h.pool.clone(), Arc::clone(&h.deps.runs), h.deps.hub.clone());
    let err = h
        .call_with_deps(
            no_local_deps,
            Some(h.run_id),
            "list_local_models",
            json!({}),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::Conflict(_)));

    // Lock the space to local_only and insert a local provider row.
    sqlx::query("UPDATE chat_spaces SET local_only = true WHERE id = $1")
        .bind(h.space)
        .execute(&h.pool)
        .await
        .unwrap();

    sqlx::query(
        "INSERT INTO local_model_providers \
         (workspace_id, name, kind, base_url, default_model, enabled, discovered_models_json) \
         VALUES ($1, 'Local Ollama', 'ollama', 'http://127.0.0.1:11434', 'llama3.2', true, \
                 '[{\"id\":\"llama3.2\",\"owned_by\":\"ollama\",\"context_window\":8192}]'::jsonb)",
    )
    .bind(h.ws)
    .execute(&h.pool)
    .await
    .unwrap();

    let res = h.call("list_local_models", json!({})).await.unwrap();
    assert_eq!(res["chat_local_only"], true);
    assert_eq!(res["local_only_source"], "space");
    let providers = res["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0]["name"], "Local Ollama");
    let models = res["models"].as_array().unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0]["model_id"], "llama3.2");
}

#[tokio::test]
async fn list_connectors_and_secret_names_work_in_chat() {
    let Some(h) = Harness::new().await else {
        return;
    };

    let conns = h.call("list_connectors", json!({})).await.unwrap();
    assert_eq!(conns["href"], "/settings?section=connectors");
    assert!(conns["connectors"].as_array().unwrap().is_empty());

    let secrets = h.call("list_secret_names", json!({})).await.unwrap();
    assert_eq!(secrets["href"], "/settings?section=secrets&tab=api");
    assert!(secrets["secrets"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn list_turn_timings_strips_other_titles_and_excludes_temp_and_other_users() {
    let Some(h) = Harness::new().await else {
        return;
    };

    assert!(vesper_mcp::tools::CHAT_TOOLS.contains(&"list_turn_timings"));
    assert!(vesper_mcp::tools::ASIDE_TOOLS.contains(&"list_turn_timings"));

    // Same-persona chat (Scout) should keep its title.
    let scout_run: Uuid = sqlx::query_scalar(
        "INSERT INTO runs (workspace_id, agent_id, mode, state, purpose, harness, model, resolved_spec) \
         VALUES ($1, $2, 'managed', 'completed', 'chat', 'codex', 'gpt-5', '{}'::jsonb) RETURNING id",
    )
    .bind(h.ws)
    .bind(h.agent.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, persona_id) \
         VALUES ($1, 'Scout Timing Chat', $2, $3, 'codex', 'gpt-5', $4, 'idle', $5)",
    )
    .bind(h.ws)
    .bind(h.user)
    .bind(h.agent.id)
    .bind(scout_run)
    .bind(h.persona)
    .execute(&h.pool)
    .await
    .unwrap();

    // Other-persona chat (Sage) must return timing data but strip chat_title.
    let sage_run: Uuid = sqlx::query_scalar(
        "INSERT INTO runs (workspace_id, agent_id, mode, state, purpose, harness, model, resolved_spec) \
         VALUES ($1, $2, 'managed', 'completed', 'chat', 'claude-code', 'sonnet', '{}'::jsonb) RETURNING id",
    )
    .bind(h.ws)
    .bind(h.agent.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, persona_id) \
         VALUES ($1, 'Private Sage Title', $2, $3, 'claude-code', 'sonnet', $4, 'idle', $5)",
    )
    .bind(h.ws)
    .bind(h.user)
    .bind(h.agent.id)
    .bind(sage_run)
    .bind(h.other_persona)
    .execute(&h.pool)
    .await
    .unwrap();

    // Temporary chat must be excluded completely.
    let temp_run: Uuid = sqlx::query_scalar(
        "INSERT INTO runs (workspace_id, agent_id, mode, state, purpose, harness, model, resolved_spec) \
         VALUES ($1, $2, 'managed', 'completed', 'chat', 'claude-code', 'sonnet', '{}'::jsonb) RETURNING id",
    )
    .bind(h.ws)
    .bind(h.agent.id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, persona_id, temporary) \
         VALUES ($1, 'Temp Timing', $2, $3, 'claude-code', 'sonnet', $4, 'idle', $5, true)",
    )
    .bind(h.ws)
    .bind(h.user)
    .bind(h.agent.id)
    .bind(temp_run)
    .bind(h.persona)
    .execute(&h.pool)
    .await
    .unwrap();

    for (rid, harness, mode, q, setup, ft) in [
        (scout_run, "codex", "prepared", 15, 250, 300),
        (sage_run, "claude-code", "opened", 80, 1400, 900),
        (temp_run, "claude-code", "opened", 5, 5, 5),
    ] {
        let mut payload = json!({
            "state": "turn_timing",
            "turn": 1,
            "harness": harness,
            "model": "sonnet",
            "effort": "low",
            "session_mode": mode,
            "warm_session": mode == "prepared",
            "resume": false,
            "executor": "node",
            "queue_wait_ms": q,
            "workspace_ms": setup,
            "setup_ms": setup,
            "first_text_ms": ft,
            "harness_ms": ft + 100,
            "node_total_ms": setup + ft + 100,
            "total_ms": q + setup + ft + 100,
        });
        if rid == sage_run {
            payload["workspace_ms"] = json!(200);
            payload["spawn_ms"] = json!(1200);
            payload["process_spawn_ms"] = json!(900);
            payload["open_session_ms"] = json!(280);
            payload["prepare_model_ms"] = json!(20);
        }
        sqlx::query("INSERT INTO run_events (run_id, type, payload) VALUES ($1, 'lifecycle', $2)")
            .bind(rid)
            .bind(payload)
            .execute(&h.pool)
            .await
            .unwrap();
    }

    let res = h.call("list_turn_timings", json!({})).await.unwrap();
    let turns = res["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(res["summary"]["count"], 2);
    assert_eq!(res["summary"]["warm_count"], 1);
    assert_eq!(res["summary"]["cold_count"], 1);

    let scout_row = turns
        .iter()
        .find(|t| t["run_id"] == scout_run.to_string())
        .unwrap();
    assert_eq!(scout_row["chat_title"], "Scout Timing Chat");
    assert_eq!(scout_row["send_to_first_text_ms"], 565);

    let sage_row = turns
        .iter()
        .find(|t| t["run_id"] == sage_run.to_string())
        .unwrap();
    assert_eq!(sage_row["persona"], "Sage");
    assert_eq!(sage_row["process_spawn_ms"], 900);
    assert_eq!(sage_row["open_session_ms"], 280);
    assert_eq!(sage_row["prepare_model_ms"], 20);
    assert!(scout_row.get("process_spawn_ms").is_none());
    assert!(sage_row.get("chat_title").is_none());
    assert_eq!(sage_row["send_to_first_text_ms"], 2380);

    // Filter by persona (case-insensitive).
    let sage_only = h
        .call("list_turn_timings", json!({"persona": "sage"}))
        .await
        .unwrap();
    assert_eq!(sage_only["turns"].as_array().unwrap().len(), 1);
    assert_eq!(sage_only["turns"][0]["run_id"], sage_run.to_string());

    // Invalid parameters are rejected.
    assert!(
        h.call("list_turn_timings", json!({"limit": 0}))
            .await
            .is_err()
    );
    assert!(
        h.call("list_turn_timings", json!({"chat_id": "not-a-uuid"}))
            .await
            .is_err()
    );
    assert!(
        h.call(
            "list_turn_timings",
            json!({"since": "2026-12-19T12:00:00Z", "until": "2026-12-19T11:00:00Z"})
        )
        .await
        .is_err()
    );
}
