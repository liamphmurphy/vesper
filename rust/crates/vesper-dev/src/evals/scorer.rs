//! Deterministic and rubric-based assertion scoring, model cost estimation,
//! and regression comparison across runs.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub const ASSERT_CONTAINS: &str = "contains";
pub const ASSERT_NOT_CONTAINS: &str = "not_contains";
pub const ASSERT_REGEX: &str = "regex";
pub const ASSERT_EXACT: &str = "exact";
pub const ASSERT_JSON_VALID: &str = "json_valid";
pub const ASSERT_JSON_PATH_EQUALS: &str = "json_path_equals";
pub const ASSERT_MAX_LATENCY_MS: &str = "max_latency_ms";
pub const ASSERT_MAX_TOKENS: &str = "max_tokens";
pub const ASSERT_MIN_LENGTH: &str = "min_length";
pub const ASSERT_MAX_LENGTH: &str = "max_length";
pub const ASSERT_WORD_COUNT_RANGE: &str = "word_count_range";
pub const ASSERT_RUBRIC: &str = "rubric";

pub const STATUS_REGRESSED: &str = "regressed";
pub const STATUS_IMPROVED: &str = "improved";
pub const STATUS_UNCHANGED: &str = "unchanged";
pub const STATUS_NEW_CASE: &str = "new_case";
pub const STATUS_REMOVED_CASE: &str = "removed_case";

/// A single reproducible evaluation prompt with expected output and assertions.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EvalCase {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub system_prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_chat_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub source_message_seq: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub expected_output: String,
    #[serde(default)]
    pub assertions: Vec<Assertion>,
}

fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// One check to evaluate against a case's output and metrics.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Assertion {
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub value: String,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub min: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub max: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub weight: f64,
}

/// Outcome of evaluating a single [`Assertion`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AssertionResult {
    pub kind: String,
    pub passed: bool,
    pub score: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    pub weight: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub skipped: bool,
}

/// Execution latency and token accounting for a single case run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseMetrics {
    pub latency_ms: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
}

/// Outcome returned by a [`RubricJudge`].
#[derive(Clone, Debug, PartialEq)]
pub struct JudgeOutcome {
    pub passed: bool,
    pub score: f64,
    pub detail: String,
}

/// Who is grading and for which case: the judge runs as the person, on the
/// harness and model the run chose (or its judge override).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JudgeContext {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub suite_id: Uuid,
    pub run_id: Uuid,
    pub harness: String,
    pub model: String,
    pub effort: String,
    /// The case's prompt, so the judge grades the reply against what was asked.
    pub case_prompt: String,
}

/// Evaluates an output against a rubric assertion.
pub trait RubricJudge: Send + Sync {
    fn judge<'a>(
        &'a self,
        ctx: &'a JudgeContext,
        output: &'a str,
        assertion: &'a Assertion,
    ) -> Pin<Box<dyn Future<Output = Result<JudgeOutcome, String>> + Send + 'a>>;
}

/// A rubric judge together with the context it grades in.
#[derive(Clone, Copy)]
pub struct Grader<'a> {
    pub judge: &'a dyn RubricJudge,
    pub ctx: &'a JudgeContext,
}

/// Aggregate pass/score/latency/token/cost metrics across all cases in a run.
///
/// `failed_cases` counts every case that did not pass, including the
/// `ungraded_cases` and `errored_cases` it overlaps with. Latency, token and
/// cost totals cover only cases that finished: a timed-out or failed case
/// spent an unknown amount, and counting it as zero makes the run look cheap.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RunSummary {
    pub total_cases: i32,
    pub passed_cases: i32,
    pub failed_cases: i32,
    /// Cases with a check nobody could grade (a rubric with no judge).
    #[serde(default)]
    pub ungraded_cases: i32,
    /// Cases whose turn failed or timed out; left out of the metric totals.
    #[serde(default)]
    pub errored_cases: i32,
    pub pass_rate: f64,
    pub avg_score: f64,
    pub avg_latency_ms: f64,
    pub total_latency_ms: i64,
    pub total_input_tokens: i64,
    pub total_output_tokens: i64,
    pub total_cache_read_tokens: i64,
    pub total_tokens: i64,
    pub cache_hit_rate: f64,
    pub total_est_cost_usd: f64,
}

