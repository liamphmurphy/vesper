//! DB-backed integration tests for the dev tools in `vesper_mcp::tools::dev_tools`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use uuid::Uuid;
use vesper_db::testdb;
use vesper_mcp::error::McpError;
use vesper_mcp::tools::dev_tools::DevToolsTiming;
use vesper_mcp::{Deps, ToolContext, ToolRegistry};
use vesper_realtime::hub::Hub;
use vesper_runner::agents::store::Agent;
use vesper_runner::agents::tokens::Caller;
use vesper_runner::personas::service as personas;
use vesper_runner::runs::Service as RunsService;
use vesper_runner::runs::chat::{ChatInput, ChatMessageInput};
use vesper_runner::store::chat_spaces::{CreateChatSpaceParams, create_chat_space};
use vesper_runner::store::models::ChatSession;
use vesper_runner::store::runs::set_run_state;

const TEST_REPO: &str = "https://github.com/acme/alpha.git";

struct TestEnv {
    deps: Deps,
    ws: Uuid,
    user: Uuid,
    _db: testdb::TestDb,
}

async fn setup_env() -> Option<TestEnv> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("testdb::new: {e}"),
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
    let hub = Hub::new();
    let deps = Deps::new(pool, runs, hub).with_dev_tools_timing(DevToolsTiming {
        codegraph_poll_interval: Duration::from_millis(10),
        codegraph_poll_timeout: Duration::from_secs(5),
        pr_gate_poll_interval: Duration::from_millis(10),
        pr_gate_infer_timeout: Duration::from_secs(5),
        pr_gate_run_timeout: Duration::from_secs(5),
        vm_dep_poll_interval: Duration::from_millis(10),
        vm_dep_approval_wait: Duration::from_secs(5),
        vm_dep_install_wait: Duration::from_secs(5),
    });

    Some(TestEnv {
        deps,
        ws: me.workspace_id,
        user: me.id,
        _db: db,
    })
}

impl TestEnv {
    async fn create_coding_chat(
        &self,
        code: bool,
        space_id: Option<Uuid>,
    ) -> (ChatSession, Caller) {
        let ps = personas::Service {
            pool: self.deps.pool.clone(),
        };
        let persona = ps
            .create(
                personas::Owner {
                    workspace_id: self.ws,
                    user_id: self.user,
                },
                &personas::NewInput {
                    name: format!("Coder-{}", Uuid::new_v4().simple()),
                    code: Some(code),
                    ..personas::NewInput::default()
                },
            )
            .await
            .unwrap();

        // Coding happens in a Space: without one, file the chat in a plain
        // Space with no settings of its own.
        let space_id = match space_id {
            Some(id) => id,
            None => sqlx::query_scalar(
                "INSERT INTO chat_spaces (workspace_id, user_id, name) \
                 VALUES ($1, $2, 'Code ' || gen_random_uuid()::text) RETURNING id",
            )
            .bind(self.ws)
            .bind(self.user)
            .fetch_one(&self.deps.pool)
            .await
            .unwrap(),
        };
        let mut msg = ChatMessageInput::default();
        msg.body = "work on acme/alpha".into();
        let chat = self
            .deps
            .runs
            .start_chat(
                self.ws,
                self.user,
                ChatInput {
                    title: "Dev Tools Test".into(),
                    persona_id: Some(persona.id),
                    space_id: Some(space_id),
                    message: Some(msg),
                    ..ChatInput::default()
                },
            )
            .await
            .unwrap();

        let run_id = chat.current_run_id.unwrap();
        set_run_state(&self.deps.pool, run_id, "running", None, None)
            .await
            .unwrap()
            .unwrap();

        let agent: Agent = sqlx::query_as("SELECT * FROM agents WHERE id = $1")
            .bind(chat.agent_id)
            .fetch_one(&self.deps.pool)
            .await
            .unwrap();

        let caller = Caller {
            agent,
            token_id: Uuid::new_v4(),
            kind: "run".to_owned(),
            run_id: Some(run_id),
        };
        (chat, caller)
    }

