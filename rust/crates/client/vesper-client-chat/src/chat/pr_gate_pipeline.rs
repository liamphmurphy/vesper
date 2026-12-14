//! Unified 2/3-stage PR quality gates pipeline view model (`PRGatePipeline.swift`),
//! upgraded for PR Gates v2 (4-outcome model, pool badges, fast-check strip,
//! CI-deferred checks, and 1-line settled receipt summaries).

use std::collections::BTreeSet;

use vesper_client_store::turn_activity::{TaPrGateCheck, TaPrGateCheckStatus, TaPrGateLiveState};

use super::turn_activity_display::live_summary;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatPrGateTone {
    Pending,
    Running,
    Passed,
    Failed,
    Warning,
}

/// Gate statuses are the turn activity fold's (`TaPrGateCheckStatus`), so cells and folded
/// checks share one enum across FFI.
pub use vesper_client_store::turn_activity::TaPrGateCheckStatus as CcChatPrGateCheckStatus;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrGateStage {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub tone: CcChatPrGateTone,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrGateCell {
    pub status: CcChatPrGateCheckStatus,
    pub tone: CcChatPrGateTone,
    pub label: String,
    pub reused: bool,
    pub is_error: bool,
    pub is_deferred: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrGateRow {
    pub id: String,
    pub name: String,
    pub tier: i64,
    pub pool_badge: Option<String>,
    pub is_error: bool,
    pub is_deferred: bool,
    pub self_check: Option<CcChatPrGateCell>,
    pub staging: Option<CcChatPrGateCell>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrGatePipeline {
    pub stages: Vec<CcChatPrGateStage>,
    pub rows: Vec<CcChatPrGateRow>,
    pub has_self_check: bool,
    pub miss_reason: Option<String>,
    pub is_inconclusive: bool,
    pub code_failed_count: i64,
    pub error_count: i64,
    pub cached_count: i64,
    pub deferred_count: i64,
    pub deferred_names: Vec<String>,
    pub fast_passed_count: i64,
    pub fast_passed_duration_ms: Option<i64>,
    pub fast_passed_labels: Vec<String>,
    pub active_pool_count: i64,
    pub settled_summary: String,
}

/// The fields of a gate check the pipeline reads, taken from a `TaPrGateCheck`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CcChatPrGateCheckInput {
    pub id: String,
    pub name: String,
    pub tier: i64,
    pub status: CcChatPrGateCheckStatus,
    pub duration_ms: Option<i64>,
    pub reused: bool,
    pub progress_label: Option<String>,
    pub command: Option<String>,
    pub outcome: Option<String>,
    pub cause_code: Option<String>,
    pub retried: bool,
    pub subcommand_names: Vec<String>,
    pub deferred_subcommands: Vec<String>,
}

/// The fields of a live gate run the pipeline reads, taken from a `TaPrGateLiveState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CcChatPrGateLiveStateInput {
    pub is_running: bool,
    pub duration_ms: Option<i64>,
    pub passed_count: i64,
    pub failed_count: i64,
    pub completed_count: i64,
    pub total_count: i64,
    pub verdict: Option<String>,
    pub error_count: i64,
    pub deferred_count: i64,
    pub checks: Vec<CcChatPrGateCheckInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrGateSelfCheckGateInput {
    pub id: String,
    pub status: CcChatPrGateCheckStatus,
    pub duration_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrGateSelfCheckInput {
    pub status: CcChatPrGateCheckStatus,
    pub passed_count: i64,
    pub total_count: i64,
    pub duration_ms: Option<i64>,
    pub checks: Vec<CcChatPrGateSelfCheckGateInput>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcChatPrGateReportInput {
    pub status: CcChatPrGateCheckStatus,
    pub duration_ms: Option<i64>,
    pub passed_count: i64,
    pub failed_count: i64,
    pub skipped_count: i64,
    pub running_count: i64,
    pub total_count: i64,
    pub gates_skipped: bool,
    pub reuse_miss_reason: Option<String>,
    pub verdict: Option<String>,
    pub error_count: i64,
    pub deferred_count: i64,
    pub checks: Vec<TaPrGateCheck>,
    pub self_check: Option<CcChatPrGateSelfCheckInput>,
}

impl From<&TaPrGateCheck> for CcChatPrGateCheckInput {
    fn from(c: &TaPrGateCheck) -> Self {
        let deferred = |outcome: &Option<String>| {
            outcome
                .as_deref()
                .is_some_and(|o| o.eq_ignore_ascii_case("deferred"))
        };
        Self {
            id: c.id.clone(),
            name: c.name.clone(),
            tier: c.tier,
            status: c.status,
            duration_ms: c.duration_ms,
            reused: c.reused,
            progress_label: c.progress_label.clone(),
            command: c.command.clone(),
            outcome: c.outcome.clone(),
            cause_code: c.cause_code.clone(),
            retried: c.retried,
            subcommand_names: c
                .subcommands
                .iter()
                .filter(|s| !deferred(&s.outcome))
                .map(|s| s.name.clone())
                .collect(),
            deferred_subcommands: c
                .subcommands
                .iter()
                .filter(|s| deferred(&s.outcome))
                .map(|s| s.name.clone())
                .collect(),
        }
    }
}

impl From<&TaPrGateLiveState> for CcChatPrGateLiveStateInput {
    fn from(s: &TaPrGateLiveState) -> Self {
        let summary = live_summary(s);
        Self {
            is_running: summary.is_running,
            duration_ms: s.duration_ms,
            passed_count: s.passed_count,
            failed_count: s.failed_count,
            completed_count: summary.completed_count,
            total_count: s.total_count,
            verdict: s.verdict.clone(),
            error_count: s.error_count,
            deferred_count: s.deferred_count,
            checks: s.checks.iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Default)]
struct ComputedSummary {
    is_inconclusive: bool,
    code_failed_count: i64,
    error_count: i64,
    cached_count: i64,
    deferred_count: i64,
    deferred_names: Vec<String>,
    fast_passed_count: i64,
    fast_passed_duration_ms: Option<i64>,
    fast_passed_labels: Vec<String>,
    active_pool_count: i64,
    settled_summary: String,
}

fn check_is_error(c: &CcChatPrGateCheckInput) -> bool {
    c.outcome
        .as_deref()
        .is_some_and(|o| o.eq_ignore_ascii_case("error"))
}

fn check_is_deferred(c: &CcChatPrGateCheckInput) -> bool {
    c.outcome
        .as_deref()
        .is_some_and(|o| o.eq_ignore_ascii_case("deferred"))
}

fn short_tier1_label(id: &str, fallback_name: &str) -> String {
    match id {
        "pr_contract" => "PR contract".into(),
        "base_is_current" => "Base current".into(),
        "clean_worktree" => "Clean worktree".into(),
        "diff_budget" => "Diff budget".into(),
        "test_paired" => "Test-paired".into(),
        "no_secrets_and_patterns" => "No secrets".into(),
        _ => fallback_name.to_string(),
    }
}

pub fn infer_pool_badge(c: &CcChatPrGateCheckInput) -> Option<String> {
    if c.tier < 2 {
        return None;
    }
    if check_is_deferred(c) {
        return Some("ci".into());
    }
    let mut blob = format!("{} {}", c.name, c.command.as_deref().unwrap_or_default());
    for sub in &c.subcommand_names {
        blob.push(' ');
        blob.push_str(sub);
    }
    let lower = blob.to_ascii_lowercase();
    let has_mac = lower.contains("mac ")
        || lower.starts_with("mac\n")
        || lower.contains("macos")
        || lower.contains("ios")
        || lower.contains("xcodebuild")
        || lower.contains("test-mac");
    let has_rust = lower.contains("cargo")
        || lower.contains("rust")
        || lower.contains("clippy")
        || lower.contains("nextest")
        || lower.contains("sql");
    let has_light_only = !has_rust
        && !has_mac
        && (lower.contains("lint-macos")
            || lower.contains("vendor-agnostic")
            || lower.contains("parity")
            || c.id == "no_unwired_exports");

    if has_rust && has_mac {
        Some("rust + mac".into())
    } else if has_mac {
        Some("mac".into())
    } else if has_light_only {
        Some("light".into())
    } else if has_rust || matches!(c.id.as_str(), "build" | "lint" | "tests" | "codegen_sync") {
        Some("linux-rust".into())
    } else {
        None
    }
}

struct SummaryCounts<'a> {
    verdict: Option<&'a str>,
    passed: i64,
    failed: i64,
    errors: i64,
    deferred: i64,
    total: i64,
    duration_ms: Option<i64>,
}

fn compute_summary(
    checks: &[CcChatPrGateCheckInput],
    counts: SummaryCounts<'_>,
) -> ComputedSummary {
    let inferred_errors = checks.iter().filter(|c| check_is_error(c)).count() as i64;
    let mut error_count = counts.errors.max(inferred_errors);
    let inferred_code_fails = checks
        .iter()
        .filter(|c| c.status == CcChatPrGateCheckStatus::Failed && !check_is_error(c))
        .count() as i64;

    let verdict_inconclusive = counts
        .verdict
        .is_some_and(|v| v.eq_ignore_ascii_case("inconclusive"));
    let code_failed_count = if verdict_inconclusive {
        if error_count == 0 {
            error_count = counts.failed.max(1);
        }
        0
    } else if error_count > 0 && counts.failed >= inferred_code_fails + error_count {
        inferred_code_fails
    } else {
        counts.failed.max(inferred_code_fails)
    };
    let is_inconclusive = verdict_inconclusive || (error_count > 0 && code_failed_count == 0);

    let cached_count = checks
        .iter()
        .filter(|c| c.reused && c.status == CcChatPrGateCheckStatus::Passed)
        .count() as i64;

    let mut deferred_names = Vec::new();
    let mut seen_deferred = BTreeSet::new();
    for c in checks {
        if check_is_deferred(c) && seen_deferred.insert(c.name.clone()) {
            deferred_names.push(c.name.clone());
        }
        for sub in &c.deferred_subcommands {
            let trimmed = sub.trim();
            if !trimmed.is_empty() && seen_deferred.insert(trimmed.to_string()) {
                deferred_names.push(trimmed.to_string());
            }
        }
    }
    let deferred_count = counts.deferred.max(deferred_names.len() as i64);

    let tier1_passed: Vec<&CcChatPrGateCheckInput> = checks
        .iter()
        .filter(|c| {
            c.tier == 1 && c.status == CcChatPrGateCheckStatus::Passed && !check_is_error(c)
        })
        .collect();
    let (fast_passed_count, fast_passed_duration_ms, fast_passed_labels) =
        if tier1_passed.len() >= 2 {
            let mut sum_ms = 0i64;
            let mut has_ms = false;
            let mut labels = Vec::with_capacity(tier1_passed.len());
            for c in &tier1_passed {
                if let Some(ms) = c.duration_ms.filter(|&m| m >= 0) {
                    sum_ms += ms;
                    has_ms = true;
                }
                labels.push(short_tier1_label(&c.id, &c.name));
            }
            (tier1_passed.len() as i64, has_ms.then_some(sum_ms), labels)
        } else {
            (0, None, Vec::new())
        };

    let mut active_pools = BTreeSet::new();
    for c in checks {
        if c.status == CcChatPrGateCheckStatus::Running {
            if let Some(pool) = infer_pool_badge(c) {
                if pool == "rust + mac" {
                    active_pools.insert("linux-rust".to_string());
                    active_pools.insert("mac".to_string());
                } else {
                    active_pools.insert(pool);
                }
            } else {
                active_pools.insert(c.id.clone());
            }
        }
    }
    let active_pool_count = active_pools.len() as i64;

    let non_deferred_checks = checks.iter().filter(|c| !check_is_deferred(c)).count() as i64;
    let total = counts.total.max(non_deferred_checks).max(counts.passed);
    let mut summary_parts = vec![format!("{}/{total} passed", counts.passed)];
    if cached_count > 0 {
        summary_parts.push(format!("{cached_count} cached"));
    }
    if deferred_count > 0 {
        summary_parts.push(format!("{deferred_count} on CI"));
    }
    if let Some(ms) = counts.duration_ms.filter(|&m| m > 0) {
        summary_parts.push(format_duration(ms));
    }

    ComputedSummary {
        is_inconclusive,
        code_failed_count,
        error_count,
        cached_count,
        deferred_count,
        deferred_names,
        fast_passed_count,
        fast_passed_duration_ms,
        fast_passed_labels,
        active_pool_count,
        settled_summary: summary_parts.join(" · "),
    }
}

/// The 3-stage pipeline while `run_pr_gates` runs (or just finished) mid-turn, before
/// `request_push` creates a push request.
#[uniffi::export]
pub fn cc_chat_pr_gate_pipeline_from_live(live: TaPrGateLiveState) -> CcChatPrGatePipeline {
    pipeline_from_live(CcChatPrGateLiveStateInput::from(&live))
}

fn pipeline_from_live(live: CcChatPrGateLiveStateInput) -> CcChatPrGatePipeline {
    let summary = compute_summary(
        &live.checks,
        SummaryCounts {
            verdict: live.verdict.as_deref(),
            passed: live.passed_count,
            failed: live.failed_count,
            errors: live.error_count,
            deferred: live.deferred_count,
            total: live.total_count,
            duration_ms: live.duration_ms,
        },
    );
    let stages = vec![
        live_self_check_stage(&live, &summary),
        CcChatPrGateStage {
            id: "staging".into(),
            title: "2 · Staging".into(),
            detail: if summary.code_failed_count > 0 {
                "fix failed gates first".into()
            } else if summary.is_inconclusive {
                "env error in self-check".into()
            } else {
                "reuses clean SHA".into()
            },
            tone: CcChatPrGateTone::Pending,
        },
        CcChatPrGateStage {
            id: "push".into(),
            title: "3 · Push".into(),
            detail: "after staging".into(),
            tone: CcChatPrGateTone::Pending,
        },
    ];
    let rows = live
        .checks
        .iter()
        .map(|check| CcChatPrGateRow {
            id: check.id.clone(),
            name: check.name.clone(),
            tier: check.tier,
            pool_badge: infer_pool_badge(check),
            is_error: check_is_error(check),
            is_deferred: check_is_deferred(check),
            self_check: Some(live_self_check_cell(check)),
            staging: None,
        })
        .collect();
    CcChatPrGatePipeline {
        stages,
        rows,
        has_self_check: true,
        miss_reason: None,
        is_inconclusive: summary.is_inconclusive,
        code_failed_count: summary.code_failed_count,
        error_count: summary.error_count,
        cached_count: summary.cached_count,
        deferred_count: summary.deferred_count,
        deferred_names: summary.deferred_names,
        fast_passed_count: summary.fast_passed_count,
        fast_passed_duration_ms: summary.fast_passed_duration_ms,
        fast_passed_labels: summary.fast_passed_labels,
        active_pool_count: summary.active_pool_count,
        settled_summary: summary.settled_summary,
    }
}

#[uniffi::export]
pub fn cc_chat_pr_gate_pipeline_from_report(
    report: CcChatPrGateReportInput,
    push_state_raw: Option<String>,
    live_self_check: Option<TaPrGateLiveState>,
) -> CcChatPrGatePipeline {
    let live_self_check = live_self_check
        .as_ref()
        .map(CcChatPrGateLiveStateInput::from);
    let checks: Vec<CcChatPrGateCheckInput> = report.checks.iter().map(Into::into).collect();
    let summary = compute_summary(
        &checks,
        SummaryCounts {
            verdict: report.verdict.as_deref(),
            passed: report.passed_count,
            failed: report.failed_count,
            errors: report.error_count,
            deferred: report.deferred_count,
            total: report.total_count,
            duration_ms: report.duration_ms,
        },
    );
    let miss = report
        .reuse_miss_reason
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let staging_running = report.status == CcChatPrGateCheckStatus::Running
        || report.running_count > 0
        || checks.iter().any(|c| {
            matches!(
                c.status,
                CcChatPrGateCheckStatus::Running | CcChatPrGateCheckStatus::Pending
            )
        });

    if let Some(ref sc) = report.self_check {
        let stages = vec![
            self_check_stage(sc),
            staging_stage(2, &report, &summary, staging_running, miss.as_deref(), true),
            push_stage(
                3,
                push_state_raw.as_deref(),
                summary.code_failed_count > 0,
                summary.is_inconclusive,
            ),
        ];
        let rows = checks
            .iter()
            .map(|check| {
                let gate = sc.checks.iter().find(|g| g.id == check.id);
                CcChatPrGateRow {
                    id: check.id.clone(),
                    name: check.name.clone(),
                    tier: check.tier,
                    pool_badge: infer_pool_badge(check),
                    is_error: check_is_error(check),
                    is_deferred: check_is_deferred(check),
                    self_check: gate.map(self_check_cell),
                    staging: Some(staging_cell(
                        check,
                        gate.map(|g| g.status == CcChatPrGateCheckStatus::Passed)
                            .unwrap_or(false),
                    )),
                }
            })
            .collect();
        return CcChatPrGatePipeline {
            stages,
            rows,
            has_self_check: true,
            miss_reason: miss,
            is_inconclusive: summary.is_inconclusive,
            code_failed_count: summary.code_failed_count,
            error_count: summary.error_count,
            cached_count: summary.cached_count,
            deferred_count: summary.deferred_count,
            deferred_names: summary.deferred_names,
            fast_passed_count: summary.fast_passed_count,
            fast_passed_duration_ms: summary.fast_passed_duration_ms,
            fast_passed_labels: summary.fast_passed_labels,
            active_pool_count: summary.active_pool_count,
            settled_summary: summary.settled_summary,
        };
    }

    if let Some(ref live) = live_self_check {
        let live_summary = compute_summary(
            &live.checks,
            SummaryCounts {
                verdict: live.verdict.as_deref(),
                passed: live.passed_count,
                failed: live.failed_count,
                errors: live.error_count,
                deferred: live.deferred_count,
                total: live.total_count,
                duration_ms: live.duration_ms,
            },
        );
        let stages = vec![
            live_self_check_stage(live, &live_summary),
            staging_stage(2, &report, &summary, staging_running, miss.as_deref(), true),
            push_stage(
                3,
                push_state_raw.as_deref(),
                summary.code_failed_count > 0,
                summary.is_inconclusive,
            ),
        ];
        let rows = checks
            .iter()
            .map(|check| {
                let live_gate = live.checks.iter().find(|g| g.id == check.id);
                CcChatPrGateRow {
                    id: check.id.clone(),
                    name: check.name.clone(),
                    tier: check.tier,
                    pool_badge: infer_pool_badge(check),
                    is_error: check_is_error(check),
                    is_deferred: check_is_deferred(check),
                    self_check: live_gate.map(live_self_check_cell),
                    staging: Some(staging_cell(
                        check,
                        live_gate
                            .map(|g| g.status == CcChatPrGateCheckStatus::Passed)
                            .unwrap_or(false),
                    )),
                }
            })
            .collect();
        return CcChatPrGatePipeline {
            stages,
            rows,
            has_self_check: true,
            miss_reason: miss,
            is_inconclusive: summary.is_inconclusive,
            code_failed_count: summary.code_failed_count,
            error_count: summary.error_count,
            cached_count: summary.cached_count,
            deferred_count: summary.deferred_count,
            deferred_names: summary.deferred_names,
            fast_passed_count: summary.fast_passed_count,
            fast_passed_duration_ms: summary.fast_passed_duration_ms,
            fast_passed_labels: summary.fast_passed_labels,
            active_pool_count: summary.active_pool_count,
            settled_summary: summary.settled_summary,
        };
    }

    let stages = vec![
        staging_stage(1, &report, &summary, staging_running, None, false),
        push_stage(
            2,
            push_state_raw.as_deref(),
            summary.code_failed_count > 0,
            summary.is_inconclusive,
        ),
    ];
    let rows = checks
        .iter()
        .map(|check| CcChatPrGateRow {
            id: check.id.clone(),
            name: check.name.clone(),
            tier: check.tier,
            pool_badge: infer_pool_badge(check),
            is_error: check_is_error(check),
            is_deferred: check_is_deferred(check),
            self_check: None,
            staging: Some(staging_cell(check, false)),
        })
        .collect();
    CcChatPrGatePipeline {
        stages,
        rows,
        has_self_check: false,
        miss_reason: None,
        is_inconclusive: summary.is_inconclusive,
        code_failed_count: summary.code_failed_count,
        error_count: summary.error_count,
        cached_count: summary.cached_count,
        deferred_count: summary.deferred_count,
        deferred_names: summary.deferred_names,
        fast_passed_count: summary.fast_passed_count,
        fast_passed_duration_ms: summary.fast_passed_duration_ms,
        fast_passed_labels: summary.fast_passed_labels,
        active_pool_count: summary.active_pool_count,
        settled_summary: summary.settled_summary,
    }
}

#[uniffi::export]
pub fn cc_chat_pr_gate_duration(ms: i64) -> String {
    format_duration(ms)
}

#[uniffi::export]
pub fn cc_chat_pr_gate_short_sha(sha: Option<String>) -> Option<String> {
    let s = sha.filter(|v| !v.is_empty())?;
    Some(s.chars().take(7).collect())
}

fn format_duration(ms: i64) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    let secs = (ms as f64) / 1000.0;
    if secs < 60.0 {
        return format!("{secs:.1}s");
    }
    let total_secs = secs as i64;
    format!("{}m {}s", total_secs / 60, total_secs % 60)
}

fn status_raw(s: CcChatPrGateCheckStatus) -> &'static str {
    match s {
        CcChatPrGateCheckStatus::Pending => "pending",
        CcChatPrGateCheckStatus::Running => "running",
        CcChatPrGateCheckStatus::Passed => "passed",
        CcChatPrGateCheckStatus::Failed => "failed",
        CcChatPrGateCheckStatus::Skipped => "skipped",
    }
}

fn tone_for_status(s: CcChatPrGateCheckStatus) -> CcChatPrGateTone {
    match s {
        CcChatPrGateCheckStatus::Passed => CcChatPrGateTone::Passed,
        CcChatPrGateCheckStatus::Failed => CcChatPrGateTone::Failed,
        CcChatPrGateCheckStatus::Running => CcChatPrGateTone::Running,
        CcChatPrGateCheckStatus::Pending | CcChatPrGateCheckStatus::Skipped => {
            CcChatPrGateTone::Pending
        }
    }
}

fn self_check_stage(s: &CcChatPrGateSelfCheckInput) -> CcChatPrGateStage {
    let mut parts = vec![format!("{}/{}", s.passed_count, s.total_count)];
    if let Some(ms) = s.duration_ms.filter(|&m| m > 0) {
        parts.push(format_duration(ms));
    }
    CcChatPrGateStage {
        id: "self_check".into(),
        title: "1 · Self-check".into(),
        detail: parts.join(" · "),
        tone: tone_for_status(s.status),
    }
}

fn live_self_check_stage(
    s: &CcChatPrGateLiveStateInput,
    summary: &ComputedSummary,
) -> CcChatPrGateStage {
    let total = s.total_count.max(s.checks.len() as i64);
    let done = s.completed_count;
    if s.is_running {
        let detail = if summary.active_pool_count > 1 {
            format!("{done}/{total} · {} pools", summary.active_pool_count)
        } else if let Some(first) = s
            .checks
            .iter()
            .find(|c| c.status == CcChatPrGateCheckStatus::Running)
        {
            if let Some(prog) = first.progress_label.as_deref().filter(|p| !p.is_empty()) {
                format!("{} · {prog}", first.name)
            } else {
                format!("{done}/{total} · {}", first.name)
            }
        } else {
            format!("{done}/{total}")
        };
        return CcChatPrGateStage {
            id: "self_check".into(),
            title: "1 · Self-check".into(),
            detail,
            tone: CcChatPrGateTone::Running,
        };
    }
    if summary.is_inconclusive {
        let mut parts = vec![format!(
            "{} env error{}",
            summary.error_count,
            if summary.error_count == 1 { "" } else { "s" }
        )];
        if let Some(ms) = s.duration_ms.filter(|&m| m > 0) {
            parts.push(format_duration(ms));
        }
        return CcChatPrGateStage {
            id: "self_check".into(),
            title: "1 · Self-check".into(),
            detail: parts.join(" · "),
            tone: CcChatPrGateTone::Warning,
        };
    }
    if summary.code_failed_count > 0 {
        let mut parts = vec![format!("{} of {total} failed", summary.code_failed_count)];
        if let Some(ms) = s.duration_ms.filter(|&m| m > 0) {
            parts.push(format_duration(ms));
        }
        return CcChatPrGateStage {
            id: "self_check".into(),
            title: "1 · Self-check".into(),
            detail: parts.join(" · "),
            tone: CcChatPrGateTone::Failed,
        };
    }
    let mut parts = vec![format!("{}/{total}", s.passed_count)];
    if let Some(ms) = s.duration_ms.filter(|&m| m > 0) {
        parts.push(format_duration(ms));
    }
    CcChatPrGateStage {
        id: "self_check".into(),
        title: "1 · Self-check".into(),
        detail: parts.join(" · "),
        tone: CcChatPrGateTone::Passed,
    }
}

fn staging_stage(
    number: i64,
    report: &CcChatPrGateReportInput,
    summary: &ComputedSummary,
    running: bool,
    miss: Option<&str>,
    has_self_check: bool,
) -> CcChatPrGateStage {
    let total = report.total_count.max(report.checks.len() as i64);
    let done = report.passed_count
        + summary.code_failed_count
        + summary.error_count
        + report.skipped_count;
    let base_title = if has_self_check {
        format!("{number} · Staging")
    } else {
        format!("{number} · Gates")
    };
    if report.gates_skipped {
        return CcChatPrGateStage {
            id: "staging".into(),
            title: base_title,
            detail: "skipped at your request".into(),
            tone: CcChatPrGateTone::Warning,
        };
    }
    if let Some(miss) = miss {
        let tone = if summary.code_failed_count > 0 {
            CcChatPrGateTone::Failed
        } else {
            CcChatPrGateTone::Warning
        };
        let detail = if running {
            format!("{done}/{total} · {miss}")
        } else {
            miss.to_string()
        };
        return CcChatPrGateStage {
            id: "staging".into(),
            title: format!("{number} · Re-run"),
            detail,
            tone,
        };
    }
    if running {
        let detail = if summary.cached_count > 0 {
            format!("{} cached · {done}/{total}", summary.cached_count)
        } else if summary.active_pool_count > 1 {
            format!("{} pools · {done}/{total}", summary.active_pool_count)
        } else if let Some(first) = report
            .checks
            .iter()
            .find(|c| c.status == TaPrGateCheckStatus::Running)
        {
            if let Some(prog) = first.progress_label.as_deref().filter(|p| !p.is_empty()) {
                format!("{} · {prog}", first.name)
            } else {
                format!("{} · {done}/{total}", first.name)
            }
        } else {
            format!("verifying · {done}/{total}")
        };
        return CcChatPrGateStage {
            id: "staging".into(),
            title: base_title,
            detail,
            tone: CcChatPrGateTone::Running,
        };
    }
    if summary.is_inconclusive {
        return CcChatPrGateStage {
            id: "staging".into(),
            title: base_title,
            detail: format!(
                "{} env error{}",
                summary.error_count,
                if summary.error_count == 1 { "" } else { "s" }
            ),
            tone: CcChatPrGateTone::Warning,
        };
    }
    if summary.code_failed_count > 0 {
        return CcChatPrGateStage {
            id: "staging".into(),
            title: base_title,
            detail: format!("{} of {total} failed", summary.code_failed_count),
            tone: CcChatPrGateTone::Failed,
        };
    }
    let mut parts = if summary.cached_count > 0 {
        vec![format!("{} cached", summary.cached_count)]
    } else {
        vec![format!("{}/{total} passed", report.passed_count)]
    };
    if let Some(ms) = report.duration_ms.filter(|&m| m > 0) {
        parts.push(format_duration(ms));
    }
    CcChatPrGateStage {
        id: "staging".into(),
        title: base_title,
        detail: parts.join(" · "),
        tone: CcChatPrGateTone::Passed,
    }
}

fn push_stage(
    number: i64,
    push_state_raw: Option<&str>,
    code_failed: bool,
    inconclusive: bool,
) -> CcChatPrGateStage {
    let make = |detail: &str, tone: CcChatPrGateTone| CcChatPrGateStage {
        id: "push".into(),
        title: format!("{number} · Push"),
        detail: detail.into(),
        tone,
    };
    match push_state_raw {
        Some("pending") => {
            if code_failed {
                make("blocked by failed gates", CcChatPrGateTone::Failed)
            } else if inconclusive {
                make("retry or let CI verify", CcChatPrGateTone::Warning)
            } else {
                make("waiting for approval", CcChatPrGateTone::Pending)
            }
        }
        Some("pushing") => make("pushing…", CcChatPrGateTone::Running),
        Some("pushed") => make("pushed", CcChatPrGateTone::Passed),
        Some("declined") => make("declined", CcChatPrGateTone::Pending),
        Some("failed") => make("push failed", CcChatPrGateTone::Failed),
        _ => make("after staging", CcChatPrGateTone::Pending),
    }
}

fn self_check_cell(g: &CcChatPrGateSelfCheckGateInput) -> CcChatPrGateCell {
    let label = match g.status {
        CcChatPrGateCheckStatus::Passed | CcChatPrGateCheckStatus::Failed => g
            .duration_ms
            .map(format_duration)
            .unwrap_or_else(|| status_raw(g.status).into()),
        _ => status_raw(g.status).into(),
    };
    CcChatPrGateCell {
        status: g.status,
        tone: tone_for_status(g.status),
        label,
        reused: false,
        is_error: false,
        is_deferred: false,
    }
}

fn live_self_check_cell(check: &CcChatPrGateCheckInput) -> CcChatPrGateCell {
    if check_is_deferred(check) {
        return CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Skipped,
            tone: CcChatPrGateTone::Pending,
            label: "GitHub CI".into(),
            reused: false,
            is_error: false,
            is_deferred: true,
        };
    }
    if check_is_error(check) {
        return CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Failed,
            tone: CcChatPrGateTone::Warning,
            label: check
                .cause_code
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "env error".into()),
            reused: false,
            is_error: true,
            is_deferred: false,
        };
    }
    match check.status {
        CcChatPrGateCheckStatus::Running => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Running,
            tone: CcChatPrGateTone::Running,
            label: check
                .progress_label
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("running…")
                .into(),
            reused: false,
            is_error: false,
            is_deferred: false,
        },
        CcChatPrGateCheckStatus::Pending => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Pending,
            tone: CcChatPrGateTone::Pending,
            label: "queued".into(),
            reused: false,
            is_error: false,
            is_deferred: false,
        },
        CcChatPrGateCheckStatus::Skipped => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Skipped,
            tone: CcChatPrGateTone::Pending,
            label: "skipped".into(),
            reused: false,
            is_error: false,
            is_deferred: false,
        },
        CcChatPrGateCheckStatus::Failed => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Failed,
            tone: CcChatPrGateTone::Failed,
            label: check
                .duration_ms
                .map(format_duration)
                .unwrap_or_else(|| "failed".into()),
            reused: false,
            is_error: false,
            is_deferred: false,
        },
        CcChatPrGateCheckStatus::Passed => {
            if check.reused {
                return CcChatPrGateCell {
                    status: CcChatPrGateCheckStatus::Passed,
                    tone: CcChatPrGateTone::Passed,
                    label: "cached".into(),
                    reused: true,
                    is_error: false,
                    is_deferred: false,
                };
            }
            CcChatPrGateCell {
                status: CcChatPrGateCheckStatus::Passed,
                tone: CcChatPrGateTone::Passed,
                label: check
                    .duration_ms
                    .map(format_duration)
                    .unwrap_or_else(|| "passed".into()),
                reused: false,
                is_error: false,
                is_deferred: false,
            }
        }
    }
}

