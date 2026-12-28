//! Integration tests for Eval Lab's real chat-turn executor across
//! Claude Code, Codex, and Antigravity.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_dev::evals::{
    ASSERT_CONTAINS, ASSERT_MAX_TOKENS, ASSERT_RUBRIC, Assertion, CreateSuiteInput, EvalCase,
    RunInput, Service as EvalsService,
};
use vesper_harness::agentdef::{
    HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX, is_eval_spec,
};
use vesper_harness::core::{TurnResult, Usage};
use vesper_mcp::{
    ApplicationServices, ApplicationServicesConfig, ChatTurnCaseExecutor, ChatTurnRubricJudge, Deps,
};
use vesper_realtime::hub::Hub;
use vesper_runner::engine::backend::Fake;
use vesper_runner::engine::chat::ChatTurnCode;
use vesper_runner::engine::chat_images::ChatImages;
use vesper_runner::engine::execution::Ctx;
use vesper_runner::engine::runner_lifecycle::{Config as RunnerConfig, Runner};
use vesper_runner::runs::{PURPOSE_CHAT, Service as RunsService, spec};
use vesper_runner::store::{runner as qr, runs as qs};

async fn seed_eval_env(pool: &PgPool) -> (Uuid, Uuid, Uuid) {
    let ws = Uuid::new_v4();
    let user = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces (id, name, slug) VALUES ($1, 'eval-real', $2)")
        .bind(ws)
        .bind(format!("eval-real-{}", &ws.to_string()[..8]))
        .execute(pool)
        .await
        .expect("insert workspace");
    sqlx::query(
        "INSERT INTO users (id, workspace_id, email, name, initials, password_hash) \
         VALUES ($1, $2, 'eval-real@test.local', 'Eval User', 'EU', 'x')",
    )
    .bind(user)
    .bind(ws)
    .execute(pool)
    .await
    .expect("insert user");
    let persona_id: Uuid = sqlx::query_scalar(
        "INSERT INTO personas (workspace_id, user_id, name, custom_instructions, is_default) \
         VALUES ($1, $2, 'Judy', 'Playful master engineer.', true) \
         RETURNING id",
    )
    .bind(ws)
    .bind(user)
    .fetch_one(pool)
    .await
    .expect("insert persona");
    (ws, user, persona_id)
}

fn test_runs_service(pool: PgPool) -> Arc<RunsService> {
    let mut runs_val = RunsService::new(pool);
    runs_val.require_harness_key = false;
    runs_val.model_discovery = Some(Arc::new(|harness, _key| {
        Box::pin(async move {
            let m = |id: &str| {
                Ok::<_, vesper_runner::chatmodels::DiscoverError>(vec![
                    vesper_runner::chatmodels::Model {
                        id: id.to_owned(),
                        label: id.to_owned(),
                        default: true,
                        efforts: vec!["low".into(), "medium".into(), "high".into()],
                        ..vesper_runner::chatmodels::Model::default()
                    },
                ])
            };
            match harness.as_str() {
                HARNESS_CLAUDE_CODE => m("claude-sonnet-4"),
                HARNESS_CODEX => m("gpt-5"),
                HARNESS_ANTIGRAVITY => m("gemini-2.5-pro"),
                _ => m("default"),
            }
        })
    }));
    Arc::new(runs_val)
}

fn test_runner(pool: PgPool) -> Runner {
    Runner::new(
        RunnerConfig {
            id: format!("eval-test-runner-{}", &Uuid::new_v4().to_string()[..8]),
            ..RunnerConfig::default()
        },
        pool,
        Arc::new(Fake::default()),
    )
}

struct SettleSpec {
    expected_harness: &'static str,
    expected_system_prompt_fragment: &'static str,
    reply_text: String,
    usage: Usage,
    is_error: bool,
    error_text: String,
    /// Tools the simulated harness reports calling, as `tool_call` events.
    tool_events: Vec<&'static str>,
}