    async fn call(&self, caller: &Caller, tool_name: &str, args: Value) -> Result<Value, McpError> {
        let def = self
            .deps
            .registry
            .get(tool_name)
            .unwrap_or_else(|| panic!("tool {tool_name} not registered"));
        let ctx = ToolContext {
            deps: self.deps.clone(),
            caller: caller.clone(),
            tool_name: tool_name.to_owned(),
        };
        (def.handler)(ctx, args).await
    }
}

#[test]
fn dev_tools_registry_has_all_17_tools_with_expected_read_only_flags() {
    let reg = ToolRegistry::default_phase3a();
    let expected = [
        ("search_repositories", true),
        ("use_repository", false),
        ("request_push", false),
        ("get_pr_gate_config", true),
        ("infer_repo_gates", false),
        ("validate_gates_yaml", true),
        ("run_pr_gates", false),
        ("propose_pr_gate_settings", false),
        ("propose_execution_backend", false),
        ("request_packages", false),
        ("list_installed_packages", true),
        ("propose_space_packages", false),
        ("code_symbols", true),
        ("code_definition", true),
        ("code_callers", true),
        ("code_grep", true),
        ("code_search", true),
    ];
    for (name, read_only) in expected {
        let def = reg
            .get(name)
            .unwrap_or_else(|| panic!("missing tool {name}"));
        assert_eq!(def.read_only, read_only, "read_only mismatch for {name}");
        assert!(!def.description.is_empty(), "empty description for {name}");
        assert_eq!(def.input_schema["type"], "object", "schema for {name}");
    }
    let exec = reg.get("propose_execution_backend").unwrap();
    assert_eq!(
        exec.input_schema["properties"]["backend"]["enum"],
        json!(["host", "contained", "microvm"])
    );
    assert!(exec.description.contains("contained"));
}

#[tokio::test]
async fn search_and_use_repository_and_request_push() {
    let Some(env) = setup_env().await else {
        return;
    };
    let (chat, caller) = env.create_coding_chat(true, None).await;

    // Seed a saved repository source so search_repositories finds it.
    sqlx::query(
        "INSERT INTO repository_sources (workspace_id, user_id, kind, name) \
         VALUES ($1, $2, 'repository', $3)",
    )
    .bind(env.ws)
    .bind(env.user)
    .bind(TEST_REPO)
    .execute(&env.deps.pool)
    .await
    .unwrap();

    let search_out = env
        .call(&caller, "search_repositories", json!({ "query": "alpha" }))
        .await
        .unwrap();
    assert_eq!(search_out["matches"], 1);
    assert_eq!(search_out["has_more"], false);
    assert_eq!(search_out["repositories"][0]["url"], TEST_REPO);

    // Attach and select the repository via use_repository.
    let use_out = env
        .call(
            &caller,
            "use_repository",
            json!({ "repository": "acme/alpha" }),
        )
        .await
        .unwrap();
    assert_eq!(use_out["repo_url"], TEST_REPO);
    assert_eq!(use_out["directory"], ".vesper-run/repos/acme/alpha");
    assert!(
        use_out["setup_command"]
            .as_str()
            .unwrap()
            .contains("acme/alpha")
    );

    // request_push rejects invalid branch names.
    let bad_branch = env
        .call(
            &caller,
            "request_push",
            json!({
                "branch": "main",
                "title": "Add alpha feature"
            }),
        )
        .await;
    assert!(bad_branch.is_err());

    // request_push rejects skip_gates without skip_gates_reason.
    let bad_skip = env
        .call(
            &caller,
            "request_push",
            json!({
                "branch": "feat/alpha-one",
                "title": "Add alpha feature",
                "skip_gates": true
            }),
        )
        .await;
    assert!(bad_skip.is_err());

    // request_push stages a push request cleanly.
    let first = env
        .call(
            &caller,
            "request_push",
            json!({
                "branch": "feat/alpha-one",
                "title": "Add alpha feature",
                "body": "Implements alpha feature."
            }),
        )
        .await
        .unwrap();
    assert_eq!(first["state"], "staging");
    assert_eq!(first["repository"], TEST_REPO);
    assert_eq!(first["branch"], "feat/alpha-one");
    let first_id: Uuid = serde_json::from_value(first["request_id"].clone()).unwrap();

    // A second request_push on the same branch supersedes the first.
    let second = env
        .call(
            &caller,
            "request_push",
            json!({
                "branch": "feat/alpha-one",
                "title": "Add alpha feature v2"
            }),
        )
        .await
        .unwrap();
    assert_eq!(second["state"], "staging");
    let second_id: Uuid = serde_json::from_value(second["request_id"].clone()).unwrap();
    assert_ne!(first_id, second_id);

    let first_state: String =
        sqlx::query_scalar("SELECT state FROM push_requests WHERE id = $1 AND chat_id = $2")
            .bind(first_id)
            .bind(chat.id)
            .fetch_one(&env.deps.pool)
            .await
            .unwrap();
    assert_eq!(first_state, "declined");
}