fn staging_cell(check: &CcChatPrGateCheckInput, self_check_passed: bool) -> CcChatPrGateCell {
    if check_is_deferred(check) {
        return CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Skipped,
            tone: CcChatPrGateTone::Pending,
            label: "GitHub CI".into(),
            reused: false,
            is_error: false,
            is_deferred: true,
        };
    }
    if check_is_error(check) {
        return CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Failed,
            tone: CcChatPrGateTone::Warning,
            label: check
                .cause_code
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "env error".into()),
            reused: false,
            is_error: true,
            is_deferred: false,
        };
    }
    match check.status {
        CcChatPrGateCheckStatus::Running => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Running,
            tone: CcChatPrGateTone::Running,
            label: check
                .progress_label
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("running…")
                .into(),
            reused: false,
            is_error: false,
            is_deferred: false,
        },
        CcChatPrGateCheckStatus::Pending => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Pending,
            tone: CcChatPrGateTone::Pending,
            label: "queued".into(),
            reused: false,
            is_error: false,
            is_deferred: false,
        },
        CcChatPrGateCheckStatus::Skipped => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Skipped,
            tone: CcChatPrGateTone::Pending,
            label: "skipped".into(),
            reused: false,
            is_error: false,
            is_deferred: false,
        },
        CcChatPrGateCheckStatus::Failed => CcChatPrGateCell {
            status: CcChatPrGateCheckStatus::Failed,
            tone: CcChatPrGateTone::Failed,
            label: "failed".into(),
            reused: false,
            is_error: false,
            is_deferred: false,
        },
        CcChatPrGateCheckStatus::Passed => {
            if check.reused {
                return CcChatPrGateCell {
                    status: CcChatPrGateCheckStatus::Passed,
                    tone: CcChatPrGateTone::Passed,
                    label: "cached".into(),
                    reused: true,
                    is_error: false,
                    is_deferred: false,
                };
            }
            let ms = check.duration_ms.map(format_duration);
            if check.tier == 1 && self_check_passed {
                return CcChatPrGateCell {
                    status: CcChatPrGateCheckStatus::Passed,
                    tone: CcChatPrGateTone::Passed,
                    label: ms
                        .map(|m| format!("re-checked · {m}"))
                        .unwrap_or_else(|| "re-checked".into()),
                    reused: false,
                    is_error: false,
                    is_deferred: false,
                };
            }
            CcChatPrGateCell {
                status: CcChatPrGateCheckStatus::Passed,
                tone: CcChatPrGateTone::Passed,
                label: ms.unwrap_or_else(|| "passed".into()),
                reused: false,
                is_error: false,
                is_deferred: false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use vesper_client_store::turn_activity::TaPrGateSubcommand;

    fn mk_check(id: &str, name: &str, tier: i64, status: CcChatPrGateCheckStatus) -> TaPrGateCheck {
        TaPrGateCheck {
            id: id.into(),
            name: name.into(),
            tier,
            category: "verification".into(),
            status,
            summary: None,
            detail: None,
            command: None,
            source: None,
            duration_ms: None,
            blocking: true,
            started_at: None,
            last_output_at: None,
            progress_label: None,
            progress_done: None,
            progress_total: None,
            active_detail: None,
            tail_lines: Vec::new(),
            tail_total_lines: 0,
            reused: false,
            subcommands: Vec::new(),
            outcome: None,
            cause_code: None,
            retried: false,
        }
    }

    fn mk_sub(name: &str, outcome: Option<&str>) -> TaPrGateSubcommand {
        TaPrGateSubcommand {
            id: name.into(),
            name: name.into(),
            command: None,
            status: TaPrGateCheckStatus::Passed,
            duration_ms: None,
            progress_label: None,
            progress_done: None,
            progress_total: None,
            active_detail: None,
            outcome: outcome.map(Into::into),
            cause_code: None,
            retried: false,
        }
    }

    #[test]
    fn check_input_splits_deferred_subcommands() {
        let mut c = mk_check("tests", "Tests", 2, CcChatPrGateCheckStatus::Passed);
        c.subcommands = vec![mk_sub("Unit", None), mk_sub("E2E", Some("Deferred"))];
        let input = CcChatPrGateCheckInput::from(&c);
        assert_eq!(input.subcommand_names, vec!["Unit"]);
        assert_eq!(input.deferred_subcommands, vec!["E2E"]);
    }

    #[test]
    fn full_reuse_uses_passed_tone_collapses_fast_checks_and_builds_settled_summary() {
        let mut c1 = mk_check(
            "pr_contract",
            "PR contract",
            1,
            CcChatPrGateCheckStatus::Passed,
        );
        c1.duration_ms = Some(2);
        let mut c2 = mk_check(
            "clean_worktree",
            "Clean worktree",
            1,
            CcChatPrGateCheckStatus::Passed,
        );
        c2.duration_ms = Some(6);
        let mut c3 = mk_check("tests", "Tests pass", 2, CcChatPrGateCheckStatus::Passed);
        c3.reused = true;
        c3.command = Some("make test-rust".into());
        c3.subcommands = vec![mk_sub("Live stack end-to-end tests", Some("deferred"))];

        let pipeline = cc_chat_pr_gate_pipeline_from_report(
            CcChatPrGateReportInput {
                status: CcChatPrGateCheckStatus::Passed,
                duration_ms: Some(40),
                passed_count: 3,
                failed_count: 0,
                skipped_count: 0,
                running_count: 0,
                total_count: 3,
                gates_skipped: false,
                reuse_miss_reason: None,
                verdict: Some("passed".into()),
                error_count: 0,
                deferred_count: 1,
                checks: vec![c1, c2, c3],
                self_check: Some(CcChatPrGateSelfCheckInput {
                    status: CcChatPrGateCheckStatus::Passed,
                    passed_count: 3,
                    total_count: 3,
                    duration_ms: Some(1700),
                    checks: vec![
                        CcChatPrGateSelfCheckGateInput {
                            id: "pr_contract".into(),
                            status: CcChatPrGateCheckStatus::Passed,
                            duration_ms: Some(1),
                        },
                        CcChatPrGateSelfCheckGateInput {
                            id: "clean_worktree".into(),
                            status: CcChatPrGateCheckStatus::Passed,
                            duration_ms: Some(4),
                        },
                        CcChatPrGateSelfCheckGateInput {
                            id: "tests".into(),
                            status: CcChatPrGateCheckStatus::Passed,
                            duration_ms: Some(1500),
                        },
                    ],
                }),
            },
            Some("pending".into()),
            None,
        );
        assert!(pipeline.has_self_check);
        assert!(!pipeline.is_inconclusive);
        assert_eq!(pipeline.stages[0].detail, "3/3 · 1.7s");
        assert_eq!(pipeline.stages[1].detail, "1 cached · 40ms");
        assert_eq!(
            pipeline.rows[0].staging.as_ref().unwrap().label,
            "re-checked · 2ms"
        );
        let reused_cell = pipeline.rows[2].staging.as_ref().unwrap();
        assert_eq!(reused_cell.label, "cached");
        assert_eq!(reused_cell.tone, CcChatPrGateTone::Passed);
        assert_eq!(pipeline.rows[2].pool_badge.as_deref(), Some("linux-rust"));
        assert_eq!(pipeline.fast_passed_count, 2);
        assert_eq!(pipeline.fast_passed_duration_ms, Some(8));
        assert_eq!(
            pipeline.fast_passed_labels,
            vec!["PR contract", "Clean worktree"]
        );
        assert_eq!(pipeline.deferred_count, 1);
        assert_eq!(pipeline.deferred_names, vec!["Live stack end-to-end tests"]);
        assert_eq!(
            pipeline.settled_summary,
            "3/3 passed · 1 cached · 1 on CI · 40ms"
        );
    }

    #[test]
    fn inconclusive_env_error_uses_warning_tone_and_zero_code_failures() {
        let mut lint = mk_check(
            "lint",
            "Lint & format clean",
            2,
            CcChatPrGateCheckStatus::Passed,
        );
        lint.reused = true;
        let mut mac_build = mk_check(
            "build",
            "macOS Swift build",
            2,
            CcChatPrGateCheckStatus::Failed,
        );
        mac_build.command = Some("mac make -C macos build".into());
        mac_build.outcome = Some("error".into());
        mac_build.cause_code = Some("probe_failed".into());

        let pipeline = cc_chat_pr_gate_pipeline_from_report(
            CcChatPrGateReportInput {
                status: CcChatPrGateCheckStatus::Failed,
                duration_ms: Some(420),
                passed_count: 1,
                failed_count: 0,
                skipped_count: 0,
                running_count: 0,
                total_count: 2,
                gates_skipped: false,
                reuse_miss_reason: None,
                verdict: Some("inconclusive".into()),
                error_count: 1,
                deferred_count: 0,
                checks: vec![lint, mac_build],
                self_check: None,
            },
            Some("pending".into()),
            None,
        );

        assert!(pipeline.is_inconclusive);
        assert_eq!(pipeline.code_failed_count, 0);
        assert_eq!(pipeline.error_count, 1);
        assert_eq!(pipeline.stages[0].tone, CcChatPrGateTone::Warning);
        assert_eq!(pipeline.stages[0].detail, "1 env error");
        assert_eq!(pipeline.stages[1].tone, CcChatPrGateTone::Warning);
        assert_eq!(pipeline.stages[1].detail, "retry or let CI verify");
        assert!(pipeline.rows[1].is_error);
        assert_eq!(pipeline.rows[1].pool_badge.as_deref(), Some("mac"));
        let cell = pipeline.rows[1].staging.as_ref().unwrap();
        assert_eq!(cell.tone, CcChatPrGateTone::Warning);
        assert_eq!(cell.label, "probe_failed");
        assert!(cell.is_error);
    }
}
