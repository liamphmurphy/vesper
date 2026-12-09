#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_db::testdb;
use vesper_harness::agentdef::{HARNESS_CLAUDE_CODE, OPTION_EXPLORER, OPTION_SUBAGENTS, Resolved};
use vesper_mcp::error::McpError;
use vesper_mcp::{Deps, ToolContext, ToolRegistry};
use vesper_realtime::hub::Hub;
use vesper_runner::agents::assistant::ensure_assistant;
use vesper_runner::agents::store::Agent;
use vesper_runner::agents::tokens::Caller;
use vesper_runner::runs::chat::{ChatInput, ChatMessageInput};
use vesper_runner::runs::spaces::SpaceInput;
use vesper_runner::runs::{PURPOSE_CHAT, PURPOSE_SPACE_COORDINATOR, Service as RunsService};
use vesper_runner::store::chat as qchat;
use vesper_runner::store::runs::{self as qruns, CreateRunParams};
use vesper_runner::store::subagent_jobs::{
    self as qsub, CompleteSubagentJobParams, FailSubagentJobParams,
    SetSubagentJobWorktreeResultParams,
};

struct Env {
    deps: Deps,
    pool: PgPool,
    ws: Uuid,
    user: Uuid,
    agent: Agent,
    _db: testdb::TestDb,
}

async fn setup() -> Option<Env> {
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
    let mut conn = pool.acquire().await.unwrap();
    let agent = ensure_assistant(&mut conn, me.workspace_id).await.unwrap();
    drop(conn);

    let mut runs = RunsService::new(pool.clone());
    runs.poll = Some(Duration::from_millis(15));
    let deps = Deps::new(pool.clone(), Arc::new(runs), Hub::new());

    Some(Env {
        deps,
        pool,
        ws: me.workspace_id,
        user: me.id,
        agent,
        _db: db,
    })
}

impl Env {
    fn caller(&self, run_id: Option<Uuid>) -> Caller {
        Caller {
            agent: self.agent.clone(),
            token_id: Uuid::new_v4(),
            kind: "run".to_owned(),
            run_id,
        }
    }

    async fn call(&self, caller: Caller, tool: &str, args: Value) -> Result<Value, McpError> {
        let def = self
            .deps
            .registry
            .get(tool)
            .unwrap_or_else(|| panic!("tool {tool} not registered"));
        let ctx = ToolContext {
            deps: self.deps.clone(),
            caller,
            tool_name: tool.to_owned(),
        };
        (def.handler)(ctx, args).await
    }

    async fn create_run(&self, state: &str, purpose: &str, spec: &Resolved) -> Uuid {
        let run = qruns::create_run(
            &self.pool,
            &CreateRunParams {
                workspace_id: self.ws,
                agent_id: self.agent.id,
                mode: "managed".to_owned(),
                state: state.to_owned(),
                resolved_spec: serde_json::to_value(spec).unwrap(),
                definition_version_id: None,
                harness: spec.harness.clone(),
                model: spec.model.clone(),
                purpose: purpose.to_owned(),
            },
        )
        .await
        .unwrap()
        .unwrap();
        run.id
    }
}

fn default_spec(opts: &[(&str, &str)]) -> Resolved {
    let mut harness_options = BTreeMap::new();
    for (k, v) in opts {
        harness_options.insert((*k).to_owned(), (*v).to_owned());
    }
    Resolved {
        harness: HARNESS_CLAUDE_CODE.to_owned(),
        model: "claude-sonnet-4-6".to_owned(),
        harness_options,
        ..Resolved::default()
    }
}

#[test]
fn registry_metadata_and_read_only_flags() {
    let reg = ToolRegistry::default_phase3a();

    let expected = [
        ("run_subagent", false),
        ("run_subagents", false),
        ("list_space_threads", true),
        ("read_thread_digest", true),
        ("spawn_space_thread", false),
        ("steer_space_thread", false),
        ("update_space_thread_state", false),
        ("propose_space_memory", false),
    ];

    for (name, read_only) in expected {
        let tool = reg
            .get(name)
            .unwrap_or_else(|| panic!("missing tool {name}"));
        assert_eq!(tool.read_only, read_only, "read_only mismatch for {name}");
        assert!(!tool.description.is_empty(), "empty description for {name}");
        assert_eq!(tool.input_schema["type"], "object");
    }
}

