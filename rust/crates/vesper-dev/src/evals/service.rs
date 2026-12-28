//! Postgres-backed eval suite, chat capture, benchmark runner, and comparison service.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use uuid::Uuid;
use vesper_core::error::AppError;

use super::scorer::{
    Assertion, AssertionResult, CaseMetrics, CaseResult, EvalCase, Grader, JudgeContext,
    RubricJudge, Run, RunComparison, RunDetail, RunSummary, compare_run_results,
    compute_run_summary, estimate_cost_usd, evaluate_assertions,
};

/// Bounds a single eval case turn (matches War Room's 4-minute turn budget so
/// real multi-tool harness turns on Claude Code, Codex, and Antigravity have
/// headroom to complete).
const DEFAULT_CASE_TIMEOUT: Duration = Duration::from_secs(4 * 60);

/// Normalizes Eval Lab harness names and aliases to Vesper's canonical
/// harness identifiers (`vesper_harness::agentdef::HarnessKind`), plus
/// `dry-run` / `recorded`.
pub fn normalize_harness(raw: &str) -> String {
    let h = raw.trim().to_ascii_lowercase();
    match h.as_str() {
        "" | "dry-run" | "dry_run" | "dryrun" => "dry-run".into(),
        "recorded" => "recorded".into(),
        _ => vesper_harness::agentdef::HarnessKind::from_alias(&h)
            .map(|k| k.as_str().to_owned())
            .unwrap_or(h),
    }
}

/// Reports whether `harness` scores recorded outputs without invoking a model
/// or runner.
pub fn is_dry_run_harness(harness: &str) -> bool {
    matches!(normalize_harness(harness).as_str(), "dry-run" | "recorded")
}

