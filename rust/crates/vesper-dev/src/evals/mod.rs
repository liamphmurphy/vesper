//! Agent Eval, Replay & Harness Benchmark Lab: deterministic and rubric-based
//! assertion scoring, model cost estimation, regression comparison across runs,
//! and Postgres-backed suite/run execution.

pub mod scorer;
pub mod service;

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
    UpdateSuiteInput, dry_run_execute, is_dry_run_harness, normalize_harness,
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
        // Canonical harness defaults when model string is generic/empty.
        assert!(estimate_cost_usd("claude-code", "", 1_000_000, 0, 0) > 0.0);
        assert!(estimate_cost_usd("codex", "", 1_000_000, 0, 0) > 0.0);
        assert!(estimate_cost_usd("antigravity", "", 1_000_000, 0, 0) > 0.0);
    }

    #[test]
    fn normalize_harness_canonicalizes_aliases() {
        assert_eq!(normalize_harness(""), "dry-run");
        assert_eq!(normalize_harness("DRY-RUN"), "dry-run");
        assert_eq!(normalize_harness("claude"), "claude-code");
        assert_eq!(normalize_harness("claude-code"), "claude-code");
        assert_eq!(normalize_harness("codex"), "codex");
        assert_eq!(normalize_harness("agy"), "antigravity");
        assert_eq!(normalize_harness("Antigravity"), "antigravity");
        assert_eq!(normalize_harness("local"), "local");
        assert!(is_dry_run_harness("dry-run"));
        assert!(is_dry_run_harness("recorded"));
        assert!(!is_dry_run_harness("claude-code"));
        assert!(!is_dry_run_harness("codex"));
        assert!(!is_dry_run_harness("antigravity"));
    }

    #[tokio::test]
    async fn db_suite_execute_and_compare_roundtrip() {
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
        let cases = ["Findings", "Backlinks", "Preferences"]
            .iter()
            .enumerate()
            .map(|(i, heading)| EvalCase {
                id: format!("case_{i}"),
                name: format!("{heading} section"),
                prompt: format!("Answer under a `## {heading}` heading."),
                expected_output: format!("## {heading}\n- recorded answer"),
                assertions: vec![Assertion {
                    kind: ASSERT_CONTAINS.into(),
                    value: format!("## {heading}"),
                    weight: 1.0,
                    ..Default::default()
                }],
                ..Default::default()
            })
            .collect();
        let suite = svc
            .create_suite(
                ws_id,
                user_id,
                CreateSuiteInput {
                    name: "Roundtrip".into(),
                    description: String::new(),
                    cases,
                },
            )
            .await
            .expect("create suite");
        assert_eq!(suite.cases.len(), 3);

        for harness in ["claude-code", "codex", "antigravity", "local"] {
            let stale = RunInput {
                harness: harness.into(),
                expected_updated_at: Some(suite.updated_at - chrono::Duration::seconds(1)),
                ..Default::default()
            };
            assert!(matches!(
                svc.execute_run(ws_id, user_id, suite.id, stale).await,
                Err(vesper_core::error::AppError::Conflict { .. })
            ));
        }
        let run1 = svc
            .execute_run(
                ws_id,
                user_id,
                suite.id,
                RunInput {
                    expected_updated_at: Some(suite.updated_at),
                    label: "baseline".into(),
                    harness: "dry-run".into(),
                    model: "claude-sonnet-4".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("execute run1");
        assert_eq!(run1.run.status, "completed");
        assert_eq!(run1.case_results.len(), 3);
        assert_eq!(run1.run.summary.passed_cases, 3);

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
        assert_eq!(cmp.unchanged_count, 3);
        assert_eq!(cmp.regressed_count, 0);

        // Regression test: real harnesses must never silently return canned
        // expected_output when no chat-turn executor is wired.
        for real_harness in ["claude-code", "codex", "antigravity"] {
            let unconfigured = svc
                .execute_run(
                    ws_id,
                    user_id,
                    suite.id,
                    RunInput {
                        label: format!("unconfigured-{real_harness}"),
                        harness: real_harness.into(),
                        ..Default::default()
                    },
                )
                .await
                .expect("execute run without executor");
            assert_eq!(unconfigured.run.harness, real_harness);
            assert_eq!(unconfigured.run.summary.passed_cases, 0);
            assert_eq!(unconfigured.run.summary.failed_cases, 3);
            for cr in &unconfigured.case_results {
                assert!(!cr.passed);
                assert!(
                    cr.error_text.contains("chat-turn executor"),
                    "expected explicit executor error for {real_harness}, got: {:?}",
                    cr.error_text
                );
                assert!(cr.output_text.is_empty());
            }
        }

        db.close().await;
    }
}