#[tokio::test]
async fn get_pr_gate_config_and_validate_gates_yaml() {
    let Some(env) = setup_env().await else {
        return;
    };
    let (_chat, caller) = env.create_coding_chat(true, None).await;

    env.call(
        &caller,
        "use_repository",
        json!({ "repository": "acme/alpha" }),
    )
    .await
    .unwrap();

    let cfg = env
        .call(&caller, "get_pr_gate_config", json!({}))
        .await
        .unwrap();
    assert_eq!(cfg["total_gates"], 10);
    assert_eq!(cfg["catalog"]["gates"].as_array().unwrap().len(), 10);
    assert_eq!(cfg["catalog"]["presets"].as_array().unwrap().len(), 4);
    assert_eq!(cfg["repository_policy"]["repository"], TEST_REPO);
    assert_eq!(cfg["repository_policy"]["gate_storage"], "unset");
    assert_eq!(cfg["repository_policy"]["auto_push"], false);

    // Valid YAML with when_changed filter and forbidden_patterns dry-run.
    let yaml = r#"
version: 1
commands:
  tests:
    - name: rust-tests
      run: cargo test
      when_changed:
        - "rust/**"
forbidden_patterns:
  - name: no-debug-marker
    pattern: "DEBUG_FORBIDDEN_MARKER"
    message: "Remove debug marker before pushing"
"#;
    let valid_res = env
        .call(
            &caller,
            "validate_gates_yaml",
            json!({
                "yaml": yaml,
                "sample_paths": ["rust/src/lib.rs"],
                "sample_added_lines": ["let x = DEBUG_FORBIDDEN_MARKER;"]
            }),
        )
        .await
        .unwrap();
    assert_eq!(valid_res["valid"], true);
    assert!(
        valid_res["normalized_yaml"]
            .as_str()
            .unwrap()
            .contains("rust-tests")
    );
    assert_eq!(
        valid_res["matched_commands"]["tests"][0],
        "rust-tests: cargo test"
    );
    assert!(
        !valid_res["pattern_violations"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Invalid YAML returns valid: false with error message.
    let invalid_res = env
        .call(
            &caller,
            "validate_gates_yaml",
            json!({ "yaml": "version: 999\n" }),
        )
        .await
        .unwrap();
    assert_eq!(invalid_res["valid"], false);
    assert!(!invalid_res["error"].as_str().unwrap().is_empty());

    // Empty YAML returns validation error.
    let empty_res = env
        .call(&caller, "validate_gates_yaml", json!({ "yaml": "   " }))
        .await;
    assert!(empty_res.is_err());
}

#[tokio::test]
async fn get_pr_gate_config_merges_space_floor_policy() {
    let Some(env) = setup_env().await else {
        return;
    };
    let space = create_chat_space(
        &env.deps.pool,
        &CreateChatSpaceParams {
            workspace_id: env.ws,
            user_id: env.user,
            name: "Gated Space".into(),
            description: String::new(),
            color: "blue".into(),
            instructions: String::new(),
            persona_id: None,
            connector_ids: vec![],
            space_memory: false,
            vm_deps: None,
            pr_gates: Some(json!({ "preset": "standard", "build": true, "lint": true, "tests": true, "pr_contract": true, "clean_worktree": true, "diff_budget": true, "test_paired": true, "no_secrets_and_patterns": true })),
            default_backend: None,
            host_node_id: None,
            host_locked: None,
            host_approval_mode: None,
        },
    )
    .await
    .unwrap()
    .unwrap();

    // Persona has PR gates off, yet Space floor enforces Standard (8/10).
    let (_chat, caller) = env.create_coding_chat(true, Some(space.id)).await;
    let cfg = env
        .call(&caller, "get_pr_gate_config", json!({}))
        .await
        .unwrap();
    assert_eq!(cfg["space_id"], space.id.to_string());
    assert_eq!(cfg["space_name"], "Gated Space");
    assert_eq!(cfg["space_pr_gates"]["preset"], "standard");
    assert_eq!(cfg["persona_pr_gates"]["preset"], "off");
    assert_eq!(cfg["effective_pr_gates"]["preset"], "standard");
    assert_eq!(cfg["effective_pr_gates"]["build"], true);
    assert_eq!(cfg["enabled_count"], 8);

    // request_push enforces the Space floor's pr_contract even when persona gates are off.
    env.call(
        &caller,
        "use_repository",
        json!({ "repository": "acme/alpha" }),
    )
    .await
    .unwrap();
    let err = env
        .call(
            &caller,
            "request_push",
            json!({
                "branch": "feat/space-gate-check",
                "title": "Add Space PR gate test",
                "body": "missing required sections"
            }),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("PR quality gate failed"),
        "expected Space floor pr_contract failure, got: {err:?}"
    );
}

#[tokio::test]
async fn list_installed_packages_and_request_packages_round_trip() {
    let Some(env) = setup_env().await else {
        return;
    };

    // Create a Space with a pre-configured Nix package.
    let space = create_chat_space(
        &env.deps.pool,
        &CreateChatSpaceParams {
            workspace_id: env.ws,
            user_id: env.user,
            name: "Rust Toolchain".into(),
            description: String::new(),
            color: "blue".into(),
            instructions: String::new(),
            persona_id: None,
            connector_ids: vec![],
            space_memory: false,
            vm_deps: Some(json!({ "nix_packages": ["ripgrep"] })),
            pr_gates: None,
            default_backend: None,
            host_node_id: None,
            host_locked: None,
            host_approval_mode: None,
        },
    )
    .await
    .unwrap()
    .unwrap();

    // Put "jq" in the workspace approved toolbox.
    sqlx::query(
        "UPDATE workspaces SET vm_deps_config = jsonb_set(vm_deps_config, '{approved_toolbox}', '[\"jq\"]'::jsonb, true) WHERE id = $1",
    )
    .bind(env.ws)
    .execute(&env.deps.pool)
    .await
    .unwrap();

    let (chat, caller) = env.create_coding_chat(true, Some(space.id)).await;

    // Seed an already-granted package in chat_vm_grants.
    sqlx::query(
        "INSERT INTO chat_vm_grants (chat_id, kind, value, scope) VALUES ($1, 'nix_package', 'fd', 'toolbox')",
    )
    .bind(chat.id)
    .execute(&env.deps.pool)
    .await
    .unwrap();

    // 1. list_installed_packages reports installed grant, toolbox, and space packages.
    let listed = env
        .call(&caller, "list_installed_packages", json!({}))
        .await
        .unwrap();
    assert_eq!(listed["installed_packages"][0]["name"], "fd");
    assert_eq!(listed["space_name"], "Rust Toolchain");
    assert_eq!(listed["space_packages"], json!(["ripgrep"]));
    assert!(
        listed["approved_toolbox"]
            .as_array()
            .unwrap()
            .contains(&json!("jq"))
    );

    // 2. request_packages for already-installed package returns already_installed immediately.
    let already = env
        .call(
            &caller,
            "request_packages",
            json!({
                "packages": ["fd"],
                "reason": "Need fd to list files"
            }),
        )
        .await
        .unwrap();
    assert_eq!(already["status"], "already_installed");

    // 3. request_packages for a toolbox package auto-approves and waits for runner install.
    let pool = env.deps.pool.clone();
    let chat_id = chat.id;
    let runner_task = tokio::spawn(async move {
        for _ in 0..200 {
            let row: Option<(Uuid, String, String)> = sqlx::query_as(
                "SELECT id, state, decision_scope FROM vm_dependency_requests \
                 WHERE chat_id = $1 AND state = 'approved' LIMIT 1",
            )
            .bind(chat_id)
            .fetch_optional(&pool)
            .await
            .unwrap();
            if let Some((id, _state, scope)) = row {
                assert_eq!(scope, "toolbox");
                sqlx::query(
                    "UPDATE vm_dependency_requests \
                     SET state = 'installed', \
                         progress = $2::jsonb, \
                         completed_at = now() \
                     WHERE id = $1",
                )
                .bind(id)
                .bind(json!({
                    "duration_ms": 42,
                    "message": "Installed jq",
                    "packages": [{ "name": "jq", "status": "installed", "cache_state": "hit" }]
                }))
                .execute(&pool)
                .await
                .unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for approved vm_dependency_requests row");
    });

    let installed = env
        .call(
            &caller,
            "request_packages",
            json!({
                "packages": ["jq"],
                "reason": "Format JSON output"
            }),
        )
        .await
        .unwrap();
    runner_task.await.unwrap();
    assert_eq!(installed["status"], "installed");
    assert_eq!(installed["decision_scope"], "toolbox");
    assert_eq!(installed["packages"], json!(["jq"]));
    assert_eq!(installed["duration_ms"], 42);
}

#[tokio::test]
async fn codegraph_symbols_and_grep_round_trip() {
    let Some(env) = setup_env().await else {
        return;
    };
    let (_chat, caller) = env.create_coding_chat(true, None).await;
    let run_id = caller.run_id.unwrap();

    // Background worker answering codegraph_queries rows for this run.
    let pool = env.deps.pool.clone();
    let responder = tokio::spawn(async move {
        let mut answered = 0usize;
        for _ in 0..300 {
            let row: Option<(Uuid, String, Value)> = sqlx::query_as(
                "SELECT id, op, params FROM codegraph_queries \
                 WHERE run_id = $1 AND status = 'queued' \
                 ORDER BY created_at, id LIMIT 1",
            )
            .bind(run_id)
            .fetch_optional(&pool)
            .await
            .unwrap();
            if let Some((id, op, params)) = row {
                let result = match op.as_str() {
                    "symbols" => {
                        assert_eq!(params["query"], "Runner");
                        assert_eq!(params["path_prefix"], "rust/crates");
                        assert_eq!(params["exported_only"], true);
                        json!({
                            "commit": "abc123",
                            "dirty_files": 0,
                            "cache_hit": true,
                            "total": 1,
                            "symbols": [{ "name": "Runner", "kind": "struct", "path": "rust/crates/vesper-runner/src/lib.rs" }]
                        })
                    }
                    "grep" => {
                        assert_eq!(params["pattern"], "ToolRegistry");
                        assert_eq!(params["literal"], true);
                        assert_eq!(params["path_prefix"], "rust/crates/vesper-mcp");
                        json!({
                            "total": 1,
                            "groups": [{ "path": "rust/crates/vesper-mcp/src/lib.rs", "hits": [{ "line": 87, "snippet": "pub struct ToolRegistry {" }] }]
                        })
                    }
                    other => panic!("unexpected op {other}"),
                };
                sqlx::query(
                    "UPDATE codegraph_queries \
                     SET status = 'completed', result = $2::jsonb, completed_at = now() \
                     WHERE id = $1",
                )
                .bind(id)
                .bind(&result)
                .execute(&pool)
                .await
                .unwrap();
                answered += 1;
                if answered == 2 {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out answering codegraph_queries (answered {answered}/2)");
    });

    let symbols_out = env
        .call(
            &caller,
            "code_symbols",
            json!({
                "query": "Runner",
                "path": "rust/crates",
                "exported_only": true,
                "limit": 10
            }),
        )
        .await
        .unwrap();
    assert_eq!(symbols_out["total"], 1);
    assert_eq!(symbols_out["symbols"][0]["name"], "Runner");

    let grep_out = env
        .call(
            &caller,
            "code_grep",
            json!({
                "pattern": "ToolRegistry",
                "literal": true,
                "path": "rust/crates/vesper-mcp"
            }),
        )
        .await
        .unwrap();
    assert_eq!(grep_out["total"], 1);
    assert_eq!(grep_out["groups"][0]["hits"][0]["line"], 87);

    responder.await.unwrap();

    // Missing required symbol/pattern returns validation error before querying Postgres.
    assert!(
        env.call(&caller, "code_definition", json!({ "symbol": "  " }))
            .await
            .is_err()
    );
    assert!(
        env.call(&caller, "code_grep", json!({ "pattern": "" }))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn run_pr_gates_returns_remote_failing_check_receipts_and_errors_on_infra_fault() {
    let Some(env) = setup_env().await else {
        return;
    };
    let (_chat, caller) = env.create_coding_chat(true, None).await;
    let run_id = caller.run_id.unwrap();

    sqlx::query(
        "INSERT INTO repository_sources (workspace_id, user_id, kind, name) \
         VALUES ($1, $2, 'repository', $3)",
    )
    .bind(env.ws)
    .bind(env.user)
    .bind(TEST_REPO)
    .execute(&env.deps.pool)
    .await
    .unwrap();
    env.call(
        &caller,
        "use_repository",
        json!({ "repository": "acme/alpha" }),
    )
    .await
    .unwrap();

    // 1. Remote zero-DB node settles a failing check with status='failed' and result.checks:
    // run_pr_gates must return those structured receipts instead of stripping the check logs.
    let pool = env.deps.pool.clone();
    let responder = tokio::spawn(async move {
        for _ in 0..200 {
            let row: Option<(Uuid,)> = sqlx::query_as(
                "SELECT id FROM pr_gate_jobs WHERE run_id = $1 AND status = 'queued' LIMIT 1",
            )
            .bind(run_id)
            .fetch_optional(&pool)
            .await
            .unwrap();
            if let Some((id,)) = row {
                sqlx::query(
                    "UPDATE pr_gate_jobs \
                     SET status = 'failed', \
                         result = $2::jsonb, \
                         error = 'PR gates failed: rust-lint', \
                         completed_at = now() \
                     WHERE id = $1",
                )
                .bind(id)
                .bind(json!({
                    "passed": false,
                    "checks": [{
                        "name": "rust-lint",
                        "passed": false,
                        "exit_code": 101,
                        "duration_ms": 420,
                        "output": "error: unused variable `x`"
                    }]
                }))
                .execute(&pool)
                .await
                .unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for pr_gate_jobs row");
    });

    let gate_out = env
        .call(&caller, "run_pr_gates", json!({}))
        .await
        .expect("failing check receipts returned as structured result");
    responder.await.unwrap();
    assert_eq!(gate_out["passed"], false);
    assert_eq!(
        gate_out["checks"][0]["output"],
        "error: unused variable `x`"
    );

    // 2. An infrastructure fault (status='failed' with null result) still surfaces as an error.
    let pool = env.deps.pool.clone();
    let responder_err = tokio::spawn(async move {
        for _ in 0..200 {
            let row: Option<(Uuid,)> = sqlx::query_as(
                "SELECT id FROM pr_gate_jobs WHERE run_id = $1 AND status = 'queued' LIMIT 1",
            )
            .bind(run_id)
            .fetch_optional(&pool)
            .await
            .unwrap();
            if let Some((id,)) = row {
                sqlx::query(
                    "UPDATE pr_gate_jobs \
                     SET status = 'failed', \
                         error = 'workspace directory does not exist', \
                         completed_at = now() \
                     WHERE id = $1",
                )
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for second pr_gate_jobs row");
    });

    let err = env
        .call(&caller, "run_pr_gates", json!({}))
        .await
        .expect_err("infra failure without receipts must error");
    responder_err.await.unwrap();
    assert!(
        err.to_string()
            .contains("workspace directory does not exist")
    );
}