/// A persisted `eval_runs` row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub suite_id: Uuid,
    pub label: String,
    pub harness: String,
    pub model: String,
    pub effort: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona_id: Option<Uuid>,
    pub status: String,
    pub summary: RunSummary,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// A persisted `eval_case_results` row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaseResult {
    pub id: Uuid,
    pub run_id: Uuid,
    pub case_id: String,
    pub case_name: String,
    pub output_text: String,
    pub passed: bool,
    pub score: f64,
    pub assertion_results: Vec<AssertionResult>,
    pub latency_ms: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub est_cost_usd: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error_text: String,
    /// Tools the case's turn called, in order, by bare name.
    #[serde(default)]
    pub tool_calls: Vec<String>,
    pub created_at: DateTime<Utc>,
}

impl CaseResult {
    /// The case's turn failed or timed out, so its metrics are unknown.
    pub fn errored(&self) -> bool {
        !self.error_text.trim().is_empty()
    }

    /// At least one of the case's checks could not be graded.
    pub fn ungraded(&self) -> bool {
        self.assertion_results.iter().any(|r| r.skipped)
    }
}

/// Combines a [`Run`] with all of its per-case results.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunDetail {
    pub run: Run,
    pub case_results: Vec<CaseResult>,
}

/// Compares one case between a baseline run and a candidate run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaseComparison {
    pub case_id: String,
    pub case_name: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_passed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_passed: Option<bool>,
    pub baseline_score: f64,
    pub candidate_score: f64,
    pub score_delta: f64,
    pub latency_delta_ms: i64,
    pub tokens_delta: i64,
    pub est_cost_delta_usd: f64,
    /// The case errored in either run, or is in only one, so it is left out
    /// of the run's metric deltas. An errored pair's own deltas are zero.
    #[serde(default, skip_serializing_if = "is_false")]
    pub metrics_excluded: bool,
}

/// Aggregate and per-case regression diffs between two runs.
///
/// Pass rate and score deltas compare the whole runs. Latency, token, cache
/// and cost deltas compare only cases that finished in both runs, so a case
/// that timed out on one side can't make that side look cheaper.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunComparison {
    pub baseline_run: Run,
    pub candidate_run: Run,
    pub baseline_summary: RunSummary,
    pub candidate_summary: RunSummary,
    pub pass_rate_delta: f64,
    pub avg_score_delta: f64,
    pub avg_latency_ms_delta: f64,
    pub total_tokens_delta: i64,
    pub cache_hit_rate_delta: f64,
    pub est_cost_usd_delta: f64,
    pub regressed_count: i32,
    pub improved_count: i32,
    pub unchanged_count: i32,
    pub new_case_count: i32,
    pub removed_case_count: i32,
    /// Cases the metric deltas compare (finished in both runs).
    #[serde(default)]
    pub metrics_case_count: i32,
    /// Cases left out of the metric deltas.
    #[serde(default)]
    pub metrics_excluded_count: i32,
    pub cases: Vec<CaseComparison>,
}

/// Runs all assertions against `output` and `metrics`, returning overall pass
/// status, weighted average score in `[0.0, 1.0]`, and per-assertion results.
///
/// A skipped assertion (a rubric with no `grader`) never counts as a pass: the
/// case doesn't pass, and the score averages only the checks that ran.
pub async fn evaluate_assertions(
    output: &str,
    metrics: CaseMetrics,
    assertions: &[Assertion],
    grader: Option<Grader<'_>>,
) -> (bool, f64, Vec<AssertionResult>) {
    if assertions.is_empty() {
        return (true, 1.0, Vec::new());
    }

    let mut results = Vec::with_capacity(assertions.len());
    let mut all_passed = true;
    let mut weighted_sum = 0.0;
    let mut total_weight = 0.0;

    for a in assertions {
        let w = if a.weight <= 0.0 { 1.0 } else { a.weight };
        let res = evaluate_one(output, metrics, a, w, grader).await;
        if res.skipped {
            all_passed = false;
        } else {
            if !res.passed {
                all_passed = false;
            }
            weighted_sum += res.score * w;
            total_weight += w;
        }
        results.push(res);
    }

    if total_weight == 0.0 {
        return (all_passed, 0.0, results);
    }
    (all_passed, clamp01(weighted_sum / total_weight), results)
}