/// Executes a case locally without invoking a harness (`dry-run` / `recorded`).
pub fn dry_run_execute(req: &ExecRequest) -> ExecResponse {
    let output = if req.case.expected_output.trim().is_empty() {
        format!(
            "[dry-run {}/{}] {}",
            req.harness, req.model, req.case.prompt
        )
    } else {
        req.case.expected_output.clone()
    };
    let in_tok = estimate_tokens(&req.case.system_prompt) + estimate_tokens(&req.case.prompt);
    let out_tok = estimate_tokens(&output);
    ExecResponse {
        output,
        input_tokens: in_tok,
        output_tokens: out_tok,
        cache_read_tokens: 0,
        latency_ms: 0,
        model: req.model.clone(),
        tool_calls: Vec::new(),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExecRequest {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub suite_id: Uuid,
    pub run_id: Uuid,
    pub harness: String,
    pub model: String,
    pub effort: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona_id: Option<Uuid>,
    pub case: EvalCase,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ExecResponse {
    pub output: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    #[serde(default)]
    pub latency_ms: i64,
    /// Optional resolved model identifier reported by the executor (used for
    /// cost estimation when the run's `model` input was left blank).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// Tools the turn called, in order, by bare name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<String>,
}

/// Runs a single eval case against a target harness/model.
pub trait CaseExecutor: Send + Sync {
    fn execute<'a>(
        &'a self,
        req: ExecRequest,
    ) -> Pin<Box<dyn Future<Output = Result<ExecResponse, String>> + Send + 'a>>;
}

/// A persisted `eval_suites` row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Suite {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub description: String,
    pub cases: Vec<EvalCase>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreateSuiteInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub cases: Vec<EvalCase>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateSuiteInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub cases: Option<Vec<EvalCase>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RunInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_updated_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub harness: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub effort: String,
    #[serde(default)]
    pub persona_id: Option<Uuid>,
    /// Harness that grades rubric checks; defaults to the run's harness.
    #[serde(default)]
    pub judge_harness: String,
    /// Model that grades rubric checks; defaults to the run's model when the
    /// judge harness is the run's harness.
    #[serde(default)]
    pub judge_model: String,
}

/// Manages eval suites, chat capture, benchmark runs, and comparisons.
#[derive(Clone)]
pub struct Service {
    pub pool: PgPool,
    pub executor: Option<Arc<dyn CaseExecutor>>,
    pub judge: Option<Arc<dyn RubricJudge>>,
    pub case_timeout: Duration,
    pub local_model_url: String,
    pub http_client: reqwest::Client,
}

impl Service {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            executor: None,
            judge: None,
            case_timeout: DEFAULT_CASE_TIMEOUT,
            local_model_url: String::new(),
            http_client: reqwest::Client::new(),
        }
    }

    #[must_use]
    pub fn with_executor(mut self, executor: Arc<dyn CaseExecutor>) -> Self {
        self.executor = Some(executor);
        self
    }

    #[must_use]
    pub fn with_judge(mut self, judge: Arc<dyn RubricJudge>) -> Self {
        self.judge = Some(judge);
        self
    }

    pub async fn list_suites(&self, ws: Uuid, user: Uuid) -> Result<Vec<Suite>, AppError> {
        let rows = sqlx::query(
            r#"
            SELECT id, workspace_id, user_id, name, description, cases_json, created_at, updated_at
            FROM eval_suites
            WHERE workspace_id = $1 AND user_id = $2
            ORDER BY updated_at DESC, id DESC
            "#,
        )
        .bind(ws)
        .bind(user)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;

        rows.iter()
            .map(|r| row_to_suite(r).map_err(AppError::internal))
            .collect()
    }

    pub async fn create_suite(
        &self,
        ws: Uuid,
        user: Uuid,
        input: CreateSuiteInput,
    ) -> Result<Suite, AppError> {
        let name = input.name.trim().to_string();
        if name.is_empty() {
            return Err(AppError::invalid("name", "is required"));
        }
        let cases = normalize_cases(input.cases);
        let cases_raw = serde_json::to_value(&cases).map_err(AppError::internal)?;

        let row = sqlx::query(
            r#"
            INSERT INTO eval_suites (workspace_id, user_id, name, description, cases_json)
            VALUES ($1, $2, $3, $4, $5)
            RETURNING id, workspace_id, user_id, name, description, cases_json, created_at, updated_at
            "#,
        )
        .bind(ws)
        .bind(user)
        .bind(&name)
        .bind(input.description.trim())
        .bind(&cases_raw)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;

        row_to_suite(&row).map_err(AppError::internal)
    }

    pub async fn get_suite(&self, ws: Uuid, user: Uuid, suite_id: Uuid) -> Result<Suite, AppError> {
        let row = sqlx::query(
            r#"
            SELECT id, workspace_id, user_id, name, description, cases_json, created_at, updated_at
            FROM eval_suites
            WHERE id = $1 AND workspace_id = $2 AND user_id = $3
            "#,
        )
        .bind(suite_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;

        row_to_suite(&row).map_err(AppError::internal)
    }

    pub async fn update_suite(
        &self,
        ws: Uuid,
        user: Uuid,
        suite_id: Uuid,
        input: UpdateSuiteInput,
    ) -> Result<Suite, AppError> {
        let mut cur = self.get_suite(ws, user, suite_id).await?;
        if let Some(name) = input.name {
            let trimmed = name.trim().to_string();
            if trimmed.is_empty() {
                return Err(AppError::invalid("name", "cannot be empty"));
            }
            cur.name = trimmed;
        }
        if let Some(desc) = input.description {
            cur.description = desc.trim().to_string();
        }
        if let Some(cases) = input.cases {
            cur.cases = normalize_cases(cases);
        }
        let cases_raw = serde_json::to_value(&cur.cases).map_err(AppError::internal)?;

        let row = sqlx::query(
            r#"
            UPDATE eval_suites
            SET name = $1, description = $2, cases_json = $3, updated_at = now()
            WHERE id = $4 AND workspace_id = $5 AND user_id = $6
            RETURNING id, workspace_id, user_id, name, description, cases_json, created_at, updated_at
            "#,
        )
        .bind(&cur.name)
        .bind(&cur.description)
        .bind(&cases_raw)
        .bind(suite_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;

        row_to_suite(&row).map_err(AppError::internal)
    }

    pub async fn delete_suite(&self, ws: Uuid, user: Uuid, suite_id: Uuid) -> Result<(), AppError> {
        let res = sqlx::query(
            "DELETE FROM eval_suites WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(suite_id)
        .bind(ws)
        .bind(user)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;
        if res.rows_affected() == 0 {
            return Err(AppError::not_found());
        }
        Ok(())
    }

    /// Reads a user prompt and assistant reply from `chat_messages` and appends
    /// a reproducible [`EvalCase`] to the specified suite.
    #[allow(clippy::too_many_arguments)]
    pub async fn capture_from_chat(
        &self,
        ws: Uuid,
        user: Uuid,
        suite_id: Uuid,
        chat_id: Uuid,
        message_seq: i32,
        name: &str,
        assertions: Vec<Assertion>,
    ) -> Result<(Suite, EvalCase), AppError> {
        let mut su = self.get_suite(ws, user, suite_id).await?;

        let session_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM chat_sessions WHERE id = $1 AND workspace_id = $2)",
        )
        .bind(chat_id)
        .bind(ws)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;
        if !session_exists {
            return Err(AppError::not_found());
        }

        let user_msg: Option<(i32, String)>;
        let mut assistant_msg: Option<(i32, String)> = None;

        if message_seq > 0 {
            let (seq, role, body_md): (i32, String, String) = sqlx::query_as(
                "SELECT seq, role, body_md FROM chat_messages WHERE session_id = $1 AND seq = $2",
            )
            .bind(chat_id)
            .bind(message_seq)
            .fetch_optional(&self.pool)
            .await
            .map_err(AppError::internal)?
            .ok_or_else(AppError::not_found)?;

            match role.as_str() {
                "assistant" => {
                    assistant_msg = Some((seq, body_md));
                    user_msg = sqlx::query_as(
                        "SELECT seq, body_md FROM chat_messages \
                         WHERE session_id = $1 AND role = 'user' AND seq < $2 \
                         ORDER BY seq DESC LIMIT 1",
                    )
                    .bind(chat_id)
                    .bind(seq)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(AppError::internal)?;
                }
                "user" => {
                    user_msg = Some((seq, body_md));
                    assistant_msg = sqlx::query_as(
                        "SELECT seq, body_md FROM chat_messages \
                         WHERE session_id = $1 AND role = 'assistant' AND seq > $2 \
                         ORDER BY seq ASC LIMIT 1",
                    )
                    .bind(chat_id)
                    .bind(seq)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(AppError::internal)?;
                }
                _ => {
                    return Err(AppError::invalid(
                        "message_seq",
                        "must reference a user or assistant message",
                    ));
                }
            }
        } else {
            let latest_assistant: Option<(i32, String)> = sqlx::query_as(
                "SELECT seq, body_md FROM chat_messages \
                 WHERE session_id = $1 AND role = 'assistant' \
                 ORDER BY seq DESC LIMIT 1",
            )
            .bind(chat_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(AppError::internal)?;

            if let Some((aseq, abody)) = latest_assistant {
                assistant_msg = Some((aseq, abody));
                user_msg = sqlx::query_as(
                    "SELECT seq, body_md FROM chat_messages \
                     WHERE session_id = $1 AND role = 'user' AND seq < $2 \
                     ORDER BY seq DESC LIMIT 1",
                )
                .bind(chat_id)
                .bind(aseq)
                .fetch_optional(&self.pool)
                .await
                .map_err(AppError::internal)?;
            } else {
                user_msg = sqlx::query_as(
                    "SELECT seq, body_md FROM chat_messages \
                     WHERE session_id = $1 AND role = 'user' \
                     ORDER BY seq DESC LIMIT 1",
                )
                .bind(chat_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(AppError::internal)?;
                if user_msg.is_none() {
                    return Err(AppError::invalid(
                        "chat_id",
                        "chat has no user messages to capture",
                    ));
                }
            }
        }

        let Some((user_seq, user_body)) = user_msg.filter(|(_, b)| !b.trim().is_empty()) else {
            return Err(AppError::invalid(
                "message_seq",
                "no user prompt found for the selected message",
            ));
        };

        let system_prompt: String = sqlx::query_scalar(
            "SELECT body_md FROM chat_messages \
             WHERE session_id = $1 AND role = 'system' AND seq < $2 \
             ORDER BY seq DESC LIMIT 1",
        )
        .bind(chat_id)
        .bind(user_seq)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();

        let (captured_seq, expected) = match assistant_msg {
            Some((aseq, abody)) => (aseq, abody),
            None => (user_seq, String::new()),
        };

        let mut case_name = name.trim().to_string();
        if case_name.is_empty() {
            case_name = truncate_preview(&user_body, 64);
            if case_name.is_empty() {
                case_name = format!("Chat turn #{captured_seq}");
            }
        }

        let new_case = EvalCase {
            id: format!("case_{}", &Uuid::new_v4().to_string()[..8]),
            name: case_name,
            prompt: user_body,
            system_prompt,
            source_chat_id: Some(chat_id),
            source_message_seq: captured_seq,
            expected_output: expected,
            assertions,
        };

        su.cases.push(new_case.clone());
        let cases_raw = serde_json::to_value(&su.cases).map_err(AppError::internal)?;
        let row = sqlx::query(
            r#"
            UPDATE eval_suites
            SET cases_json = $1, updated_at = now()
            WHERE id = $2 AND workspace_id = $3 AND user_id = $4
            RETURNING id, workspace_id, user_id, name, description, cases_json, created_at, updated_at
            "#,
        )
        .bind(&cases_raw)
        .bind(suite_id)
        .bind(ws)
        .bind(user)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let updated = row_to_suite(&row).map_err(AppError::internal)?;
        Ok((updated, new_case))
    }

    pub async fn list_runs(
        &self,
        ws: Uuid,
        user: Uuid,
        suite_id: Uuid,
    ) -> Result<Vec<Run>, AppError> {
        self.get_suite(ws, user, suite_id).await?;
        let rows = sqlx::query(
            r#"
            SELECT id, workspace_id, user_id, suite_id, label, harness, model, effort,
                   persona_id, status, summary_json, error_text, started_at, completed_at, created_at
            FROM eval_runs
            WHERE suite_id = $1 AND workspace_id = $2 AND user_id = $3
            ORDER BY created_at DESC, id DESC
            "#,
        )
        .bind(suite_id)
        .bind(ws)
        .bind(user)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;

        rows.iter()
            .map(|r| row_to_run(r).map_err(AppError::internal))
            .collect()
    }

    pub async fn get_run(&self, ws: Uuid, user: Uuid, run_id: Uuid) -> Result<RunDetail, AppError> {
        let row = sqlx::query(
            r#"
            SELECT id, workspace_id, user_id, suite_id, label, harness, model, effort,
                   persona_id, status, summary_json, error_text, started_at, completed_at, created_at
            FROM eval_runs
            WHERE id = $1 AND workspace_id = $2 AND user_id = $3
            "#,
        )
        .bind(run_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;
        let run = row_to_run(&row).map_err(AppError::internal)?;

        let case_rows = sqlx::query(
            r#"
            SELECT id, run_id, case_id, case_name, output_text, passed, score,
                   assertion_results_json, latency_ms, input_tokens, output_tokens,
                   cache_read_tokens, est_cost_usd, error_text, tool_calls_json, created_at
            FROM eval_case_results
            WHERE run_id = $1
            ORDER BY created_at ASC, id ASC
            "#,
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let case_results = case_rows
            .iter()
            .map(|r| row_to_case_result(r).map_err(AppError::internal))
            .collect::<Result<Vec<_>, _>>()?;

        Ok(RunDetail { run, case_results })
    }

    pub async fn delete_run(&self, ws: Uuid, user: Uuid, run_id: Uuid) -> Result<(), AppError> {
        let res = sqlx::query(
            "DELETE FROM eval_runs WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(run_id)
        .bind(ws)
        .bind(user)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;
        if res.rows_affected() == 0 {
            return Err(AppError::not_found());
        }
        Ok(())
    }

    /// Creates an `eval_runs` record, executes every case sequentially with
    /// per-case timeouts and latency measurement, evaluates assertions,
    /// persists `eval_case_results`, and updates the aggregate `RunSummary`.
    pub async fn execute_run(
        &self,
        ws: Uuid,
        user: Uuid,
        suite_id: Uuid,
        input: RunInput,
    ) -> Result<RunDetail, AppError> {
        let su = self.get_suite(ws, user, suite_id).await?;
        if input
            .expected_updated_at
            .is_some_and(|t| t != su.updated_at)
        {
            return Err(AppError::conflict(
                "The suite changed. Review the cases again.",
            ));
        }
        let harness = normalize_harness(&input.harness);
        if !input.judge_harness.trim().is_empty() {
            let judge = normalize_harness(&input.judge_harness);
            if !is_dry_run_harness(&judge)
                && vesper_harness::agentdef::HarnessKind::from_name(&judge).is_none()
            {
                return Err(AppError::invalid(
                    "judge_harness",
                    "must be claude-code, codex, antigravity, local or dry-run",
                ));
            }
        }
        let model = input.model.trim().to_string();
        let effort = input.effort.trim().to_string();
        let label = input.label.trim().to_string();
        let now = Utc::now();

        let run_row = sqlx::query(
            r#"
            INSERT INTO eval_runs (
                workspace_id, user_id, suite_id, label, harness, model, effort,
                persona_id, status, started_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'running', $9)
            RETURNING id, workspace_id, user_id, suite_id, label, harness, model, effort,
                      persona_id, status, summary_json, error_text, started_at, completed_at, created_at
            "#,
        )
        .bind(ws)
        .bind(user)
        .bind(suite_id)
        .bind(&label)
        .bind(&harness)
        .bind(&model)
        .bind(&effort)
        .bind(input.persona_id)
        .bind(now)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;
        let run = row_to_run(&run_row).map_err(AppError::internal)?;

        let timeout = if self.case_timeout.is_zero() {
            DEFAULT_CASE_TIMEOUT
        } else {
            self.case_timeout
        };

        // Rubrics need a model to grade them: a dry-run judge would only echo
        // recorded text, so such cases stay ungraded rather than passing.
        let judge_harness = match normalize_harness(&input.judge_harness).as_str() {
            "dry-run" if input.judge_harness.trim().is_empty() => harness.clone(),
            other => other.to_owned(),
        };
        let judge_model = match input.judge_model.trim() {
            "" if judge_harness == harness => model.clone(),
            m => m.to_owned(),
        };
        let judge = self
            .judge
            .as_deref()
            .filter(|_| !is_dry_run_harness(&judge_harness));

        let mut results = Vec::with_capacity(su.cases.len());

        for c in su.cases {
            let req = ExecRequest {
                workspace_id: ws,
                user_id: user,
                suite_id,
                run_id: run.id,
                harness: harness.clone(),
                model: model.clone(),
                effort: effort.clone(),
                persona_id: input.persona_id,
                case: c.clone(),
            };

            let start = Instant::now();
            let exec_res = match &self.executor {
                Some(ex) => tokio::time::timeout(timeout, ex.execute(req))
                    .await
                    .unwrap_or_else(|_| Err("case execution timed out".into())),
                None => tokio::time::timeout(timeout, self.default_executor(req))
                    .await
                    .unwrap_or_else(|_| Err("case execution timed out".into())),
            };
            let elapsed_ms = start.elapsed().as_millis() as i64;

            let (resp, passed, score, assert_results, err_text) = match exec_res {
                Err(err) => (ExecResponse::default(), false, 0.0, Vec::new(), err),
                Ok(resp) => {
                    let latency_ms = if resp.latency_ms > 0 {
                        resp.latency_ms
                    } else {
                        elapsed_ms
                    };
                    let metrics = CaseMetrics {
                        latency_ms,
                        input_tokens: resp.input_tokens,
                        output_tokens: resp.output_tokens,
                        cache_read_tokens: resp.cache_read_tokens,
                    };
                    let judge_ctx = JudgeContext {
                        workspace_id: ws,
                        user_id: user,
                        suite_id,
                        run_id: run.id,
                        harness: judge_harness.clone(),
                        model: judge_model.clone(),
                        effort: effort.clone(),
                        case_prompt: c.prompt.clone(),
                    };
                    let grader = judge.map(|judge| Grader {
                        judge,
                        ctx: &judge_ctx,
                    });
                    let (passed, score, ar) =
                        evaluate_assertions(&resp.output, metrics, &c.assertions, grader).await;
                    (resp, passed, score, ar, String::new())
                }
            };

            let latency_ms = if resp.latency_ms > 0 {
                resp.latency_ms
            } else {
                elapsed_ms
            };
            let cost_model = if model.is_empty() {
                resp.model.as_str()
            } else {
                model.as_str()
            };
            let cost_usd = estimate_cost_usd(
                &harness,
                cost_model,
                resp.input_tokens,
                resp.output_tokens,
                resp.cache_read_tokens,
            );
            let assert_raw = serde_json::to_value(&assert_results).map_err(AppError::internal)?;
            let tool_calls_raw =
                serde_json::to_value(&resp.tool_calls).map_err(AppError::internal)?;

            let cr_row = sqlx::query(
                r#"
                INSERT INTO eval_case_results (
                    run_id, case_id, case_name, output_text, passed, score,
                    assertion_results_json, latency_ms, input_tokens, output_tokens,
                    cache_read_tokens, est_cost_usd, error_text, tool_calls_json
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
                RETURNING id, run_id, case_id, case_name, output_text, passed, score,
                          assertion_results_json, latency_ms, input_tokens, output_tokens,
                          cache_read_tokens, est_cost_usd, error_text, tool_calls_json,
                          created_at
                "#,
            )
            .bind(run.id)
            .bind(&c.id)
            .bind(&c.name)
            .bind(&resp.output)
            .bind(passed)
            .bind(score)
            .bind(&assert_raw)
            .bind(latency_ms)
            .bind(resp.input_tokens)
            .bind(resp.output_tokens)
            .bind(resp.cache_read_tokens)
            .bind(cost_usd)
            .bind(&err_text)
            .bind(&tool_calls_raw)
            .fetch_one(&self.pool)
            .await
            .map_err(AppError::internal)?;

            results.push(row_to_case_result(&cr_row).map_err(AppError::internal)?);
        }

        let summary = compute_run_summary(&results);
        let summary_raw = serde_json::to_value(&summary).map_err(AppError::internal)?;
        let completed_at = Utc::now();

        let upd_row = sqlx::query(
            r#"
            UPDATE eval_runs
            SET status = 'completed', summary_json = $1, error_text = '', completed_at = $2
            WHERE id = $3
            RETURNING id, workspace_id, user_id, suite_id, label, harness, model, effort,
                      persona_id, status, summary_json, error_text, started_at, completed_at, created_at
            "#,
        )
        .bind(&summary_raw)
        .bind(completed_at)
        .bind(run.id)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let final_run = row_to_run(&upd_row).map_err(AppError::internal)?;
        Ok(RunDetail {
            run: final_run,
            case_results: results,
        })
    }

    pub async fn compare_runs(
        &self,
        ws: Uuid,
        user: Uuid,
        baseline_id: Uuid,
        candidate_id: Uuid,
    ) -> Result<RunComparison, AppError> {
        let baseline = self.get_run(ws, user, baseline_id).await?;
        let candidate = self.get_run(ws, user, candidate_id).await?;
        Ok(compare_run_results(&baseline, &candidate))
    }

    async fn default_executor(&self, req: ExecRequest) -> Result<ExecResponse, String> {
        if is_dry_run_harness(&req.harness) {
            return Ok(dry_run_execute(&req));
        }
        if req.harness.eq_ignore_ascii_case("local") && !self.local_model_url.trim().is_empty() {
            return self.exec_local_openai(&req).await;
        }
        Err(format!(
            "eval harness {:?} requires a configured chat-turn executor (use \"dry-run\" to score recorded outputs)",
            req.harness
        ))
    }

    async fn exec_local_openai(&self, req: &ExecRequest) -> Result<ExecResponse, String> {
        let mut msgs = Vec::with_capacity(2);
        if !req.case.system_prompt.trim().is_empty() {
            msgs.push(serde_json::json!({"role": "system", "content": req.case.system_prompt}));
        }
        msgs.push(serde_json::json!({"role": "user", "content": req.case.prompt}));
        let endpoint = format!(
            "{}/v1/chat/completions",
            self.local_model_url.trim_end_matches('/')
        );
        let resp = self
            .http_client
            .post(&endpoint)
            .json(&serde_json::json!({
                "model": req.model,
                "messages": msgs,
            }))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
        if status.as_u16() >= 300 {
            return Err(format!(
                "local model HTTP {}: {}",
                status.as_u16(),
                String::from_utf8_lossy(&bytes).trim()
            ));
        }
        #[derive(Deserialize)]
        struct RespBody {
            #[serde(default)]
            choices: Vec<Choice>,
            #[serde(default)]
            usage: Usage,
        }
        #[derive(Deserialize)]
        struct Choice {
            message: Msg,
        }
        #[derive(Deserialize)]
        struct Msg {
            #[serde(default)]
            content: String,
        }
        #[derive(Default, Deserialize)]
        struct Usage {
            #[serde(default)]
            prompt_tokens: i64,
            #[serde(default)]
            completion_tokens: i64,
        }
        let parsed: RespBody = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let content = parsed
            .choices
            .into_iter()
            .next()
            .map(|c| c.message.content)
            .unwrap_or_default();
        Ok(ExecResponse {
            output: content,
            input_tokens: parsed.usage.prompt_tokens,
            output_tokens: parsed.usage.completion_tokens,
            cache_read_tokens: 0,
            latency_ms: 0,
            model: req.model.clone(),
            tool_calls: Vec::new(),
        })
    }
}

fn estimate_tokens(s: &str) -> i64 {
    if s.is_empty() {
        return 0;
    }
    ((s.len() as i64 + 3) / 4).max(1)
}

fn normalize_cases(cases: Vec<EvalCase>) -> Vec<EvalCase> {
    cases
        .into_iter()
        .map(|mut c| {
            if c.id.trim().is_empty() {
                c.id = format!("case_{}", &Uuid::new_v4().to_string()[..8]);
            }
            c
        })
        .collect()
}

fn truncate_preview(s: &str, max_len: usize) -> String {
    let cleaned = s.replace('\n', " ");
    let trimmed = cleaned.trim();
    if trimmed.len() <= max_len {
        return trimmed.to_string();
    }
    let mut end = max_len.saturating_sub(1);
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", trimmed[..end].trim())
}

pub(crate) fn row_to_suite(row: &sqlx::postgres::PgRow) -> Result<Suite, sqlx::Error> {
    let cases_val: serde_json::Value = row.try_get("cases_json")?;
    let cases: Vec<EvalCase> = serde_json::from_value(cases_val).unwrap_or_default();
    Ok(Suite {
        id: row.try_get("id")?,
        workspace_id: row.try_get("workspace_id")?,
        user_id: row.try_get("user_id")?,
        name: row.try_get("name")?,
        description: row.try_get("description")?,
        cases,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn row_to_run(row: &sqlx::postgres::PgRow) -> Result<Run, sqlx::Error> {
    let summary_val: serde_json::Value = row.try_get("summary_json")?;
    let summary: RunSummary = serde_json::from_value(summary_val).unwrap_or_default();
    Ok(Run {
        id: row.try_get("id")?,
        workspace_id: row.try_get("workspace_id")?,
        user_id: row.try_get("user_id")?,
        suite_id: row.try_get("suite_id")?,
        label: row.try_get("label")?,
        harness: row.try_get("harness")?,
        model: row.try_get("model")?,
        effort: row.try_get("effort")?,
        persona_id: row.try_get("persona_id")?,
        status: row.try_get("status")?,
        summary,
        error_text: row.try_get("error_text")?,
        started_at: row.try_get("started_at")?,
        completed_at: row.try_get("completed_at")?,
        created_at: row.try_get("created_at")?,
    })
}

fn row_to_case_result(row: &sqlx::postgres::PgRow) -> Result<CaseResult, sqlx::Error> {
    let ar_val: serde_json::Value = row.try_get("assertion_results_json")?;
    let assertion_results: Vec<AssertionResult> =
        serde_json::from_value(ar_val).unwrap_or_default();
    Ok(CaseResult {
        id: row.try_get("id")?,
        run_id: row.try_get("run_id")?,
        case_id: row.try_get("case_id")?,
        case_name: row.try_get("case_name")?,
        output_text: row.try_get("output_text")?,
        passed: row.try_get("passed")?,
        score: row.try_get("score")?,
        assertion_results,
        latency_ms: row.try_get("latency_ms")?,
        input_tokens: row.try_get("input_tokens")?,
        output_tokens: row.try_get("output_tokens")?,
        cache_read_tokens: row.try_get("cache_read_tokens")?,
        est_cost_usd: row.try_get("est_cost_usd")?,
        error_text: row.try_get("error_text")?,
        tool_calls: serde_json::from_value(row.try_get("tool_calls_json")?).unwrap_or_default(),
        created_at: row.try_get("created_at")?,
    })
}