#[tokio::test]
async fn subagent_validation_and_error_paths() {
    let Some(e) = setup().await else { return };

    // 1. No run_id -> conflict.
    let err = e
        .call(
            e.caller(None),
            "run_subagent",
            json!({"type": "explorer", "prompt": "find callers"}),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::Conflict(_)), "got {err:?}");

    // 2. Run not in running state -> conflict.
    let queued_run = e
        .create_run("queued", PURPOSE_CHAT, &default_spec(&[]))
        .await;
    let err = e
        .call(
            e.caller(Some(queued_run)),
            "run_subagent",
            json!({"type": "explorer", "prompt": "find callers"}),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::Conflict(_)), "got {err:?}");

    // 3. Subagents disabled -> conflict.
    let disabled_run = e
        .create_run(
            "running",
            PURPOSE_CHAT,
            &default_spec(&[(OPTION_SUBAGENTS, "false")]),
        )
        .await;
    let err = e
        .call(
            e.caller(Some(disabled_run)),
            "run_subagent",
            json!({"type": "helper", "prompt": "do task"}),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::Conflict(_)), "got {err:?}");

    // 4. Explorer disabled -> invalid on type.
    let no_explorer_run = e
        .create_run(
            "running",
            PURPOSE_CHAT,
            &default_spec(&[(OPTION_EXPLORER, "false")]),
        )
        .await;
    let err = e
        .call(
            e.caller(Some(no_explorer_run)),
            "run_subagent",
            json!({"type": "explorer", "prompt": "search"}),
        )
        .await
        .unwrap_err();
    assert!(err.mcp_message().contains("type:"), "got {err:?}");

    // 5. Running run with subagents enabled: test input validations.
    let run_id = e
        .create_run("running", PURPOSE_CHAT, &default_spec(&[]))
        .await;
    let c = e.caller(Some(run_id));

    // Missing prompt.
    let err = e
        .call(c.clone(), "run_subagent", json!({"type": "helper"}))
        .await
        .unwrap_err();
    assert!(err.mcp_message().contains("prompt"), "got {err:?}");

    // Unknown type.
    let err = e
        .call(
            c.clone(),
            "run_subagent",
            json!({"type": "wizard", "prompt": "magic"}),
        )
        .await
        .unwrap_err();
    assert!(
        err.mcp_message().contains("unknown subagent type"),
        "got {err:?}"
    );

    // Unknown tier.
    let err = e
        .call(
            c.clone(),
            "run_subagent",
            json!({"type": "helper", "tier": "turbo", "prompt": "go"}),
        )
        .await
        .unwrap_err();
    assert!(
        err.mcp_message().contains("unknown subagent tier"),
        "got {err:?}"
    );

    // Batch: empty tasks.
    let err = e
        .call(c.clone(), "run_subagents", json!({"tasks": []}))
        .await
        .unwrap_err();
    assert!(
        err.mcp_message().contains("at least one task"),
        "got {err:?}"
    );

    // Batch: > 20 tasks.
    let too_many: Vec<Value> = (0..21)
        .map(|i| json!({"type": "explorer", "prompt": format!("task {i}")}))
        .collect();
    let err = e
        .call(c.clone(), "run_subagents", json!({"tasks": too_many}))
        .await
        .unwrap_err();
    assert!(
        err.mcp_message().contains("at most 20 tasks"),
        "got {err:?}"
    );

    // Batch with one invalid item creates ZERO rows.
    let err = e
        .call(
            c.clone(),
            "run_subagents",
            json!({
                "tasks": [
                    {"type": "explorer", "prompt": "ok task"},
                    {"type": "helper", "prompt": "   "}
                ]
            }),
        )
        .await
        .unwrap_err();
    assert!(err.mcp_message().contains("tasks[1].prompt"), "got {err:?}");
    let jobs = qsub::list_subagent_jobs_for_run(&e.pool, run_id)
        .await
        .unwrap();
    assert!(jobs.is_empty(), "malformed batch must create zero rows");
}