/// Polls for a queued `purpose = 'chat'` run in `ws`, validates its frozen spec
/// and hidden chat state, and settles it through the real `Runner::finish_chat_turn`.
async fn settle_next_eval_turn(pool: PgPool, runner: Runner, ws: Uuid, want: SettleSpec) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let (run_id, turn_id) = loop {
        let found: Option<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT r.id, t.id \
             FROM runs r \
             JOIN run_turns t ON t.run_id = r.id \
             WHERE r.workspace_id = $1 AND r.state = 'queued' AND t.status = 'pending' \
             ORDER BY r.created_at ASC LIMIT 1",
        )
        .bind(ws)
        .fetch_optional(&pool)
        .await
        .expect("poll queued eval run");
        if let Some(pair) = found {
            break pair;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for queued eval run on harness {}",
            want.expected_harness
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    };

    sqlx::query("UPDATE runs SET state = 'running' WHERE id = $1")
        .bind(run_id)
        .execute(&pool)
        .await
        .expect("mark run running");
    sqlx::query("UPDATE run_turns SET status = 'running' WHERE id = $1")
        .bind(turn_id)
        .execute(&pool)
        .await
        .expect("mark turn running");

    let c = runner.load(run_id).await.expect("load eval run ctx");
    assert_eq!(c.run.purpose, PURPOSE_CHAT);
    assert_eq!(c.run.harness, want.expected_harness);

    let resolved = spec(&c.run).expect("decode resolved_spec");
    assert!(
        is_eval_spec(&resolved),
        "eval run must carry OPTION_EVAL in resolved_spec"
    );
    if !want.expected_system_prompt_fragment.is_empty() {
        assert!(
            resolved
                .instructions
                .contains(want.expected_system_prompt_fragment),
            "system_prompt missing from frozen spec instructions"
        );
    }

    let tools = c.run.chat_tool_names.clone().unwrap_or_default();
    assert!(
        !tools
            .iter()
            .any(|t| t == "run_script" || t == "search_tools"),
        "eval chats get no Code Mode tools: {tools:?}"
    );

    let (hidden, temporary): (bool, bool) =
        sqlx::query_as("SELECT hidden, temporary FROM chat_sessions WHERE current_run_id = $1")
            .bind(run_id)
            .fetch_one(&pool)
            .await
            .expect("load eval chat session");
    assert!(hidden, "eval chat must be hidden from chat lists");
    assert!(
        !temporary,
        "eval chat must not be temporary so memory/chat lookup benchmarks work"
    );

    let turn = qr::lock_turn(&pool, turn_id)
        .await
        .expect("lock turn")
        .expect("turn exists");
    assert!(
        !turn.input_message.contains("set_chat_title"),
        "eval turn must skip FIRST_TURN_NOTE auto-titling"
    );

    for tool in &want.tool_events {
        qs::add_run_event(&pool, run_id, "tool_call", &json!({ "tool": tool }))
            .await
            .expect("record tool call");
    }

    let res = TurnResult {
        final_text: want.reply_text,
        opening: "Checking workspace...".into(),
        usage: want.usage,
        is_error: want.is_error,
        error: want.error_text,
        ..TurnResult::default()
    };
    let code = if want.is_error { 1 } else { 0 };
    runner
        .finish_chat_turn(
            &Ctx::default(),
            &c,
            &turn,
            &res,
            code,
            None,
            None,
            ChatTurnCode::default(),
            ChatImages::default(),
        )
        .await;
}