async fn evaluate_one(
    output: &str,
    metrics: CaseMetrics,
    a: &Assertion,
    weight: f64,
    grader: Option<Grader<'_>>,
) -> AssertionResult {
    let kind = a.kind.trim().to_ascii_lowercase();
    let mut res = AssertionResult {
        kind: kind.clone(),
        weight,
        ..Default::default()
    };

    match kind.as_str() {
        ASSERT_CONTAINS => {
            if output.contains(&a.value) {
                res.passed = true;
                res.score = 1.0;
                res.detail = format!("output contains {:?}", a.value);
            } else {
                res.detail = format!("output does not contain {:?}", a.value);
            }
        }
        ASSERT_NOT_CONTAINS => {
            if !output.contains(&a.value) {
                res.passed = true;
                res.score = 1.0;
                res.detail = format!("output omits {:?}", a.value);
            } else {
                res.detail = format!("output unexpectedly contains {:?}", a.value);
            }
        }
        ASSERT_REGEX => match Regex::new(&a.value) {
            Err(err) => {
                res.detail = format!("invalid regex {:?}: {err}", a.value);
            }
            Ok(re) => {
                if re.is_match(output) {
                    res.passed = true;
                    res.score = 1.0;
                    res.detail = format!("output matched /{}/", a.value);
                } else {
                    res.detail = format!("output did not match /{}/", a.value);
                }
            }
        },
        ASSERT_EXACT => {
            let got = output.trim();
            let want = a.value.trim();
            if got == want {
                res.passed = true;
                res.score = 1.0;
                res.detail = "output matched expected text exactly".into();
            } else {
                res.detail = format!(
                    "exact mismatch: got {} chars, want {} chars",
                    got.len(),
                    want.len()
                );
            }
        }
        ASSERT_JSON_VALID => {
            let trimmed = output.trim();
            if !trimmed.is_empty() && serde_json::from_str::<Value>(trimmed).is_ok() {
                res.passed = true;
                res.score = 1.0;
                res.detail = "valid JSON".into();
            } else {
                res.detail = "output is not valid JSON".into();
            }
        }
        ASSERT_JSON_PATH_EQUALS => match serde_json::from_str::<Value>(output.trim()) {
            Err(err) => {
                res.detail = format!("invalid JSON: {err}");
            }
            Ok(doc) => match resolve_json_path(&doc, &a.path) {
                Err(msg) => res.detail = msg,
                Ok(val) => {
                    let got_str = stringify_json_value(val);
                    if got_str == a.value {
                        res.passed = true;
                        res.score = 1.0;
                        res.detail = format!("{} == {:?}", a.path, a.value);
                    } else {
                        res.detail = format!("{}: got {:?}, want {:?}", a.path, got_str, a.value);
                    }
                }
            },
        },
        ASSERT_MAX_LATENCY_MS => match effective_number(a.max, &a.value) {
            None => res.detail = "max_latency_ms requires max > 0 or numeric value".into(),
            Some(limit) => {
                if (metrics.latency_ms as f64) <= limit {
                    res.passed = true;
                    res.score = 1.0;
                    res.detail = format!("latency {}ms <= {:.0}ms", metrics.latency_ms, limit);
                } else {
                    res.detail =
                        format!("latency {}ms exceeded {:.0}ms", metrics.latency_ms, limit);
                }
            }
        },
        ASSERT_MAX_TOKENS => match effective_number(a.max, &a.value) {
            None => res.detail = "max_tokens requires max > 0 or numeric value".into(),
            Some(limit) => {
                let total = metrics.input_tokens + metrics.output_tokens;
                if (total as f64) <= limit {
                    res.passed = true;
                    res.score = 1.0;
                    res.detail = format!("tokens {total} <= {limit:.0}");
                } else {
                    res.detail = format!("tokens {total} exceeded {limit:.0}");
                }
            }
        },
        ASSERT_MIN_LENGTH => match effective_number(a.min, &a.value) {
            None => res.detail = "min_length requires min or numeric value".into(),
            Some(threshold) => {
                let n = output.chars().count();
                if (n as f64) >= threshold {
                    res.passed = true;
                    res.score = 1.0;
                    res.detail = format!("length {n} >= {threshold:.0}");
                } else {
                    res.detail = format!("length {n} < {threshold:.0}");
                }
            }
        },
        ASSERT_MAX_LENGTH => match effective_number(a.max, &a.value) {
            None => res.detail = "max_length requires max or numeric value".into(),
            Some(threshold) => {
                let n = output.chars().count();
                if (n as f64) <= threshold {
                    res.passed = true;
                    res.score = 1.0;
                    res.detail = format!("length {n} <= {threshold:.0}");
                } else {
                    res.detail = format!("length {n} > {threshold:.0}");
                }
            }
        },
        ASSERT_WORD_COUNT_RANGE => {
            let words = output.split_whitespace().count();
            let min_ok = a.min <= 0.0 || (words as f64) >= a.min;
            let max_ok = a.max <= 0.0 || (words as f64) <= a.max;
            if min_ok && max_ok {
                res.passed = true;
                res.score = 1.0;
                res.detail = format!("word count {words} within [{:.0}, {:.0}]", a.min, a.max);
            } else {
                res.detail = format!("word count {words} outside [{:.0}, {:.0}]", a.min, a.max);
            }
        }
        ASSERT_RUBRIC => {
            let Some(g) = grader else {
                res.skipped = true;
                res.passed = false;
                res.score = 0.0;
                res.detail = "not graded: this run has no rubric judge".into();
                return res;
            };
            match g.judge.judge(g.ctx, output, a).await {
                Err(err) => {
                    res.passed = false;
                    res.score = 0.0;
                    res.detail = format!("judge error: {err}");
                }
                Ok(out) => {
                    res.passed = out.passed;
                    res.score = clamp01(out.score);
                    res.detail = out.detail;
                }
            }
        }
        _ => {
            res.detail = format!("unknown assertion kind {:?}", a.kind);
        }
    }
    res
}

