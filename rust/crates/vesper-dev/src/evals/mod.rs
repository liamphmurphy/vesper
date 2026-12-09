//! Port of `server/internal/evals`.
//!
//! Agent Eval, Replay & Harness Benchmark Lab: deterministic and rubric-based
//! assertion scoring, model cost estimation, regression comparison across runs,
//! built-in presets, and Postgres-backed suite/run execution.

pub mod presets;
pub mod scorer;
pub mod service;

pub use presets::{
    CODE_MODE_BENCHMARK_SUITE_NAME, PRESET_ID_CODE_MODE_BENCHMARK, PresetSummary, SuitePreset,
    builtin_preset_summaries, code_mode_benchmark_preset, lookup_preset,
};
pub use scorer::{
    ASSERT_CONTAINS, ASSERT_EXACT, ASSERT_JSON_PATH_EQUALS, ASSERT_JSON_VALID,
    ASSERT_MAX_LATENCY_MS, ASSERT_MAX_LENGTH, ASSERT_MAX_TOKENS, ASSERT_MIN_LENGTH,
    ASSERT_NOT_CONTAINS, ASSERT_REGEX, ASSERT_RUBRIC, ASSERT_WORD_COUNT_RANGE, Assertion,
    AssertionResult, CaseComparison, CaseMetrics, CaseResult, EvalCase, JudgeOutcome, RubricJudge,
    Run, RunComparison, RunDetail, RunSummary, STATUS_IMPROVED, STATUS_NEW_CASE, STATUS_REGRESSED,
    STATUS_REMOVED_CASE, STATUS_UNCHANGED, compare_run_results, compute_run_summary,
    estimate_cost_usd, evaluate_assertions,
};
pub use service::{
    CaseExecutor, CreateSuiteInput, ExecRequest, ExecResponse, RunInput, Service, Suite,
    UpdateSuiteInput,
};

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[tokio::test]
    async fn evaluate_assertions_deterministic_and_json_path() {
        let output = r#"{"status":"ok","items":[{"name":"alpha"}]}"#;
        let metrics = CaseMetrics {
            latency_ms: 250,
            input_tokens: 100,
            output_tokens: 50,
            cache_read_tokens: 20,
        };
        let assertions = vec![
            Assertion {
                kind: ASSERT_JSON_VALID.into(),
                ..Default::default()
            },
            Assertion {
                kind: ASSERT_JSON_PATH_EQUALS.into(),
                path: "$.items.0.name".into(),
                value: "alpha".into(),
                ..Default::default()
            },
            Assertion {
                kind: ASSERT_MAX_LATENCY_MS.into(),
                max: 500.0,
                ..Default::default()
            },
            Assertion {
                kind: ASSERT_MAX_TOKENS.into(),
                max: 200.0,
                ..Default::default()
            },
            Assertion {
                kind: ASSERT_RUBRIC.into(),
                value: "helpful".into(),
                ..Default::default()
            },
        ];
        let (passed, score, res) = evaluate_assertions(output, metrics, &assertions, None).await;
        assert!(passed);
        assert!((score - 1.0).abs() < 1e-9);
        assert_eq!(res.len(), 5);
        assert!(res[4].skipped);
    }

    #[test]
    fn estimate_cost_usd_pricing() {
        assert_eq!(estimate_cost_usd("local", "qwen", 1000, 1000, 0), 0.0);
        let cost = estimate_cost_usd("claude", "claude-sonnet-4-5", 1_000_000, 1_000_000, 0);
        assert!((cost - 18.0).abs() < 1e-6);
    }

    #[tokio::test]
    async fn db_preset_install_execute_and_compare_roundtrip() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb: {e}"),
        };
        let ws_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        sqlx::query("INSERT INTO workspaces (id, name, slug) VALUES ($1, 'eval-ws', 'eval-ws')")
            .bind(ws_id)
            .execute(&db.pool)
            .await
            .expect("insert ws");
        sqlx::query(
            "INSERT INTO users (id, workspace_id, email, name, initials, password_hash) VALUES ($1, $2, 'eval@test.local', 'Eval', 'EV', 'x')",
        )
        .bind(user_id)
        .bind(ws_id)
        .execute(&db.pool)
        .await
        .expect("insert user");

        let svc = Service::new(db.pool.clone());
        let (suite, created) = svc
            .install_preset(ws_id, user_id, PRESET_ID_CODE_MODE_BENCHMARK)
            .await
            .expect("install preset");
        assert!(created);
        assert_eq!(suite.cases.len(), 5);

        let (suite2, created2) = svc
            .install_preset(ws_id, user_id, PRESET_ID_CODE_MODE_BENCHMARK)
            .await
            .expect("install preset idempotent");
        assert!(!created2);
        assert_eq!(suite2.id, suite.id);

        let run1 = svc
            .execute_run(
                ws_id,
                user_id,
                suite.id,
                RunInput {
                    label: "baseline".into(),
                    harness: "dry-run".into(),
                    model: "claude-sonnet-4".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("execute run1");
        assert_eq!(run1.run.status, "completed");
        assert_eq!(run1.case_results.len(), 5);
        assert_eq!(run1.run.summary.passed_cases, 5);

        let run2 = svc
            .execute_run(
                ws_id,
                user_id,
                suite.id,
                RunInput {
                    label: "candidate".into(),
                    harness: "dry-run".into(),
                    model: "claude-sonnet-4".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("execute run2");
        let cmp = svc
            .compare_runs(ws_id, user_id, run1.run.id, run2.run.id)
            .await
            .expect("compare runs");
        assert_eq!(cmp.unchanged_count, 5);
        assert_eq!(cmp.regressed_count, 0);

        db.close().await;
    }
}