#[tokio::test]
async fn real_chat_turn_executor_runs_claude_codex_and_antigravity_and_compares_runs() {
    let db = match vesper_db::testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return,
        Err(e) => panic!("testdb: {e}"),
    };
    let pool = db.pool.clone();
    let (ws, user, persona_id) = seed_eval_env(&pool).await;

    let runs = test_runs_service(pool.clone());
    let hub = Hub::new();

    // Verify Deps::new_with_services auto-wires ChatTurnCaseExecutor onto evals.
    let raw_services = Arc::new(ApplicationServices::new(ApplicationServicesConfig::new(
        pool.clone(),
    )));
    assert!(raw_services.evals.executor.is_none());
    let deps = Deps::new_with_services(pool.clone(), Arc::clone(&runs), hub.clone(), raw_services);
    assert!(
        deps.services.evals.executor.is_some(),
        "Deps::new_with_services must auto-wire ChatTurnCaseExecutor"
    );
    assert!(
        deps.services.evals.judge.is_some(),
        "Deps::new_with_services must auto-wire a rubric judge, or rubrics go ungraded"
    );

    let executor = Arc::new(
        ChatTurnCaseExecutor::new(pool.clone(), Arc::clone(&runs), Some(hub.clone()))
            .with_poll_interval(Duration::from_millis(15)),
    );
    let evals = EvalsService::new(pool.clone()).with_executor(executor);

    let suite = evals
        .create_suite(
            ws,
            user,
            CreateSuiteInput {
                name: "Multi-harness live eval".into(),
                description: "Verifies real chat-turn execution across all 3 harnesses".into(),
                cases: vec![EvalCase {
                    id: "case_live_1".into(),
                    name: "Cross-source synthesis".into(),
                    system_prompt: "Cite pages strictly with [[...]] links.".into(),
                    prompt: "Summarize recent decisions.".into(),
                    expected_output: "CANNED_DRY_RUN_OUTPUT".into(),
                    assertions: vec![
                        Assertion {
                            kind: ASSERT_CONTAINS.into(),
                            value: "## Findings".into(),
                            weight: 1.0,
                            ..Default::default()
                        },
                        Assertion {
                            kind: ASSERT_MAX_TOKENS.into(),
                            max: 2000.0,
                            weight: 1.0,
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                }],
            },
        )
        .await
        .expect("create suite");

    // 1. Dry-run still scores recorded expected_output without spawning a runner turn.
    let dry = evals
        .execute_run(
            ws,
            user,
            suite.id,
            RunInput {
                label: "dry".into(),
                harness: "dry-run".into(),
                ..Default::default()
            },
        )
        .await
        .expect("dry-run execute");
    assert_eq!(dry.case_results[0].output_text, "CANNED_DRY_RUN_OUTPUT");

    // 2. Real turns across all three harnesses, then a baseline/candidate
    //    comparison of the two Claude Code runs.
    let matrix = [
        (HARNESS_CLAUDE_CODE, "claude", "baseline", 1200, 200, 300, 4),
        (
            HARNESS_CLAUDE_CODE,
            "claude-code",
            "candidate",
            1000,
            700,
            150,
            1,
        ),
        (HARNESS_CODEX, "codex", "candidate", 900, 500, 140, 1),
        (HARNESS_ANTIGRAVITY, "agy", "candidate", 800, 400, 120, 1),
    ];

    let mut claude_baseline_run_id = None;
    let mut claude_candidate_run_id = None;

    for (canonical_harness, req_harness, arm, total_in, cached_in, out_tok, tool_calls) in matrix {
        let reply = format!("## Findings\nLive answer from {canonical_harness} ({arm})");
        let worker = tokio::spawn(settle_next_eval_turn(
            pool.clone(),
            test_runner(pool.clone()),
            ws,
            SettleSpec {
                expected_harness: canonical_harness,
                expected_system_prompt_fragment: "Cite pages strictly with [[...]] links.",
                reply_text: reply.clone(),
                usage: Usage {
                    input_tokens: total_in,
                    cached_tokens: cached_in,
                    output_tokens: out_tok,
                    tool_calls,
                    ..Usage::default()
                },
                is_error: false,
                error_text: String::new(),
                tool_events: vec!["search_knowledge", "read_page"],
            },
        ));

        let detail = evals
            .execute_run(
                ws,
                user,
                suite.id,
                RunInput {
                    label: format!("{canonical_harness}-{arm}"),
                    harness: req_harness.into(),
                    persona_id: Some(persona_id),
                    ..Default::default()
                },
            )
            .await
            .expect("execute real eval run");

        worker.await.expect("runner worker task");

        assert_eq!(detail.run.harness, canonical_harness);
        assert_eq!(detail.run.persona_id, Some(persona_id));
        assert_eq!(detail.run.status, "completed");
        assert_eq!(detail.case_results.len(), 1);

        let cr = &detail.case_results[0];
        assert!(cr.passed, "expected pass for {canonical_harness}: {cr:?}");
        assert_eq!(cr.output_text, reply);
        assert_ne!(cr.output_text, "CANNED_DRY_RUN_OUTPUT");
        assert_eq!(cr.input_tokens, total_in - cached_in);
        assert_eq!(cr.cache_read_tokens, cached_in);
        assert_eq!(cr.output_tokens, out_tok);
        assert!(cr.est_cost_usd > 0.0);
        assert_eq!(
            cr.tool_calls,
            ["search_knowledge", "read_page"],
            "the case must record the tools its turn called on {canonical_harness}"
        );

        let expected_cache_rate = cached_in as f64 / total_in as f64;
        assert!(
            (detail.run.summary.cache_hit_rate - expected_cache_rate).abs() < 1e-6,
            "cache_hit_rate mismatch for {canonical_harness}"
        );

        // Hidden eval chat session must be cleaned up immediately after completion.
        let remaining_chats: i64 =
            sqlx::query_scalar("SELECT count(*) FROM chat_sessions WHERE workspace_id = $1")
                .bind(ws)
                .fetch_one(&pool)
                .await
                .expect("count chats");
        assert_eq!(
            remaining_chats, 0,
            "eval chat session leaked after {canonical_harness} run"
        );

        if canonical_harness == HARNESS_CLAUDE_CODE {
            match arm {
                "baseline" => claude_baseline_run_id = Some(detail.run.id),
                _ => claude_candidate_run_id = Some(detail.run.id),
            }
        }
    }

    let cmp = evals
        .compare_runs(
            ws,
            user,
            claude_baseline_run_id.expect("baseline run"),
            claude_candidate_run_id.expect("candidate run"),
        )
        .await
        .expect("compare runs");
    assert!(
        cmp.total_tokens_delta < 0,
        "the candidate used fewer non-cached tokens than the baseline: {cmp:?}"
    );
    assert!(
        cmp.cache_hit_rate_delta > 0.0,
        "the candidate's cache hit rate is higher: {cmp:?}"
    );

    db.close().await;
}

#[tokio::test]
async fn real_chat_turn_executor_propagates_turn_failures_and_cleans_up() {
    let db = match vesper_db::testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return,
        Err(e) => panic!("testdb: {e}"),
    };
    let pool = db.pool.clone();
    let (ws, user, persona_id) = seed_eval_env(&pool).await;

    let runs = test_runs_service(pool.clone());
    let executor = Arc::new(
        ChatTurnCaseExecutor::new(pool.clone(), Arc::clone(&runs), None)
            .with_poll_interval(Duration::from_millis(15)),
    );
    let evals = EvalsService::new(pool.clone()).with_executor(executor);

    let suite = evals
        .create_suite(
            ws,
            user,
            CreateSuiteInput {
                name: "Failure suite".into(),
                description: String::new(),
                cases: vec![EvalCase {
                    id: "case_fail".into(),
                    name: "Failing turn".into(),
                    prompt: "Fail cleanly.".into(),
                    ..Default::default()
                }],
            },
        )
        .await
        .expect("create suite");

    let worker = tokio::spawn(settle_next_eval_turn(
        pool.clone(),
        test_runner(pool.clone()),
        ws,
        SettleSpec {
            expected_harness: HARNESS_CODEX,
            expected_system_prompt_fragment: "",
            reply_text: String::new(),
            usage: Usage::default(),
            is_error: true,
            error_text: "provider rate limit exceeded".into(),
            tool_events: Vec::new(),
        },
    ));

    let detail = evals
        .execute_run(
            ws,
            user,
            suite.id,
            RunInput {
                label: "fail-arm".into(),
                harness: HARNESS_CODEX.into(),
                persona_id: Some(persona_id),
                ..Default::default()
            },
        )
        .await
        .expect("execute run");

    worker.await.expect("worker task");

    assert_eq!(detail.run.summary.passed_cases, 0);
    assert_eq!(detail.run.summary.failed_cases, 1);
    assert!(!detail.case_results[0].passed);
    assert!(
        detail.case_results[0]
            .error_text
            .contains("provider rate limit exceeded"),
        "expected harness error text, got: {:?}",
        detail.case_results[0].error_text
    );

    let remaining_chats: i64 =
        sqlx::query_scalar("SELECT count(*) FROM chat_sessions WHERE workspace_id = $1")
            .bind(ws)
            .fetch_one(&pool)
            .await
            .expect("count chats");
    assert_eq!(remaining_chats, 0);

    db.close().await;
}