fn resolve_json_path<'a>(doc: &'a Value, raw_path: &str) -> Result<&'a Value, String> {
    let mut path = raw_path.trim();
    if let Some(rest) = path.strip_prefix("$.") {
        path = rest;
    } else if let Some(rest) = path.strip_prefix('$') {
        path = rest;
    }
    if let Some(rest) = path.strip_prefix('.') {
        path = rest;
    }
    if path.is_empty() {
        return Ok(doc);
    }
    let mut cur = doc;
    for seg in path.split('.') {
        match cur {
            Value::Object(map) => {
                cur = map
                    .get(seg)
                    .ok_or_else(|| format!("path {raw_path:?}: missing key {seg:?}"))?;
            }
            Value::Array(arr) => {
                let idx: usize = seg
                    .parse()
                    .map_err(|_| format!("path {raw_path:?}: invalid array index {seg:?}"))?;
                cur = arr
                    .get(idx)
                    .ok_or_else(|| format!("path {raw_path:?}: invalid array index {seg:?}"))?;
            }
            _ => {
                return Err(format!(
                    "path {raw_path:?}: cannot traverse segment {seg:?}"
                ));
            }
        }
    }
    Ok(cur)
}

fn stringify_json_value(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                if f.fract() == 0.0 && f.is_finite() {
                    (f as i64).to_string()
                } else {
                    f.to_string()
                }
            } else {
                n.to_string()
            }
        }
        other => other.to_string(),
    }
}

fn effective_number(num: f64, fallback: &str) -> Option<f64> {
    if num > 0.0 {
        return Some(num);
    }
    let trimmed = fallback.trim();
    if !trimmed.is_empty()
        && let Ok(parsed) = trimmed.parse::<f64>()
        && parsed >= 0.0
    {
        return Some(parsed);
    }
    None
}

fn clamp01(v: f64) -> f64 {
    if v.is_nan() || v < 0.0 {
        0.0
    } else if v > 1.0 {
        1.0
    } else {
        v
    }
}

struct ModelPricing {
    prefix: &'static str,
    input_per_m: f64,
    output_per_m: f64,
    cache_read_per_m: f64,
}