#[tokio::test]
async fn run_subagent_completes_and_fails_cleanly() {
    let Some(e) = setup().await else { return };
    let run_id = e
        .create_run("running", PURPOSE_CHAT, &default_spec(&[]))
        .await;

    // Background worker simulates completing the first job (with worktree conflict metadata)
    // and failing the second job.
    let pool = e.pool.clone();
    let worker = tokio::spawn(async move {
        let mut handled = 0;
        while handled < 2 {
            if let Ok(Some(job)) = qsub::claim_next_subagent_job(&pool, run_id).await {
                if handled == 0 {
                    qsub::set_subagent_job_worktree_result(
                        &pool,
                        &SetSubagentJobWorktreeResultParams {
                            merge_status: "conflict".to_owned(),
                            files_changed: 2,
                            lines_added: 14,
                            lines_removed: 3,
                            conflict_files: json!(["src/lib.rs"]),
                            diff_patch: "@@ -1 +1 @@\n-old\n+new\n".to_owned(),
                            id: job.id,
                        },
                    )
                    .await
                    .unwrap();
                    qsub::complete_subagent_job(
                        &pool,
                        &CompleteSubagentJobParams {
                            result_text: "found 3 callers".to_owned(),
                            input_tokens: 120,
                            output_tokens: 45,
                            cached_tokens: 0,
                            cost_usd: None,
                            tool_calls: 4,
                            id: job.id,
                        },
                    )
                    .await
                    .unwrap();
                } else {
                    qsub::fail_subagent_job(
                        &pool,
                        &FailSubagentJobParams {
                            error: "sandbox crashed".to_owned(),
                            id: job.id,
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
                }
                handled += 1;
            } else {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    });

    // 1. Successful isolated helper.
    let res = e
        .call(
            e.caller(Some(run_id)),
            "run_subagent",
            json!({
                "type": "helper",
                "tier": "fast",
                "role": "Code Searcher",
                "reason": "Inspect callers before editing.",
                "prompt": "find callers of register",
                "isolated": true
            }),
        )
        .await
        .unwrap();

    assert_eq!(res["type"], "helper");
    assert_eq!(res["role"], "Code Searcher");
    assert_eq!(res["reason"], "Inspect callers before editing.");
    assert_eq!(res["requested_tier"], "fast");
    assert_eq!(res["isolated"], true);
    assert_eq!(res["result"], "found 3 callers");
    assert_eq!(res["tool_calls"], 4);
    assert_eq!(res["input_tokens"], 120);
    assert_eq!(res["output_tokens"], 45);
    assert_eq!(res["merge_status"], "conflict");
    assert_eq!(res["files_changed"], 2);
    assert_eq!(res["lines_added"], 14);
    assert_eq!(res["lines_removed"], 3);
    assert_eq!(res["conflict_files"], json!(["src/lib.rs"]));
    assert!(res["diff_patch"].as_str().unwrap().contains("+new"));

    // Verify subagent_queued lifecycle event was emitted.
    let events = qruns::list_run_events(&e.pool, run_id, 0).await.unwrap();
    assert!(
        events
            .iter()
            .any(|ev| ev.r#type == "lifecycle" && ev.payload["state"] == "subagent_queued"),
        "expected subagent_queued lifecycle event"
    );

    // 2. Failed subagent returns Conflict error with worker's message.
    let err = e
        .call(
            e.caller(Some(run_id)),
            "run_subagent",
            json!({"type": "explorer", "prompt": "will fail"}),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&err, McpError::Conflict(m) if m.contains("sandbox crashed")),
        "got {err:?}"
    );

    worker.await.unwrap();
}

#[tokio::test]
async fn run_subagents_batch_auto_isolates_helpers_and_preserves_order() {
    let Some(e) = setup().await else { return };
    let run_id = e
        .create_run("running", PURPOSE_CHAT, &default_spec(&[]))
        .await;

    let pool = e.pool.clone();
    let worker = tokio::spawn(async move {
        // Wait until all 3 jobs are queued, then finish them out of order (2, 0 fail, 1).
        loop {
            let jobs = qsub::list_subagent_jobs_for_run(&pool, run_id)
                .await
                .unwrap();
            if jobs.len() == 3 {
                // Verify batch_id is shared and 2 helpers auto-isolated while explorer is not.
                assert!(jobs[0].batch_id.is_some());
                assert_eq!(jobs[0].batch_id, jobs[1].batch_id);
                assert_eq!(jobs[1].batch_id, jobs[2].batch_id);
                assert!(jobs[0].isolated, "helper 0 should auto-isolate");
                assert!(jobs[1].isolated, "helper 1 should auto-isolate");
                assert!(!jobs[2].isolated, "explorer should not isolate");

                qsub::complete_subagent_job(
                    &pool,
                    &CompleteSubagentJobParams {
                        result_text: "explorer done".to_owned(),
                        id: jobs[2].id,
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
                qsub::fail_subagent_job(
                    &pool,
                    &FailSubagentJobParams {
                        error: "helper 0 boom".to_owned(),
                        id: jobs[0].id,
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
                qsub::complete_subagent_job(
                    &pool,
                    &CompleteSubagentJobParams {
                        result_text: "helper 1 done".to_owned(),
                        id: jobs[1].id,
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });

    let res = e
        .call(
            e.caller(Some(run_id)),
            "run_subagents",
            json!({
                "tasks": [
                    {"type": "helper", "role": "H0", "prompt": "edit a"},
                    {"type": "helper", "role": "H1", "prompt": "edit b"},
                    {"type": "explorer", "role": "E2", "prompt": "read c"}
                ]
            }),
        )
        .await
        .unwrap();

    let results = res["results"].as_array().unwrap();
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["index"], 0);
    assert_eq!(results[0]["status"], "failed");
    assert_eq!(results[0]["error"], "helper 0 boom");

    assert_eq!(results[1]["index"], 1);
    assert_eq!(results[1]["status"], "completed");
    assert_eq!(results[1]["result"], "helper 1 done");

    assert_eq!(results[2]["index"], 2);
    assert_eq!(results[2]["status"], "completed");
    assert_eq!(results[2]["result"], "explorer done");

    worker.await.unwrap();
}

#[tokio::test]
async fn coordinator_scoping_and_validation() {
    let Some(e) = setup().await else { return };

    // 1. No run_id -> conflict for all 6 coordinator tools.
    for tool in [
        "list_space_threads",
        "read_thread_digest",
        "spawn_space_thread",
        "steer_space_thread",
        "update_space_thread_state",
        "propose_space_memory",
    ] {
        let err = e.call(e.caller(None), tool, json!({})).await.unwrap_err();
        assert!(
            matches!(err, McpError::Conflict(_)),
            "{tool} with no run_id: {err:?}"
        );
    }

    // 2. Ordinary chat run (purpose != space_coordinator) -> conflict.
    let chat_run_id = e
        .create_run("running", PURPOSE_CHAT, &default_spec(&[]))
        .await;
    let err = e
        .call(e.caller(Some(chat_run_id)), "list_space_threads", json!({}))
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::Conflict(_)), "got {err:?}");

    // 3. space_coordinator run attached to a chat with no space_id -> conflict.
    let plain_chat = e
        .deps
        .runs
        .start_chat(
            e.ws,
            e.user,
            ChatInput {
                title: "No Space".to_owned(),
                no_repo: true,
                ..ChatInput::default()
            },
        )
        .await
        .unwrap();
    let orphan_coord_run = e
        .create_run("running", PURPOSE_SPACE_COORDINATOR, &default_spec(&[]))
        .await;
    sqlx::query("UPDATE chat_sessions SET current_run_id = $1 WHERE id = $2")
        .bind(orphan_coord_run)
        .bind(plain_chat.id)
        .execute(&e.pool)
        .await
        .unwrap();
    let err = e
        .call(
            e.caller(Some(orphan_coord_run)),
            "list_space_threads",
            json!({}),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&err, McpError::Conflict(m) if m.contains("attached to a space")),
        "got {err:?}"
    );
}

#[tokio::test]
async fn coordinator_tools_full_lifecycle() {
    let Some(e) = setup().await else { return };

    // Create a Space with Coordinator enabled.
    let sp = e
        .deps
        .runs
        .create_space(
            e.ws,
            e.user,
            SpaceInput {
                name: Some("Alpha".to_owned()),
                coordinator_enabled: Some(true),
                coordinator_max_parallel: Some(2),
                coordinator_thread_budget_tokens: Some(25_000),
                ..SpaceInput::default()
            },
        )
        .await
        .unwrap();
    let coord_chat_id = sp.coordinator_chat_id.unwrap();

    // Post a message to start a real space_coordinator run on the coordinator chat.
    let mut coord_msg = ChatMessageInput::default();
    coord_msg.body = "Coordinate work".to_owned();
    e.deps
        .runs
        .post_chat_message(e.ws, e.user, coord_chat_id, coord_msg)
        .await
        .unwrap();

    let coord_chat = qchat::get_chat_session(&e.pool, coord_chat_id, e.ws)
        .await
        .unwrap()
        .unwrap();
    let coord_run_id = coord_chat.current_run_id.unwrap();
    let coord_run = qruns::get_run(&e.pool, coord_run_id, e.ws)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(coord_run.purpose, PURPOSE_SPACE_COORDINATOR);

    let coord_caller = e.caller(Some(coord_run_id));

    // Validation checks on required chat_id.
    for (tool, args) in [
        ("read_thread_digest", json!({})),
        ("read_thread_digest", json!({"chat_id": Uuid::nil()})),
        ("steer_space_thread", json!({"message": "hi"})),
        ("update_space_thread_state", json!({"state": "resolved"})),
    ] {
        let err = e.call(coord_caller.clone(), tool, args).await.unwrap_err();
        assert!(
            err.mcp_message().contains("chat_id"),
            "{tool} expected chat_id error, got {err:?}"
        );
    }

    // 1. list_space_threads (empty initially).
    let list0 = e
        .call(coord_caller.clone(), "list_space_threads", json!({}))
        .await
        .unwrap();
    assert_eq!(list0["space_id"], sp.id.to_string());
    assert_eq!(list0["max_parallel"], 2);
    assert_eq!(list0["active_count"], 0);
    assert_eq!(list0["threads"].as_array().unwrap().len(), 0);

    // 2. spawn_space_thread.
    let spawned = e
        .call(
            coord_caller.clone(),
            "spawn_space_thread",
            json!({
                "title": "Audit auth middleware",
                "brief": "Check token expiry handling in transport.rs and report findings.",
                "no_repo": true,
                "tier": "fast"
            }),
        )
        .await
        .unwrap();
    let child_id = Uuid::parse_str(spawned["chat_id"].as_str().unwrap()).unwrap();
    assert_eq!(spawned["title"], "Audit auth middleware");
    assert_eq!(spawned["tier"], "fast");
    assert_eq!(spawned["coordinator_state"], "working");
    assert_eq!(spawned["token_budget_cap"], 25_000);

    // 3. list_space_threads now includes the child thread.
    let list1 = e
        .call(
            coord_caller.clone(),
            "list_space_threads",
            json!({"states": ["working"], "limit": 10}),
        )
        .await
        .unwrap();
    assert_eq!(list1["active_count"], 1);
    let threads = list1["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0]["chat_id"], child_id.to_string());
    assert_eq!(threads[0]["coordinator_state"], "working");

    // 4. read_thread_digest.
    let digest = e
        .call(
            coord_caller.clone(),
            "read_thread_digest",
            json!({
                "chat_id": child_id,
                "include_diff_stats": true,
                "tail_messages": 5
            }),
        )
        .await
        .unwrap();
    assert_eq!(digest["chat_id"], child_id.to_string());
    assert_eq!(digest["title"], "Audit auth middleware");
    assert_eq!(digest["coordinator_state"], "working");
    assert_eq!(digest["tainted"], false);
    assert_eq!(digest["tail_messages"].as_array().unwrap().len(), 1);

    // 5. steer_space_thread.
    let steered = e
        .call(
            coord_caller.clone(),
            "steer_space_thread",
            json!({
                "chat_id": child_id,
                "message": "Also check policy-token rejection on /mcp."
            }),
        )
        .await
        .unwrap();
    assert_eq!(steered["chat_id"], child_id.to_string());
    assert_eq!(steered["coordinator_state"], "working");
    assert!(
        steered["delivered"] == "steered" || steered["delivered"] == "queued",
        "unexpected delivered: {steered:?}"
    );

    // 6. update_space_thread_state -> resolved with note.
    let updated = e
        .call(
            coord_caller.clone(),
            "update_space_thread_state",
            json!({
                "chat_id": child_id,
                "state": "resolved",
                "resolution_note": "Verified token expiry and policy gating."
            }),
        )
        .await
        .unwrap();
    assert_eq!(updated["chat_id"], child_id.to_string());
    assert_eq!(updated["coordinator_state"], "resolved");
    assert_eq!(
        updated["resolution_note"],
        "Verified token expiry and policy gating."
    );

    // 7. propose_space_memory.
    let prop = e
        .call(
            coord_caller.clone(),
            "propose_space_memory",
            json!({
                "title": "Use mold linker in Linux builds",
                "fact": "Set -C link-arg=-fuse-ld=mold when building Rust crates on Linux.",
                "why": "Cuts incremental link times significantly."
            }),
        )
        .await
        .unwrap();
    assert!(Uuid::parse_str(prop["proposal_id"].as_str().unwrap()).is_ok());
    assert_eq!(prop["space_id"], sp.id.to_string());
    assert_eq!(prop["title"], "Use mold linker in Linux builds");
    assert_eq!(prop["state"], "pending");
    assert!(
        prop["tell_the_person"]
            .as_str()
            .unwrap()
            .contains("Use mold linker in Linux builds")
    );
}