#[tokio::test]
async fn real_chat_turn_executor_timeout_cancels_run_and_cleans_up_chat() {
    let db = match vesper_db::testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return,
        Err(e) => panic!("testdb: {e}"),
    };
    let pool = db.pool.clone();
    let (ws, user, persona_id) = seed_eval_env(&pool).await;

    let runs = test_runs_service(pool.clone());
    let executor = Arc::new(
        ChatTurnCaseExecutor::new(pool.clone(), Arc::clone(&runs), None)
            .with_poll_interval(Duration::from_millis(20)),
    );
    let mut evals = EvalsService::new(pool.clone()).with_executor(executor);
    evals.case_timeout = Duration::from_millis(120);

    let suite = evals
        .create_suite(
            ws,
            user,
            CreateSuiteInput {
                name: "Timeout suite".into(),
                description: String::new(),
                cases: vec![EvalCase {
                    id: "case_timeout".into(),
                    name: "Stuck turn".into(),
                    prompt: "Nobody answers this.".into(),
                    ..Default::default()
                }],
            },
        )
        .await
        .expect("create suite");

    let detail = evals
        .execute_run(
            ws,
            user,
            suite.id,
            RunInput {
                label: "timeout-arm".into(),
                harness: HARNESS_ANTIGRAVITY.into(),
                persona_id: Some(persona_id),
                ..Default::default()
            },
        )
        .await
        .expect("execute run");

    assert_eq!(detail.run.summary.failed_cases, 1);
    assert_eq!(
        detail.case_results[0].error_text,
        "case execution timed out"
    );

    // Allow the Drop cleanup guard's spawned delete_chat task to complete.
    let cleanup_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let remaining: i64 =
            sqlx::query_scalar("SELECT count(*) FROM chat_sessions WHERE workspace_id = $1")
                .bind(ws)
                .fetch_one(&pool)
                .await
                .expect("count chats");
        let run_state: Option<String> = sqlx::query_scalar(
            "SELECT state FROM runs WHERE workspace_id = $1 ORDER BY created_at DESC LIMIT 1",
        )
        .bind(ws)
        .fetch_optional(&pool)
        .await
        .expect("run state");
        if remaining == 0 && run_state.as_deref() == Some("cancelled") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < cleanup_deadline,
            "timeout cleanup guard did not clean up chat={remaining}, run_state={run_state:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Verify we did not accidentally break JSON serialization of RunDetail.
    let serialized = json!(detail);
    assert_eq!(serialized["run"]["harness"], HARNESS_ANTIGRAVITY);

    db.close().await;
}