const PRICING_TABLE: &[ModelPricing] = &[
    ModelPricing {
        prefix: "claude-opus-4",
        input_per_m: 15.0,
        output_per_m: 75.0,
        cache_read_per_m: 1.50,
    },
    ModelPricing {
        prefix: "claude-3-opus",
        input_per_m: 15.0,
        output_per_m: 75.0,
        cache_read_per_m: 1.50,
    },
    ModelPricing {
        prefix: "claude-sonnet-4",
        input_per_m: 3.0,
        output_per_m: 15.0,
        cache_read_per_m: 0.30,
    },
    ModelPricing {
        prefix: "claude-3-7-sonnet",
        input_per_m: 3.0,
        output_per_m: 15.0,
        cache_read_per_m: 0.30,
    },
    ModelPricing {
        prefix: "claude-3-5-sonnet",
        input_per_m: 3.0,
        output_per_m: 15.0,
        cache_read_per_m: 0.30,
    },
    ModelPricing {
        prefix: "claude-haiku-4",
        input_per_m: 0.80,
        output_per_m: 4.0,
        cache_read_per_m: 0.08,
    },
    ModelPricing {
        prefix: "claude-3-5-haiku",
        input_per_m: 0.80,
        output_per_m: 4.0,
        cache_read_per_m: 0.08,
    },
    ModelPricing {
        prefix: "gpt-5",
        input_per_m: 2.50,
        output_per_m: 10.0,
        cache_read_per_m: 0.625,
    },
    ModelPricing {
        prefix: "gpt-4.1-mini",
        input_per_m: 0.40,
        output_per_m: 1.60,
        cache_read_per_m: 0.10,
    },
    ModelPricing {
        prefix: "gpt-4.1",
        input_per_m: 2.00,
        output_per_m: 8.00,
        cache_read_per_m: 0.50,
    },
    ModelPricing {
        prefix: "gpt-4o-mini",
        input_per_m: 0.15,
        output_per_m: 0.60,
        cache_read_per_m: 0.075,
    },
    ModelPricing {
        prefix: "gpt-4o",
        input_per_m: 2.50,
        output_per_m: 10.0,
        cache_read_per_m: 1.25,
    },
    ModelPricing {
        prefix: "o4-mini",
        input_per_m: 1.10,
        output_per_m: 4.40,
        cache_read_per_m: 0.275,
    },
    ModelPricing {
        prefix: "o3-mini",
        input_per_m: 1.10,
        output_per_m: 4.40,
        cache_read_per_m: 0.55,
    },
    ModelPricing {
        prefix: "o3",
        input_per_m: 2.00,
        output_per_m: 8.00,
        cache_read_per_m: 0.50,
    },
    ModelPricing {
        prefix: "codex",
        input_per_m: 2.00,
        output_per_m: 8.00,
        cache_read_per_m: 0.50,
    },
    ModelPricing {
        prefix: "gemini-3",
        input_per_m: 1.25,
        output_per_m: 10.0,
        cache_read_per_m: 0.3125,
    },
    ModelPricing {
        prefix: "gemini-2.5-pro",
        input_per_m: 1.25,
        output_per_m: 10.0,
        cache_read_per_m: 0.3125,
    },
    ModelPricing {
        prefix: "gemini-2.5-flash",
        input_per_m: 0.15,
        output_per_m: 0.60,
        cache_read_per_m: 0.0375,
    },
    ModelPricing {
        prefix: "gemini-2.0-flash",
        input_per_m: 0.10,
        output_per_m: 0.40,
        cache_read_per_m: 0.025,
    },
];

/// Estimates the API cost in USD for a single eval case execution.
pub fn estimate_cost_usd(
    harness: &str,
    model: &str,
    input_tok: i64,
    output_tok: i64,
    cache_read_tok: i64,
) -> f64 {
    let h = harness.trim().to_ascii_lowercase();
    if matches!(h.as_str(), "local" | "dry-run" | "recorded") {
        return 0.0;
    }
    let input_tok = input_tok.max(0);
    let output_tok = output_tok.max(0);
    let cache_read_tok = cache_read_tok.max(0);
    if input_tok == 0 && output_tok == 0 && cache_read_tok == 0 {
        return 0.0;
    }
    let m = model.trim().to_ascii_lowercase();
    let p = lookup_pricing(&h, &m);
    let cost = (input_tok as f64 * p.input_per_m
        + output_tok as f64 * p.output_per_m
        + cache_read_tok as f64 * p.cache_read_per_m)
        / 1_000_000.0;
    (cost * 1e8).round() / 1e8
}