#[tokio::test]
async fn rubric_assertions_are_graded_by_a_judge_turn_and_ungraded_without_one() {
    let db = match vesper_db::testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return,
        Err(e) => panic!("testdb: {e}"),
    };
    let pool = db.pool.clone();
    let (ws, user, persona_id) = seed_eval_env(&pool).await;
    let runs = test_runs_service(pool.clone());
    let chat_turns = ChatTurnCaseExecutor::new(pool.clone(), Arc::clone(&runs), None)
        .with_poll_interval(Duration::from_millis(15));
    let evals = EvalsService::new(pool.clone())
        .with_executor(Arc::new(chat_turns.clone()))
        .with_judge(Arc::new(ChatTurnRubricJudge::new(chat_turns)));

    let suite = evals
        .create_suite(
            ws,
            user,
            CreateSuiteInput {
                name: "Rubric".into(),
                description: String::new(),
                cases: vec![EvalCase {
                    id: "case_rubric".into(),
                    name: "Capital".into(),
                    prompt: "What is the capital of France?".into(),
                    expected_output: "Paris.".into(),
                    assertions: vec![Assertion {
                        kind: ASSERT_RUBRIC.into(),
                        value: "Names Paris as the capital.".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
            },
        )
        .await
        .expect("create suite");

    // The case turn runs on Codex; the grading turn defaults to the same
    // harness and is settled second with a verdict.
    let worker = tokio::spawn({
        let pool = pool.clone();
        async move {
            let settle = |reply: &str, fragment: &'static str| SettleSpec {
                expected_harness: HARNESS_CODEX,
                expected_system_prompt_fragment: fragment,
                reply_text: reply.into(),
                usage: Usage {
                    input_tokens: 500,
                    output_tokens: 40,
                    ..Usage::default()
                },
                is_error: false,
                error_text: String::new(),
                tool_events: Vec::new(),
            };
            settle_next_eval_turn(
                pool.clone(),
                test_runner(pool.clone()),
                ws,
                settle("Paris.", ""),
            )
            .await;
            settle_next_eval_turn(
                pool.clone(),
                test_runner(pool.clone()),
                ws,
                settle(
                    "Correct.\n{\"passed\": true, \"score\": 0.9, \"reason\": \"Names Paris.\"}",
                    "grading an AI assistant's reply",
                ),
            )
            .await;
        }
    });
    let graded = evals
        .execute_run(
            ws,
            user,
            suite.id,
            RunInput {
                harness: "codex".into(),
                persona_id: Some(persona_id),
                ..Default::default()
            },
        )
        .await
        .expect("graded run");
    worker.await.expect("runner worker task");

    let cr = &graded.case_results[0];
    assert!(cr.passed, "the judge's verdict decides the rubric: {cr:?}");
    assert!(!cr.assertion_results[0].skipped);
    assert!((cr.score - 0.9).abs() < 1e-9, "{cr:?}");
    assert!(
        cr.assertion_results[0].detail.starts_with("judge codex"),
        "{cr:?}"
    );
    assert_eq!(graded.run.summary.ungraded_cases, 0);
    // The grading turn is billed to nobody's case and leaves no chat behind.
    assert_eq!(cr.input_tokens, 500);
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM chat_sessions WHERE workspace_id = $1")
            .bind(ws)
            .fetch_one(&pool)
            .await
            .expect("count chats");
    assert_eq!(remaining, 0, "grading chat leaked");

    // A dry run has no model to grade with: the rubric is ungraded, not passed.
    let dry = evals
        .execute_run(
            ws,
            user,
            suite.id,
            RunInput {
                harness: "dry-run".into(),
                ..Default::default()
            },
        )
        .await
        .expect("dry run");
    let cr = &dry.case_results[0];
    assert!(
        !cr.passed,
        "an ungraded rubric must not count as a pass: {cr:?}"
    );
    assert!(cr.assertion_results[0].skipped);
    assert_eq!(dry.run.summary.ungraded_cases, 1);
    assert_eq!(dry.run.summary.passed_cases, 0);

    db.close().await;
}