fn lookup_pricing(harness: &str, model: &str) -> &'static ModelPricing {
    for p in PRICING_TABLE {
        if model.starts_with(p.prefix) || model.contains(p.prefix) {
            return p;
        }
    }
    static CLAUDE_DEFAULT: ModelPricing = ModelPricing {
        prefix: "",
        input_per_m: 3.0,
        output_per_m: 15.0,
        cache_read_per_m: 0.30,
    };
    static OPENAI_DEFAULT: ModelPricing = ModelPricing {
        prefix: "",
        input_per_m: 2.0,
        output_per_m: 8.0,
        cache_read_per_m: 0.50,
    };
    static GEMINI_DEFAULT: ModelPricing = ModelPricing {
        prefix: "",
        input_per_m: 1.25,
        output_per_m: 10.0,
        cache_read_per_m: 0.3125,
    };
    match harness {
        "claude" => &CLAUDE_DEFAULT,
        "codex" | "openai" => &OPENAI_DEFAULT,
        "agy" | "antigravity" | "gemini" => &GEMINI_DEFAULT,
        _ => &CLAUDE_DEFAULT,
    }
}

/// Computes aggregate statistics across a slice of case results.
pub fn compute_run_summary(results: &[CaseResult]) -> RunSummary {
    let mut s = RunSummary {
        total_cases: results.len() as i32,
        ..Default::default()
    };
    if results.is_empty() {
        return s;
    }
    let mut score_sum = 0.0;
    for r in results {
        if r.passed {
            s.passed_cases += 1;
        } else {
            s.failed_cases += 1;
        }
        if r.ungraded() {
            s.ungraded_cases += 1;
        }
        score_sum += r.score;
        if r.errored() {
            s.errored_cases += 1;
            continue;
        }
        s.total_latency_ms += r.latency_ms;
        s.total_input_tokens += r.input_tokens;
        s.total_output_tokens += r.output_tokens;
        s.total_cache_read_tokens += r.cache_read_tokens;
        s.total_est_cost_usd += r.est_cost_usd;
    }
    let n = s.total_cases as f64;
    s.pass_rate = s.passed_cases as f64 / n;
    s.avg_score = score_sum / n;
    let finished = s.total_cases - s.errored_cases;
    if finished > 0 {
        s.avg_latency_ms = s.total_latency_ms as f64 / finished as f64;
    }
    s.total_tokens = s.total_input_tokens + s.total_output_tokens;
    let denom = s.total_input_tokens + s.total_cache_read_tokens;
    if denom > 0 {
        s.cache_hit_rate = s.total_cache_read_tokens as f64 / denom as f64;
    }
    s.total_est_cost_usd = (s.total_est_cost_usd * 1e8).round() / 1e8;
    s
}

/// Computes per-case regression/improvement diffs and overall metric deltas
/// (`candidate - baseline`) between two runs.
pub fn compare_run_results(baseline: &RunDetail, candidate: &RunDetail) -> RunComparison {
    let base_sum = if baseline.run.summary.total_cases == 0 && !baseline.case_results.is_empty() {
        compute_run_summary(&baseline.case_results)
    } else {
        baseline.run.summary.clone()
    };
    let cand_sum = if candidate.run.summary.total_cases == 0 && !candidate.case_results.is_empty() {
        compute_run_summary(&candidate.case_results)
    } else {
        candidate.run.summary.clone()
    };

    let base_by_id: HashMap<&str, &CaseResult> = baseline
        .case_results
        .iter()
        .map(|r| (r.case_id.as_str(), r))
        .collect();

    // Metric deltas compare like with like: only cases that finished in both.
    let (paired_base, paired_cand): (Vec<CaseResult>, Vec<CaseResult>) = candidate
        .case_results
        .iter()
        .filter(|c| !c.errored())
        .filter_map(|c| {
            base_by_id
                .get(c.case_id.as_str())
                .filter(|b| !b.errored())
                .map(|b| ((*b).clone(), c.clone()))
        })
        .unzip();
    let paired_base_sum = compute_run_summary(&paired_base);
    let paired_cand_sum = compute_run_summary(&paired_cand);
    let metrics_case_count = paired_cand.len() as i32;
    let all_case_ids: HashSet<&str> = baseline
        .case_results
        .iter()
        .chain(&candidate.case_results)
        .map(|r| r.case_id.as_str())
        .collect();

    let mut comp = RunComparison {
        baseline_run: baseline.run.clone(),
        candidate_run: candidate.run.clone(),
        pass_rate_delta: cand_sum.pass_rate - base_sum.pass_rate,
        avg_score_delta: cand_sum.avg_score - base_sum.avg_score,
        avg_latency_ms_delta: paired_cand_sum.avg_latency_ms - paired_base_sum.avg_latency_ms,
        total_tokens_delta: paired_cand_sum.total_tokens - paired_base_sum.total_tokens,
        cache_hit_rate_delta: paired_cand_sum.cache_hit_rate - paired_base_sum.cache_hit_rate,
        est_cost_usd_delta: ((paired_cand_sum.total_est_cost_usd
            - paired_base_sum.total_est_cost_usd)
            * 1e8)
            .round()
            / 1e8,
        baseline_summary: base_sum,
        candidate_summary: cand_sum,
        regressed_count: 0,
        improved_count: 0,
        unchanged_count: 0,
        new_case_count: 0,
        removed_case_count: 0,
        metrics_case_count,
        metrics_excluded_count: all_case_ids.len() as i32 - metrics_case_count,
        cases: Vec::with_capacity(candidate.case_results.len()),
    };
    let mut seen: HashSet<&str> = HashSet::with_capacity(candidate.case_results.len());
    const EPS: f64 = 1e-9;

    for c in &candidate.case_results {
        seen.insert(c.case_id.as_str());
        let Some(b) = base_by_id.get(c.case_id.as_str()) else {
            comp.new_case_count += 1;
            comp.cases.push(CaseComparison {
                case_id: c.case_id.clone(),
                case_name: c.case_name.clone(),
                status: STATUS_NEW_CASE.into(),
                baseline_passed: None,
                candidate_passed: Some(c.passed),
                baseline_score: 0.0,
                candidate_score: c.score,
                score_delta: c.score,
                latency_delta_ms: c.latency_ms,
                tokens_delta: c.input_tokens + c.output_tokens,
                est_cost_delta_usd: c.est_cost_usd,
                metrics_excluded: true,
            });
            continue;
        };

        let score_delta = c.score - b.score;
        let status = if b.passed && !c.passed {
            comp.regressed_count += 1;
            STATUS_REGRESSED
        } else if !b.passed && c.passed {
            comp.improved_count += 1;
            STATUS_IMPROVED
        } else if score_delta < -EPS {
            comp.regressed_count += 1;
            STATUS_REGRESSED
        } else if score_delta > EPS {
            comp.improved_count += 1;
            STATUS_IMPROVED
        } else {
            comp.unchanged_count += 1;
            STATUS_UNCHANGED
        };

        let metrics_excluded = b.errored() || c.errored();
        let (latency_delta_ms, tokens_delta, est_cost_delta_usd) = if metrics_excluded {
            (0, 0, 0.0)
        } else {
            (
                c.latency_ms - b.latency_ms,
                (c.input_tokens + c.output_tokens) - (b.input_tokens + b.output_tokens),
                ((c.est_cost_usd - b.est_cost_usd) * 1e8).round() / 1e8,
            )
        };
        comp.cases.push(CaseComparison {
            case_id: c.case_id.clone(),
            case_name: c.case_name.clone(),
            status: status.into(),
            baseline_passed: Some(b.passed),
            candidate_passed: Some(c.passed),
            baseline_score: b.score,
            candidate_score: c.score,
            score_delta,
            latency_delta_ms,
            tokens_delta,
            est_cost_delta_usd,
            metrics_excluded,
        });
    }

    for b in &baseline.case_results {
        if seen.contains(b.case_id.as_str()) {
            continue;
        }
        comp.removed_case_count += 1;
        comp.cases.push(CaseComparison {
            case_id: b.case_id.clone(),
            case_name: b.case_name.clone(),
            status: STATUS_REMOVED_CASE.into(),
            baseline_passed: Some(b.passed),
            candidate_passed: None,
            baseline_score: b.score,
            candidate_score: 0.0,
            score_delta: -b.score,
            latency_delta_ms: -b.latency_ms,
            tokens_delta: -(b.input_tokens + b.output_tokens),
            est_cost_delta_usd: -b.est_cost_usd,
            metrics_excluded: true,
        });
    }

    comp
}
