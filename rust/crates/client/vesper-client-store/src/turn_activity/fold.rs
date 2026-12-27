//! Core turn activity folding: run-event correlation, step rails, plan checklists, subagent
//! swimlanes, decision narrations, PR quality gate live state, runner notices, recalled context,
//! and turn windows, ported from `ChatTurnActivity.swift`.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::events::{
    REPLY_BLOCK_TOOL, TaRunEvent, TaStatusInfo, TaToolCall, bare_tool, extract_memory_diffs,
    is_bookkeeping, is_failable_kind, json_int, json_str, parse_narration, status_of_tool,
    target_of_tool, thinking_heading, trimmed_single_line, val_str,
};
use super::script::{ScriptFold, TaScriptRun};
use super::timing::{
    DEFAULT_AMBER_SECONDS, DEFAULT_RED_SECONDS, TaGateLiveness, TaTurnTimingPhase, TimingTracker,
    evaluate_liveness, format_span, parse_epoch,
};

pub const NEXT_STEP_AFTER_MS: i64 = 8_000;
pub const QUIET_AFTER_MS: i64 = 120_000;
pub const QUIET_RUNNING_MS: i64 = 300_000;
pub const NEXT_STEP_KEY: &str = "next-step";
const PLAN_LIFECYCLE_STATE: &str = "plan";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TaStepState {
    Planned,
    Active,
    Done,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TaIntentTag {
    Approach,
    Surprise,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TaSubagentState {
    Queued,
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TaTurnOutcome {
    Done,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum TaActivePhase {
    Thinking { detail: Option<String> },
    WritingReply,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TaMemoryDiffAction {
    Created,
    Updated,
    Forgotten,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TaRunnerNoticeKind {
    ServiceReady,
    ServiceRecovered,
    ServiceFailed,
    ServiceSkipped,
    DockerUnavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TaRunnerNoticeTone {
    Positive,
    Info,
    Warning,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TaPrGateCheckStatus {
    Pending,
    Running,
    Passed,
    Failed,
    Skipped,
}

impl TaPrGateCheckStatus {
    pub fn from_raw(raw: &str) -> Self {
        match raw {
            "pending" => Self::Pending,
            "running" => Self::Running,
            "passed" => Self::Passed,
            "failed" => Self::Failed,
            "skipped" => Self::Skipped,
            _ => Self::Pending,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaSubagentLane {
    pub id: String,
    pub agent_type: String,
    pub role: Option<String>,
    pub tier: Option<String>,
    pub model: Option<String>,
    pub state: TaSubagentState,
    pub current_status: Option<TaStatusInfo>,
    pub current_target: Option<String>,
    pub tool_call_count: i64,
    pub started_at: Option<f64>,
    pub ended_at: Option<f64>,
    pub duration_ms: Option<i64>,
    pub error: Option<String>,
    pub isolated: bool,
    pub merge_status: Option<String>,
    pub files_changed: i64,
    pub lines_added: i64,
    pub lines_removed: i64,
    pub conflict_files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaDecisionNarration {
    pub text: String,
    #[uniffi(default = None)]
    pub tag: Option<TaIntentTag>,
    #[uniffi(default = 0.0)]
    pub at: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaTurnStep {
    pub key: String,
    pub title: String,
    pub state: TaStepState,
    #[uniffi(default = None)]
    pub kind: Option<String>,
    #[uniffi(default = false)]
    pub added: bool,
    #[uniffi(default = None)]
    pub detail: Option<String>,
    #[uniffi(default = None)]
    pub intent: Option<String>,
    #[uniffi(default = None)]
    pub tag: Option<TaIntentTag>,
    #[uniffi(default = false)]
    pub reasoning: bool,
    #[uniffi(default = None)]
    pub started_at: Option<f64>,
    #[uniffi(default = None)]
    pub ended_at: Option<f64>,
    #[uniffi(default = None)]
    pub script_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaTurnWindow {
    pub since: Option<String>,
    pub until: Option<String>,
    pub followup: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaTurnWindowEntry {
    pub message_id: String,
    pub window: TaTurnWindow,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaEndedTurn {
    pub outcome: TaTurnOutcome,
    pub since: String,
    pub until: Option<String>,
    pub end: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaEndedTurnEntry {
    pub message_id: String,
    pub ended: TaEndedTurn,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaChatMessageInput {
    pub id: String,
    pub role: String,
    pub created_at: String,
    pub run_id: Option<String>,
    pub turn_seq: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaThinkingBlock {
    pub seq: i64,
    pub text: String,
    pub heading: Option<String>,
    pub at: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaPlanProgress {
    pub steps: Vec<TaTurnStep>,
    pub completed: i64,
    pub failed: i64,
    pub total: i64,
    pub active_step: Option<TaTurnStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaMemoryDiff {
    pub id: String,
    pub action: TaMemoryDiffAction,
    pub memory_id: Option<String>,
    pub about: String,
    pub title: String,
    pub summary: String,
    pub previous_title: Option<String>,
    pub previous_summary: Option<String>,
    pub memory_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaRecalledContextItem {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub snippet: String,
    pub href: String,
    pub score: f64,
    pub pinned: bool,
    pub pin_scope: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaRecalledContext {
    pub items: Vec<TaRecalledContextItem>,
    pub elapsed_ms: Option<i64>,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaRunnerNotice {
    pub id: String,
    pub kind: TaRunnerNoticeKind,
    pub title: String,
    pub detail: Option<String>,
    pub services: Vec<String>,
    pub tone: TaRunnerNoticeTone,
    pub at: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaPrGateSubcommand {
    pub id: String,
    pub name: String,
    #[uniffi(default = None)]
    pub command: Option<String>,
    pub status: TaPrGateCheckStatus,
    #[uniffi(default = None)]
    pub duration_ms: Option<i64>,
    #[uniffi(default = None)]
    pub progress_label: Option<String>,
    #[uniffi(default = None)]
    pub progress_done: Option<i64>,
    #[uniffi(default = None)]
    pub progress_total: Option<i64>,
    #[uniffi(default = None)]
    pub active_detail: Option<String>,
    #[uniffi(default = None)]
    pub outcome: Option<String>,
    #[uniffi(default = None)]
    pub cause_code: Option<String>,
    #[uniffi(default = false)]
    pub retried: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaPrGateCheck {
    pub id: String,
    pub name: String,
    #[uniffi(default = 1)]
    pub tier: i64,
    #[uniffi(default = "verification")]
    pub category: String,
    pub status: TaPrGateCheckStatus,
    #[uniffi(default = None)]
    pub summary: Option<String>,
    #[uniffi(default = None)]
    pub detail: Option<String>,
    #[uniffi(default = None)]
    pub command: Option<String>,
    #[uniffi(default = None)]
    pub source: Option<String>,
    #[uniffi(default = None)]
    pub duration_ms: Option<i64>,
    #[uniffi(default = true)]
    pub blocking: bool,
    #[uniffi(default = None)]
    pub started_at: Option<f64>,
    #[uniffi(default = None)]
    pub last_output_at: Option<f64>,
    #[uniffi(default = None)]
    pub progress_label: Option<String>,
    #[uniffi(default = None)]
    pub progress_done: Option<i64>,
    #[uniffi(default = None)]
    pub progress_total: Option<i64>,
    #[uniffi(default = None)]
    pub active_detail: Option<String>,
    #[uniffi(default = [])]
    pub tail_lines: Vec<String>,
    #[uniffi(default = 0)]
    pub tail_total_lines: i64,
    #[uniffi(default = false)]
    pub reused: bool,
    #[uniffi(default = [])]
    pub subcommands: Vec<TaPrGateSubcommand>,
    #[uniffi(default = None)]
    pub outcome: Option<String>,
    #[uniffi(default = None)]
    pub cause_code: Option<String>,
    #[uniffi(default = false)]
    pub retried: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaPrGateLiveState {
    #[uniffi(default = "running")]
    pub phase: String,
    #[uniffi(default = "running")]
    pub status: String,
    #[uniffi(default = None)]
    pub preset: Option<String>,
    #[uniffi(default = None)]
    pub persona_name: Option<String>,
    #[uniffi(default = None)]
    pub repository: Option<String>,
    #[uniffi(default = None)]
    pub branch: Option<String>,
    #[uniffi(default = None)]
    pub config_source: Option<String>,
    #[uniffi(default = false)]
    pub config_modified: bool,
    #[uniffi(default = None)]
    pub draft_pr_url: Option<String>,
    #[uniffi(default = None)]
    pub draft_pr_number: Option<i64>,
    #[uniffi(default = None)]
    pub remediation_attempt: Option<i64>,
    #[uniffi(default = None)]
    pub max_remediation_attempts: Option<i64>,
    #[uniffi(default = None)]
    pub duration_ms: Option<i64>,
    #[uniffi(default = 0)]
    pub passed_count: i64,
    #[uniffi(default = 0)]
    pub failed_count: i64,
    #[uniffi(default = 0)]
    pub skipped_count: i64,
    #[uniffi(default = 0)]
    pub running_count: i64,
    #[uniffi(default = 0)]
    pub total_count: i64,
    #[uniffi(default = [])]
    pub checks: Vec<TaPrGateCheck>,
    #[uniffi(default = 0.0)]
    pub updated_at: f64,
    #[uniffi(default = None)]
    pub stage: Option<String>,
    #[uniffi(default = None)]
    pub head_sha: Option<String>,
    #[uniffi(default = None)]
    pub verdict: Option<String>,
    #[uniffi(default = 0)]
    pub error_count: i64,
    #[uniffi(default = 0)]
    pub deferred_count: i64,
}

#[uniffi::export]
impl TaPrGateLiveState {
    /// Staging progress belongs to the push card, not the run card.
    pub fn is_staging(&self) -> bool {
        self.stage.as_deref() == Some("staging")
    }

    pub fn is_running(&self) -> bool {
        self.status == "running"
            || self.running_count > 0
            || (self.phase != "finished"
                && self.checks.iter().any(|c| {
                    matches!(
                        c.status,
                        TaPrGateCheckStatus::Pending | TaPrGateCheckStatus::Running
                    )
                }))
    }

    pub fn completed_count(&self) -> i64 {
        self.passed_count + self.failed_count + self.error_count + self.skipped_count
    }

    /// Fingerprint of the run's shape, so view transitions fire only when rows start, finish,
    /// retry or change outcome (see `TaPrGateCheck::structural_animation_token`).
    pub fn structural_animation_token(&self) -> String {
        let checks = self
            .checks
            .iter()
            .map(TaPrGateCheck::structural_animation_token)
            .collect::<Vec<_>>()
            .join("|");
        format!(
            "{}:{}:{}:{checks}",
            self.phase,
            self.status,
            self.verdict.as_deref().unwrap_or("")
        )
    }

    pub fn running_checks(&self) -> Vec<TaPrGateCheck> {
        self.checks
            .iter()
            .filter(|c| c.status == TaPrGateCheckStatus::Running)
            .cloned()
            .collect()
    }

    /// Evaluates liveness across all concurrently running checks, picking the freshest active
    /// check so a quiet parallel lane does not falsely flag the overall gate run as quiet or
    /// stuck while another lane is streaming.
    pub fn active_liveness(&self, now_epoch: f64) -> Option<TaGateLiveness> {
        let freshest = self
            .checks
            .iter()
            .filter_map(|c| c.liveness(now_epoch))
            .min_by_key(|l| l.seconds_ago());
        freshest.or_else(|| {
            evaluate_liveness(
                Some(self.updated_at),
                now_epoch,
                DEFAULT_AMBER_SECONDS,
                DEFAULT_RED_SECONDS,
            )
        })
    }

    pub fn reused_count(&self) -> i64 {
        self.checks.iter().filter(|c| c.reused).count() as i64
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaTurnActivity {
    pub status: TaStatusInfo,
    pub active_target: Option<String>,
    pub opening_line: Option<String>,
    pub latest_narration: Option<TaDecisionNarration>,
    pub steps: Vec<TaTurnStep>,
    pub subagents: Vec<TaSubagentLane>,
    pub tool_call_count: i64,
    pub planned: bool,
    pub elapsed_ms: Option<i64>,
    pub phase_elapsed_ms: Option<i64>,
    pub timing_phase: TaTurnTimingPhase,
    pub thinking_duration_ms: i64,
    pub thinking_blocks: Vec<TaThinkingBlock>,
    pub recalled_context: Option<TaRecalledContext>,
    pub idle_ms: Option<i64>,
    pub between: bool,
    pub quiet: bool,
    pub active_phase: Option<TaActivePhase>,
    pub pr_gate_live: Option<TaPrGateLiveState>,
    pub pr_gate_staging: Option<TaPrGateLiveState>,
    pub runner_notices: Vec<TaRunnerNotice>,
    pub liveness: Option<TaGateLiveness>,
    pub scripts: Vec<TaScriptRun>,
}

/// A check may span the end of the visible event window. Only a matching
/// result can establish success, even when the overall turn finished normally.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaTestCommand {
    pub seq: i64,
    pub command: String,
    pub done: bool,
    pub failed: bool,
    pub output: Option<String>,
}

fn test_commands(calls: &[InternalCall]) -> Vec<TaTestCommand> {
    calls
        .iter()
        .filter_map(|entry| {
            let command =
                val_str(&entry.input, "command").or_else(|| val_str(&entry.input, "cmd"))?;
            let call = &entry.call;
            if status_of_tool(&call.tool, &entry.input).kind != "tests" {
                return None;
            }
            Some(TaTestCommand {
                seq: call.key,
                command: command.to_owned(),
                done: call.done,
                failed: call.failed,
                output: call.output.as_deref().map(|text| {
                    const LIMIT: usize = 8192;
                    if text.len() <= LIMIT {
                        return text.to_owned();
                    }
                    format!("…{}", &text[text.ceil_char_boundary(text.len() - LIMIT)..])
                }),
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaFinishedTurn {
    #[uniffi(default = [])]
    pub test_commands: Vec<TaTestCommand>,
    #[uniffi(default = [])]
    pub steps: Vec<TaTurnStep>,
    #[uniffi(default = None)]
    pub duration_ms: Option<i64>,
    #[uniffi(default = None)]
    pub thinking_duration_ms: Option<i64>,
    #[uniffi(default = [])]
    pub thinking_blocks: Vec<TaThinkingBlock>,
    #[uniffi(default = [])]
    pub memory_diffs: Vec<TaMemoryDiff>,
    #[uniffi(default = None)]
    pub recalled_context: Option<TaRecalledContext>,
    #[uniffi(default = [])]
    pub subagents: Vec<TaSubagentLane>,
    #[uniffi(default = 0)]
    pub tool_call_count: i64,
    #[uniffi(default = [])]
    pub scripts: Vec<TaScriptRun>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaFoldedSteps {
    pub earlier: i64,
    pub shown: Vec<TaTurnStep>,
    pub later: i64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaFoldedFailureSteps {
    pub earlier: i64,
    pub shown: Vec<TaTurnStep>,
}

// MARK: - Turn Windows & History

pub fn turn_windows(messages: &[TaChatMessageInput]) -> Vec<TaTurnWindowEntry> {
    let mut out = Vec::new();
    let mut since: Option<String> = None;
    let mut reply: Option<&TaChatMessageInput> = None;
    let mut followup = false;

    let close = |reply: Option<&TaChatMessageInput>,
                 since: &Option<String>,
                 until: Option<String>,
                 followup: bool,
                 out: &mut Vec<TaTurnWindowEntry>| {
        if let Some(r) = reply {
            out.push(TaTurnWindowEntry {
                message_id: r.id.clone(),
                window: TaTurnWindow {
                    since: since.clone(),
                    until,
                    followup,
                },
            });
        }
    };

    let turn_key = |m: &TaChatMessageInput| -> Option<String> {
        let seq = m.turn_seq?;
        Some(format!("{}:{seq}", m.run_id.as_deref().unwrap_or("")))
    };

    for m in messages {
        if m.role == "user" {
            if reply.is_none() && since.is_some() && m.run_id.is_none() && m.turn_seq.is_none() {
                continue;
            }
            close(
                reply,
                &since,
                Some(m.created_at.clone()),
                followup,
                &mut out,
            );
            since = Some(m.created_at.clone());
            reply = None;
            followup = false;
        } else if m.role == "assistant" {
            if let Some(prev) = reply
                && let (Some(curr_key), Some(prev_key)) = (turn_key(m), turn_key(prev))
                && curr_key != prev_key
            {
                close(
                    reply,
                    &since,
                    Some(prev.created_at.clone()),
                    followup,
                    &mut out,
                );
                since = Some(prev.created_at.clone());
                followup = true;
            }
            reply = Some(m);
        }
    }
    close(reply, &since, None, followup, &mut out);
    out
}

pub fn running_since(messages: &[TaChatMessageInput]) -> Option<String> {
    if messages.is_empty() {
        return None;
    }
    let mut i = messages.len() - 1;
    if messages[i].role == "user" {
        while i > 0
            && messages[i - 1].role == "user"
            && messages[i].run_id.is_none()
            && messages[i].turn_seq.is_none()
        {
            i -= 1;
        }
    }
    Some(messages[i].created_at.clone())
}

pub fn ended_turns(messages: &[TaChatMessageInput], running: bool) -> Vec<TaEndedTurnEntry> {
    let mut out = Vec::new();
    let mut open: Option<&TaChatMessageInput> = None;

    for m in messages {
        if m.role == "assistant" {
            open = None;
        } else if m.role == "system" && m.turn_seq.is_some() {
            if let Some(started) = open {
                out.push(TaEndedTurnEntry {
                    message_id: m.id.clone(),
                    ended: TaEndedTurn {
                        outcome: TaTurnOutcome::Failed,
                        since: started.created_at.clone(),
                        until: Some(m.created_at.clone()),
                        end: Some(parse_epoch(Some(&m.created_at))),
                    },
                });
                open = None;
            }
        } else if m.role == "user" {
            if let Some(started) = open
                && started.run_id.is_some()
                && m.run_id.is_none()
                && m.turn_seq.is_none()
            {
                continue;
            }
            if let Some(started) = open {
                out.push(TaEndedTurnEntry {
                    message_id: started.id.clone(),
                    ended: TaEndedTurn {
                        outcome: TaTurnOutcome::Stopped,
                        since: started.created_at.clone(),
                        until: Some(m.created_at.clone()),
                        end: None,
                    },
                });
            }
            open = Some(m);
        }
    }
    if let Some(started) = open
        && !running
    {
        out.push(TaEndedTurnEntry {
            message_id: started.id.clone(),
            ended: TaEndedTurn {
                outcome: TaTurnOutcome::Stopped,
                since: started.created_at.clone(),
                until: None,
                end: None,
            },
        });
    }
    out
}

pub fn historical_run_ids(
    messages: &[TaChatMessageInput],
    window_message_ids: &[String],
    ended_message_ids: &[String],
) -> Vec<String> {
    let window_set: HashSet<&str> = window_message_ids.iter().map(String::as_str).collect();
    let ended_set: HashSet<&str> = ended_message_ids.iter().map(String::as_str).collect();
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for m in messages {
        if !window_set.contains(m.id.as_str()) && !ended_set.contains(m.id.as_str()) {
            continue;
        }
        let Some(run_id) = m.run_id.as_deref() else {
            continue;
        };
        if run_id.is_empty() || !seen.insert(run_id.to_string()) {
            continue;
        }
        ids.push(run_id.to_string());
    }
    ids
}

// MARK: - Step Folding & Plan Progress

pub fn plan_progress(steps: &[TaTurnStep], planned: bool) -> Option<TaPlanProgress> {
    if !planned {
        return None;
    }
    let plan_only: Vec<TaTurnStep> = steps
        .iter()
        .filter(|s| s.key.contains('#'))
        .cloned()
        .collect();
    if plan_only.is_empty() {
        return None;
    }
    let completed = plan_only
        .iter()
        .filter(|s| s.state == TaStepState::Done)
        .count() as i64;
    let failed = plan_only
        .iter()
        .filter(|s| s.state == TaStepState::Failed)
        .count() as i64;
    let active_step = plan_only
        .iter()
        .find(|s| s.state == TaStepState::Active)
        .cloned();
    let total = plan_only.len() as i64;
    Some(TaPlanProgress {
        steps: plan_only,
        completed,
        failed,
        total,
        active_step,
    })
}

pub fn fold_steps(steps: &[TaTurnStep]) -> TaFoldedSteps {
    let done_keys: Vec<&str> = steps
        .iter()
        .filter(|s| s.state == TaStepState::Done)
        .map(|s| s.key.as_str())
        .collect();
    let hidden_done: HashSet<&str> = if done_keys.len() > 3 {
        done_keys[..done_keys.len() - 2].iter().copied().collect()
    } else {
        HashSet::new()
    };
    let planned_keys: Vec<&str> = steps
        .iter()
        .filter(|s| s.state == TaStepState::Planned)
        .map(|s| s.key.as_str())
        .collect();
    let hidden_planned: HashSet<&str> = if planned_keys.len() > 4 {
        planned_keys[4..].iter().copied().collect()
    } else {
        HashSet::new()
    };
    let shown = steps
        .iter()
        .filter(|s| {
            !hidden_done.contains(s.key.as_str()) && !hidden_planned.contains(s.key.as_str())
        })
        .cloned()
        .collect();
    TaFoldedSteps {
        earlier: if done_keys.len() > 3 {
            (done_keys.len() - 2) as i64
        } else {
            0
        },
        shown,
        later: planned_keys.len().saturating_sub(4) as i64,
    }
}

pub fn fold_steps_from_failure(steps: &[TaTurnStep]) -> TaFoldedFailureSteps {
    let at = steps
        .iter()
        .position(|s| s.state == TaStepState::Failed)
        .unwrap_or(0);
    TaFoldedFailureSteps {
        earlier: at as i64,
        shown: steps[at..].to_vec(),
    }
}

pub fn compact_subcommand_name(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    let lower = s.to_lowercase();
    for suffix in [" build", " tests", " lint", " typecheck"] {
        if lower.ends_with(suffix) && s.chars().count() > suffix.len() + 2 {
            let new_len = s.len() - suffix.len();
            s.truncate(new_len);
            break;
        }
    }
    s
}

pub fn compact_subcommand_breakdown(subcommands: &[TaPrGateSubcommand]) -> Option<String> {
    if subcommands.len() <= 1 {
        return None;
    }
    let parts: Vec<String> = subcommands
        .iter()
        .filter_map(|sub| {
            if sub.outcome.as_deref() == Some("deferred") {
                return None;
            }
            if !matches!(
                sub.status,
                TaPrGateCheckStatus::Passed | TaPrGateCheckStatus::Failed
            ) {
                return None;
            }
            let short = compact_subcommand_name(&sub.name);
            if let Some(ms) = sub.duration_ms {
                if ms >= 1000 {
                    return Some(format!("{short} {}", format_span(ms)));
                }
                if ms > 0 {
                    return Some(format!("{short} <1s"));
                }
            }
            Some(short)
        })
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}

// MARK: - Live & Finished Turn Folding

pub fn fold_turn_activity(
    events: &[TaRunEvent],
    since: Option<&str>,
    until: Option<&str>,
    now_epoch: f64,
) -> TaTurnActivity {
    let min_epoch = since.map(|s| parse_epoch(Some(s))).unwrap_or(0.0);
    let parsed = parse_event_window(events, since, until);

    let started = if since.is_some() {
        Some(min_epoch)
    } else {
        parsed.first_at
    };
    let elapsed_ms = started.map(|s| (((now_epoch - s) * 1000.0).round() as i64).max(0));
    let phase_elapsed_ms = parsed
        .timing
        .phase_start
        .map(|s| (((now_epoch - s) * 1000.0).round() as i64).max(0));
    let timing_phase = parsed
        .timing
        .timing_phase
        .unwrap_or(TaTurnTimingPhase::Thinking);
    let thinking_duration_ms = parsed.timing.closed_thinking_ms
        + if parsed.timing.timing_phase == Some(TaTurnTimingPhase::Thinking) {
            phase_elapsed_ms.unwrap_or(0)
        } else {
            0
        };
    let last_event = parsed.last_at.or(started);
    let idle_ms = last_event.map(|t| (((now_epoch - t) * 1000.0).round() as i64).max(0));
    let newest = parsed.calls.last();
    let done_at = newest.and_then(|n| {
        if n.call.done && n.call.tool != REPLY_BLOCK_TOOL {
            parsed.call_times.get(&n.call.key).and_then(|t| t.1)
        } else {
            None
        }
    });
    let between = done_at
        .map(|d| (((now_epoch - d) * 1000.0).round() as i64) >= NEXT_STEP_AFTER_MS)
        .unwrap_or(false);
    let quiet_threshold = if newest.is_some_and(|n| !n.call.done) {
        QUIET_RUNNING_MS
    } else {
        QUIET_AFTER_MS
    };
    let quiet = idle_ms.map(|ms| ms >= quiet_threshold).unwrap_or(false);

    let mut status = compute_status(&parsed.calls, between, parsed.active_phase.as_ref());
    let mut active_target =
        compute_active_target(&parsed.calls, between, parsed.active_phase.as_ref());
    let mut liveness: Option<TaGateLiveness> = None;

    let running_gate = parsed
        .pr_gate_staging
        .as_ref()
        .filter(|g| g.is_running())
        .or_else(|| parsed.pr_gate_live.as_ref().filter(|g| g.is_running()));

    if let Some(gate_live) = running_gate {
        status = TaStatusInfo::new("tests", "verifying PR quality gates");
        let running_list = gate_live.running_checks();
        if running_list.len() > 1 {
            let names = running_list
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            active_target = trimmed_single_line(
                &format!("{} gates in parallel · {names}", running_list.len()),
                52,
            );
            liveness = gate_live.active_liveness(now_epoch);
        } else if let Some(running) = running_list.first() {
            if let Some(prog) = running.progress_label.as_deref().filter(|s| !s.is_empty()) {
                active_target = trimmed_single_line(&format!("{} · {prog}", running.name), 52);
            } else if let Some(cmd) = running.command.as_deref().filter(|s| !s.is_empty()) {
                active_target = trimmed_single_line(&format!("{} · {cmd}", running.name), 52);
            } else {
                active_target = trimmed_single_line(&running.name, 52);
            }
            liveness = evaluate_liveness(
                running.last_output_at.or(running.started_at),
                now_epoch,
                DEFAULT_AMBER_SECONDS,
                DEFAULT_RED_SECONDS,
            )
            .or_else(|| {
                evaluate_liveness(
                    Some(gate_live.updated_at),
                    now_epoch,
                    DEFAULT_AMBER_SECONDS,
                    DEFAULT_RED_SECONDS,
                )
            });
        } else if let Some(branch) = gate_live.branch.as_deref().filter(|s| !s.is_empty()) {
            active_target = trimmed_single_line(branch, 52);
            liveness = evaluate_liveness(
                Some(gate_live.updated_at),
                now_epoch,
                DEFAULT_AMBER_SECONDS,
                DEFAULT_RED_SECONDS,
            );
        }
    } else if newest.is_some_and(|n| !n.call.done) {
        liveness = evaluate_liveness(
            last_event,
            now_epoch,
            DEFAULT_AMBER_SECONDS,
            DEFAULT_RED_SECONDS,
        );
    }

    let (steps, planned) = build_steps(
        &parsed.calls,
        &parsed.call_times,
        &parsed.call_narrations,
        between,
        parsed.active_phase.as_ref(),
        &parsed.plans,
        &parsed.scripts,
    );
    let tool_call_count = parsed
        .calls
        .iter()
        .filter(|c| c.call.tool != REPLY_BLOCK_TOOL && !is_bookkeeping(&c.call.tool))
        .count() as i64;

    TaTurnActivity {
        status,
        active_target,
        opening_line: parsed.opening_line,
        latest_narration: parsed.latest_narration,
        steps,
        subagents: parsed.subagents,
        tool_call_count,
        planned,
        elapsed_ms,
        phase_elapsed_ms,
        timing_phase,
        thinking_duration_ms,
        thinking_blocks: parsed.thinking_blocks,
        recalled_context: parsed.recalled_context,
        idle_ms,
        between,
        quiet,
        active_phase: parsed.active_phase,
        pr_gate_live: parsed.pr_gate_live,
        pr_gate_staging: parsed.pr_gate_staging,
        runner_notices: parsed.runner_notices,
        liveness,
        scripts: parsed.scripts.scripts(),
    }
}

pub fn fold_finished_turn(
    events: &[TaRunEvent],
    outcome: TaTurnOutcome,
    since: Option<&str>,
    until: Option<&str>,
    end: Option<f64>,
) -> TaFinishedTurn {
    let min_epoch = since.map(|s| parse_epoch(Some(s))).unwrap_or(0.0);
    let parsed = parse_event_window(events, since, until);
    let started = if since.is_some() {
        Some(min_epoch)
    } else {
        parsed.first_at
    };
    let last = end.or(parsed.last_at);
    let duration_ms = match (started, last) {
        (Some(s), Some(l)) => Some((((l - s) * 1000.0).round() as i64).max(0)),
        _ => None,
    };
    let thinking_duration_ms = if parsed.first_at.is_some()
        && started.is_some()
        && let Some(l) = last
    {
        let trailing = if parsed.timing.timing_phase == Some(TaTurnTimingPhase::Thinking)
            && let Some(phase_start) = parsed.timing.phase_start
        {
            (((l - phase_start) * 1000.0).round() as i64).max(0)
        } else {
            0
        };
        Some(parsed.timing.closed_thinking_ms + trailing)
    } else {
        None
    };

    let ta_calls: Vec<TaToolCall> = parsed.calls.iter().map(|c| c.call.clone()).collect();
    let memory_diffs = extract_memory_diffs(&ta_calls);
    let tool_call_count = parsed
        .calls
        .iter()
        .filter(|c| c.call.tool != REPLY_BLOCK_TOOL && !is_bookkeeping(&c.call.tool))
        .count() as i64;

    if tool_call_count == 0 {
        return TaFinishedTurn {
            test_commands: vec![],
            steps: Vec::new(),
            duration_ms,
            thinking_duration_ms,
            thinking_blocks: parsed.thinking_blocks,
            memory_diffs,
            recalled_context: parsed.recalled_context,
            subagents: parsed.subagents,
            tool_call_count: 0,
            scripts: parsed.scripts.scripts(),
        };
    }

    let (mut steps, _) = build_steps(
        &parsed.calls,
        &parsed.call_times,
        &parsed.call_narrations,
        false,
        None,
        &parsed.plans,
        &parsed.scripts,
    );
    for step in &mut steps {
        if step.state == TaStepState::Active {
            let script_failed = step
                .script_id
                .as_deref()
                .and_then(|id| parsed.scripts.by_id.get(id))
                .is_some_and(|s| s.status.failed());
            step.state = if outcome == TaTurnOutcome::Failed || script_failed {
                TaStepState::Failed
            } else {
                TaStepState::Done
            };
        }
    }

    TaFinishedTurn {
        test_commands: test_commands(&parsed.calls),
        steps,
        duration_ms,
        thinking_duration_ms,
        thinking_blocks: parsed.thinking_blocks,
        memory_diffs,
        recalled_context: parsed.recalled_context,
        subagents: parsed.subagents,
        tool_call_count,
        scripts: parsed.scripts.scripts(),
    }
}

// MARK: - Internal Event Window Parsing

struct InternalCall {
    call: TaToolCall,
    input: Value,
}

#[derive(Clone)]
struct PlanItem {
    id: String,
    title: String,
    state: TaStepState,
    detail: Option<String>,
}

struct PlanVersion {
    items: Vec<PlanItem>,
    call_index: usize,
}

struct PlanSnapshot {
    seq: i64,
    items: Vec<PlanItem>,
}

struct ParsedEventWindow {
    calls: Vec<InternalCall>,
    call_times: HashMap<i64, (f64, Option<f64>)>,
    call_narrations: HashMap<i64, TaDecisionNarration>,
    first_at: Option<f64>,
    last_at: Option<f64>,
    opening_line: Option<String>,
    latest_narration: Option<TaDecisionNarration>,
    active_phase: Option<TaActivePhase>,
    timing: TimingTracker,
    thinking_blocks: Vec<TaThinkingBlock>,
    plans: Vec<PlanSnapshot>,
    subagents: Vec<TaSubagentLane>,
    recalled_context: Option<TaRecalledContext>,
    pr_gate_live: Option<TaPrGateLiveState>,
    pr_gate_staging: Option<TaPrGateLiveState>,
    runner_notices: Vec<TaRunnerNotice>,
    scripts: ScriptFold,
}

fn parse_event_window(
    events: &[TaRunEvent],
    since: Option<&str>,
    until: Option<&str>,
) -> ParsedEventWindow {
    let min_epoch = since.map(|s| parse_epoch(Some(s))).unwrap_or(0.0);
    let max_epoch = until.map(|u| parse_epoch(Some(u))).unwrap_or(f64::INFINITY);

    let mut calls: Vec<InternalCall> = Vec::new();
    let mut open_calls: HashMap<String, usize> = HashMap::new();
    let mut open_tool_ids: HashSet<String> = HashSet::new();
    let mut call_times: HashMap<i64, (f64, Option<f64>)> = HashMap::new();
    let mut call_narrations: HashMap<i64, TaDecisionNarration> = HashMap::new();
    let mut first_at: Option<f64> = None;
    let mut last_at: Option<f64> = None;
    let mut first_assistant_text: Option<String> = None;
    let mut opening_line: Option<String> = None;
    let mut pending_narration: Option<TaDecisionNarration> = None;
    let mut latest_narration: Option<TaDecisionNarration> = None;
    let mut active_phase: Option<TaActivePhase> = None;
    let mut timing = TimingTracker::new(if since.is_some() {
        Some(min_epoch)
    } else {
        None
    });
    let mut thinking_blocks: Vec<TaThinkingBlock> = Vec::new();
    let mut plans: Vec<PlanSnapshot> = Vec::new();
    let mut subagent_order: Vec<String> = Vec::new();
    let mut subagent_by_id: HashMap<String, TaSubagentLane> = HashMap::new();
    let mut recalled_context: Option<TaRecalledContext> = None;
    let mut pr_gate_live: Option<TaPrGateLiveState> = None;
    let mut pr_gate_staging: Option<TaPrGateLiveState> = None;
    let mut runner_notices: Vec<TaRunnerNotice> = Vec::new();
    let mut scripts = ScriptFold::default();

    for e in events {
        let at = parse_epoch(Some(&e.at));
        if at < min_epoch || at > max_epoch {
            continue;
        }
        if first_at.is_none() {
            first_at = Some(at);
            timing.ensure_started(at);
        }
        last_at = Some(last_at.map_or(at, |l| l.max(at)));

        let payload_val: Value = serde_json::from_str(&e.payload_json).unwrap_or(Value::Null);
        let empty_map = Map::new();
        let payload = payload_val.as_object().unwrap_or(&empty_map);

        if payload.get("subagent").and_then(Value::as_bool) == Some(true) {
            ingest_subagent_event(
                &e.event_type,
                payload,
                at,
                &mut subagent_order,
                &mut subagent_by_id,
            );
            continue;
        }

        match e.event_type.as_str() {
            "tool_call" => {
                active_phase = None;
                if let Some(ref text) = first_assistant_text
                    && opening_line.is_none()
                {
                    opening_line = Some(text.chars().take(280).collect());
                }
                let id = json_str(payload, "id").unwrap_or("");
                let tool = json_str(payload, "tool").unwrap_or("");
                let input = payload
                    .get("input")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Map::new()));
                let input_json = serde_json::to_string(&input).unwrap_or_else(|_| "{}".to_string());
                if !id.is_empty() {
                    open_calls.insert(id.to_string(), calls.len());
                }
                open_tool_ids.insert(if id.is_empty() {
                    format!("#{}", e.seq)
                } else {
                    id.to_string()
                });
                timing.transition(TaTurnTimingPhase::Tool, at, false);
                calls.push(InternalCall {
                    call: TaToolCall {
                        key: e.seq,
                        tool: tool.to_string(),
                        input_json,
                        done: false,
                        output: None,
                        failed: false,
                    },
                    input,
                });
                call_times.insert(e.seq, (at, None));
                scripts.note_tool_call(e.seq, tool);
                if let Some(pending) = pending_narration.as_ref()
                    && !is_bookkeeping(tool)
                {
                    let cloned = pending.clone();
                    call_narrations.insert(e.seq, cloned.clone());
                    latest_narration = Some(cloned);
                    pending_narration = None;
                }
            }
            "tool_result" => {
                active_phase = None;
                if let Some(id) = json_str(payload, "id")
                    && let Some(&idx) = open_calls.get(id)
                {
                    calls[idx].call.done = true;
                    calls[idx].call.output = json_str(payload, "output").map(str::to_string);
                    if payload.get("is_error").and_then(Value::as_bool) == Some(true) {
                        calls[idx].call.failed = true;
                    }
                    let call_key = calls[idx].call.key;
                    if let Some(times) = call_times.get_mut(&call_key) {
                        times.1 = Some(at);
                    }
                    if open_tool_ids.remove(id) && open_tool_ids.is_empty() {
                        timing.transition(TaTurnTimingPhase::Thinking, at, false);
                    }
                }
            }
            "lifecycle" => {
                let state = json_str(payload, "state").unwrap_or("");
                if state == REPLY_BLOCK_TOOL {
                    active_phase = None;
                    timing.transition(TaTurnTimingPhase::WritingReply, at, true);
                    let kind = json_str(payload, "kind").unwrap_or("");
                    let mut map = Map::new();
                    map.insert("kind".to_string(), Value::String(kind.to_string()));
                    let input = Value::Object(map);
                    let input_json =
                        serde_json::to_string(&input).unwrap_or_else(|_| "{}".to_string());
                    calls.push(InternalCall {
                        call: TaToolCall {
                            key: e.seq,
                            tool: REPLY_BLOCK_TOOL.to_string(),
                            input_json,
                            done: true,
                            output: None,
                            failed: false,
                        },
                        input,
                    });
                    call_times.insert(e.seq, (at, Some(at)));
                } else if state == PLAN_LIFECYCLE_STATE {
                    plans.push(plan_snapshot(e.seq, payload.get("steps")));
                } else if state == "context_recalled" {
                    if let Some(parsed_recall) = parse_recalled_context(payload) {
                        recalled_context = Some(parsed_recall);
                    }
                } else if state == "pr_gates" {
                    if let Some(parsed_gates) = parse_pr_gate_live(payload, at) {
                        if parsed_gates.is_staging() {
                            pr_gate_staging = Some(parsed_gates);
                        } else {
                            pr_gate_live = Some(parsed_gates);
                        }
                    }
                } else if let Some(notice) = parse_runner_notice(state, payload, at) {
                    runner_notices.retain(|n| n.id != notice.id);
                    runner_notices.push(notice);
                } else if state == "checking_tool" {
                    let tool = json_str(payload, "tool").map(str::trim).unwrap_or("");
                    let detail = if tool.is_empty() {
                        "Checking tool…".to_string()
                    } else {
                        format!("Checking {tool}…")
                    };
                    active_phase = Some(TaActivePhase::Thinking {
                        detail: Some(detail),
                    });
                } else if state == "tool_auto_approved" {
                    if let Some(TaActivePhase::Thinking { detail: Some(d) }) = &active_phase
                        && d.starts_with("Checking ")
                    {
                        active_phase = Some(TaActivePhase::Thinking { detail: None });
                    }
                } else if state == "activity" {
                    let phase = json_str(payload, "phase").unwrap_or("");
                    if phase == "thinking" {
                        let detail = json_str(payload, "detail")
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let prev_detail = match &active_phase {
                            Some(TaActivePhase::Thinking { detail }) => detail.clone(),
                            _ => None,
                        };
                        active_phase = Some(TaActivePhase::Thinking {
                            detail: detail.or(prev_detail),
                        });
                        if open_tool_ids.is_empty() {
                            timing.transition(TaTurnTimingPhase::Thinking, at, false);
                        }
                    } else if phase == "writing_reply" {
                        active_phase = Some(TaActivePhase::WritingReply);
                        if open_tool_ids.is_empty() {
                            timing.transition(TaTurnTimingPhase::WritingReply, at, false);
                        }
                    }
                }
            }
            "message" => {
                let kind = json_str(payload, "kind").unwrap_or("");
                let role = json_str(payload, "role").unwrap_or("");
                let text = json_str(payload, "text").map(str::trim).unwrap_or("");
                if kind == "thinking" {
                    let heading = thinking_heading(text);
                    active_phase = Some(TaActivePhase::Thinking {
                        detail: heading.clone(),
                    });
                    if !text.is_empty() {
                        thinking_blocks.push(TaThinkingBlock {
                            seq: e.seq,
                            text: text.to_string(),
                            heading,
                            at,
                        });
                    }
                    if open_tool_ids.is_empty() {
                        timing.transition(TaTurnTimingPhase::Thinking, at, false);
                    }
                } else if role == "assistant" && kind.is_empty() {
                    active_phase = None;
                    if !text.is_empty() {
                        if first_assistant_text.is_none() {
                            first_assistant_text = Some(text.to_string());
                        } else if let Some(parsed) = parse_narration(text) {
                            let opening_norm = opening_line
                                .as_deref()
                                .or(first_assistant_text.as_deref())
                                .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "));
                            let is_opening_echo = parsed.tag.is_none()
                                && opening_norm.as_deref() == Some(parsed.text.as_str());
                            if !is_opening_echo {
                                let narration = TaDecisionNarration {
                                    text: parsed.text,
                                    tag: parsed.tag,
                                    at,
                                };
                                if narration.tag.is_some() {
                                    latest_narration = Some(narration.clone());
                                }
                                pending_narration = Some(narration);
                            }
                        }
                    }
                    if open_tool_ids.is_empty() {
                        timing.transition(TaTurnTimingPhase::WritingReply, at, false);
                    }
                }
            }
            "script" => {
                scripts.ingest(payload, at);
            }
            _ => {}
        }
    }

    let subagents = subagent_order
        .iter()
        .filter_map(|id| subagent_by_id.get(id).cloned())
        .collect();

    ParsedEventWindow {
        calls,
        call_times,
        call_narrations,
        first_at,
        last_at,
        opening_line,
        latest_narration,
        active_phase,
        timing,
        thinking_blocks,
        plans,
        subagents,
        recalled_context,
        pr_gate_live,
        pr_gate_staging,
        runner_notices,
        scripts,
    }
}

fn ingest_subagent_event(
    event_type: &str,
    payload: &Map<String, Value>,
    at: f64,
    subagent_order: &mut Vec<String>,
    subagent_by_id: &mut HashMap<String, TaSubagentLane>,
) {
    let Some(sub_id) = json_str(payload, "subagent_id").filter(|s| !s.is_empty()) else {
        return;
    };
    if !subagent_by_id.contains_key(sub_id) {
        subagent_order.push(sub_id.to_string());
        subagent_by_id.insert(sub_id.to_string(), TaSubagentLane::queued(sub_id));
    }
    if let Some(lane) = subagent_by_id.get_mut(sub_id) {
        lane.ingest(event_type, payload, at);
    }
}

impl TaSubagentLane {
    /// A lane no event has described yet.
    pub fn queued(id: &str) -> Self {
        Self {
            id: id.to_string(),
            agent_type: "subagent".to_string(),
            role: None,
            tier: None,
            model: None,
            state: TaSubagentState::Queued,
            current_status: None,
            current_target: None,
            tool_call_count: 0,
            started_at: None,
            ended_at: None,
            duration_ms: None,
            error: None,
            isolated: false,
            merge_status: None,
            files_changed: 0,
            lines_added: 0,
            lines_removed: 0,
            conflict_files: Vec::new(),
        }
    }

    /// Folds one `subagent: true` event into its lane. Clients that page through a run's events
    /// call this directly, so a lane survives between pages.
    pub fn ingest(&mut self, event_type: &str, payload: &Map<String, Value>, at: f64) {
        fold_lane_event(self, event_type, payload, at);
    }
}

fn fold_lane_event(
    lane: &mut TaSubagentLane,
    event_type: &str,
    payload: &Map<String, Value>,
    at: f64,
) {
    if let Some(agent_type) = json_str(payload, "subagent_type").filter(|s| !s.is_empty()) {
        lane.agent_type = agent_type.to_string();
    }
    if let Some(role) = json_str(payload, "subagent_role").filter(|s| !s.is_empty()) {
        lane.role = Some(role.to_string());
    }
    if let Some(tier) = json_str(payload, "subagent_tier").filter(|s| !s.is_empty()) {
        lane.tier = Some(tier.to_string());
    }
    if let Some(model) = json_str(payload, "subagent_model").filter(|s| !s.is_empty()) {
        lane.model = Some(model.to_string());
    }

    match event_type {
        "lifecycle" => match json_str(payload, "state").unwrap_or("") {
            "subagent_queued" => {
                if let Some(isolated) = payload.get("isolated").and_then(Value::as_bool) {
                    lane.isolated = isolated;
                }
                if !matches!(
                    lane.state,
                    TaSubagentState::Running | TaSubagentState::Done | TaSubagentState::Failed
                ) {
                    lane.state = TaSubagentState::Queued;
                }
            }
            "subagent_started" => {
                if let Some(isolated) = payload.get("isolated").and_then(Value::as_bool) {
                    lane.isolated = isolated;
                }
                lane.state = TaSubagentState::Running;
                if lane.started_at.is_none() {
                    lane.started_at = Some(at);
                }
            }
            "subagent_finished" => {
                if let Some(isolated) = payload.get("isolated").and_then(Value::as_bool) {
                    lane.isolated = isolated;
                }
                let status = json_str(payload, "status").unwrap_or("");
                lane.state = if status == "failed" {
                    TaSubagentState::Failed
                } else {
                    TaSubagentState::Done
                };
                lane.ended_at = Some(at);
                if let Some(err) = json_str(payload, "error").filter(|s| !s.is_empty()) {
                    lane.error = Some(err.to_string());
                }
                if let Some(ms) = json_str(payload, "merge_status").filter(|s| !s.is_empty()) {
                    lane.merge_status = Some(ms.to_string());
                }
                if let Some(files) = json_int(payload.get("files_changed")) {
                    lane.files_changed = files.max(0);
                }
                if let Some(added) = json_int(payload.get("lines_added")) {
                    lane.lines_added = added.max(0);
                }
                if let Some(removed) = json_int(payload.get("lines_removed")) {
                    lane.lines_removed = removed.max(0);
                }
                if let Some(arr) = payload.get("conflict_files").and_then(Value::as_array) {
                    lane.conflict_files = arr
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                }
                if let Some(count) = json_int(payload.get("tool_calls")) {
                    lane.tool_call_count = lane.tool_call_count.max(count);
                }
                if let Some(dur) = json_int(payload.get("duration_ms")) {
                    lane.duration_ms = Some(dur);
                } else if let Some(start) = lane.started_at {
                    lane.duration_ms = Some((((at - start) * 1000.0).round() as i64).max(0));
                }
                lane.current_status = None;
                lane.current_target = None;
            }
            _ => {}
        },
        "tool_call" => {
            if lane.state == TaSubagentState::Queued {
                lane.state = TaSubagentState::Running;
                if lane.started_at.is_none() {
                    lane.started_at = Some(at);
                }
            }
            let tool = json_str(payload, "tool").unwrap_or("");
            let default_obj = Value::Object(Map::new());
            let input = payload.get("input").unwrap_or(&default_obj);
            if !is_bookkeeping(tool) {
                lane.tool_call_count += 1;
                lane.current_status = Some(status_of_tool(tool, input));
                lane.current_target = target_of_tool(tool, input);
            }
        }
        _ => {}
    }
}

fn parse_runner_notice(
    state: &str,
    payload: &Map<String, Value>,
    at: f64,
) -> Option<TaRunnerNotice> {
    let services: Vec<String> = if let Some(arr) = payload.get("services").and_then(Value::as_array)
    {
        arr.iter()
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    } else if let Some(svc) = json_str(payload, "service").filter(|s| !s.is_empty()) {
        vec![svc.to_string()]
    } else {
        Vec::new()
    };
    let reason = json_str(payload, "reason")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let service_label = if services.is_empty() {
        "Test services".to_string()
    } else {
        services
            .iter()
            .map(|s| {
                if s.eq_ignore_ascii_case("postgres") {
                    "Postgres".to_string()
                } else {
                    capitalize_first(s)
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };

    match state {
        "services_ready" => {
            let ms = json_int(payload.get("ms"));
            let detail = ms
                .filter(|&m| m >= 1000)
                .map(|m| format!("Ready in {}", format_span(m)));
            Some(TaRunnerNotice {
                id: format!("services_ready:{}", services.join(",")),
                kind: TaRunnerNoticeKind::ServiceReady,
                title: format!("{service_label} ready"),
                detail,
                services,
                tone: TaRunnerNoticeTone::Positive,
                at,
            })
        }
        "services_recovered" => Some(TaRunnerNotice {
            id: format!("services_recovered:{}", services.join(",")),
            kind: TaRunnerNoticeKind::ServiceRecovered,
            title: format!("{service_label} test service conflict recovered"),
            detail: reason.or_else(|| {
                Some("Removed stale container from an interrupted turn retry.".to_string())
            }),
            services,
            tone: TaRunnerNoticeTone::Warning,
            at,
        }),
        "services_failed" => Some(TaRunnerNotice {
            id: "services_failed".to_string(),
            kind: TaRunnerNoticeKind::ServiceFailed,
            title: "Test services failed to start".to_string(),
            detail: reason.or_else(|| {
                Some("Database tests will fail closed until services recover.".to_string())
            }),
            services,
            tone: TaRunnerNoticeTone::Danger,
            at,
        }),
        "services_skipped" => Some(TaRunnerNotice {
            id: format!("services_skipped:{}", services.join(",")),
            kind: TaRunnerNoticeKind::ServiceSkipped,
            title: format!("{service_label} skipped"),
            detail: reason,
            services,
            tone: TaRunnerNoticeTone::Info,
            at,
        }),
        "docker_unavailable" => Some(TaRunnerNotice {
            id: "docker_unavailable".to_string(),
            kind: TaRunnerNoticeKind::DockerUnavailable,
            title: "Docker sandbox unavailable".to_string(),
            detail: reason,
            services,
            tone: TaRunnerNoticeTone::Warning,
            at,
        }),
        _ => None,
    }
}

/// Streaming progress carries output tails that are omitted from stored events.
pub fn pr_gate_progress(
    event: &crate::sse_monitors::sse::SeRunEventPushPayload,
) -> Option<TaPrGateLiveState> {
    if event.event_type != "lifecycle" {
        return None;
    }
    let payload: Value = serde_json::from_str(&event.payload_json).ok()?;
    if payload["state"] != "pr_gates" || payload["phase"] != "progress" {
        return None;
    }
    parse_pr_gate_live(payload.as_object()?, parse_epoch(Some(&event.at)))
}

/// Lifecycle snapshots and stored push reports share the same gate fields.
pub fn parse_pr_gate_live(payload: &Map<String, Value>, at: f64) -> Option<TaPrGateLiveState> {
    let raw_checks = payload.get("checks").and_then(Value::as_array)?;
    let mut checks = Vec::with_capacity(raw_checks.len());
    for raw in raw_checks {
        let Some(obj) = raw.as_object() else {
            continue;
        };
        let Some(id) = json_str(obj, "id").filter(|s| !s.is_empty()) else {
            continue;
        };
        let name = json_str(obj, "name").unwrap_or(id).to_string();
        let tier = json_int(obj.get("tier")).unwrap_or(1);
        let category = json_str(obj, "category")
            .unwrap_or("verification")
            .to_string();
        let status = TaPrGateCheckStatus::from_raw(json_str(obj, "status").unwrap_or("pending"));
        let blocking = obj.get("blocking").and_then(Value::as_bool).unwrap_or(true);
        let reused = obj
            .get("reused")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| json_str(obj, "summary").is_some_and(|s| s.contains("(reused")));
        let started_at = json_str(obj, "started_at")
            .map(|s| parse_epoch(Some(s)))
            .filter(|&e| e > 0.0);
        let last_output_at = json_str(obj, "last_output_at")
            .map(|s| parse_epoch(Some(s)))
            .filter(|&e| e > 0.0);
        let tail_lines: Vec<String> = obj
            .get("tail_lines")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let subcommands: Vec<TaPrGateSubcommand> = obj
            .get("subcommands")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .enumerate()
                    .filter_map(|(idx, item)| {
                        let s = item.as_object()?;
                        let sname = json_str(s, "name").filter(|n| !n.is_empty())?;
                        Some(TaPrGateSubcommand {
                            id: format!("{idx}:{sname}"),
                            name: sname.to_string(),
                            command: json_str(s, "command").map(str::to_string),
                            status: TaPrGateCheckStatus::from_raw(
                                json_str(s, "status").unwrap_or("pending"),
                            ),
                            duration_ms: json_int(s.get("duration_ms")),
                            progress_label: json_str(s, "progress_label").map(str::to_string),
                            progress_done: json_int(s.get("progress_done")),
                            progress_total: json_int(s.get("progress_total")),
                            active_detail: json_str(s, "active_detail").map(str::to_string),
                            outcome: json_str(s, "outcome").map(str::to_string),
                            cause_code: json_str(s, "cause_code").map(str::to_string),
                            retried: s.get("retried").and_then(Value::as_bool).unwrap_or(false),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let tail_total_lines =
            json_int(obj.get("tail_total_lines")).unwrap_or(tail_lines.len() as i64);

        checks.push(TaPrGateCheck {
            id: id.to_string(),
            name,
            tier,
            category,
            status,
            summary: json_str(obj, "summary").map(str::to_string),
            detail: json_str(obj, "detail").map(str::to_string),
            command: json_str(obj, "command").map(str::to_string),
            source: json_str(obj, "source").map(str::to_string),
            duration_ms: json_int(obj.get("duration_ms")),
            blocking,
            started_at,
            last_output_at,
            progress_label: json_str(obj, "progress_label").map(str::to_string),
            progress_done: json_int(obj.get("progress_done")),
            progress_total: json_int(obj.get("progress_total")),
            active_detail: json_str(obj, "active_detail").map(str::to_string),
            tail_lines,
            tail_total_lines,
            reused,
            subcommands,
            outcome: json_str(obj, "outcome").map(str::to_string),
            cause_code: json_str(obj, "cause_code").map(str::to_string),
            retried: obj.get("retried").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    if checks.is_empty() {
        return None;
    }
    let config_modified = payload
        .get("config_modified")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let passed_count = json_int(payload.get("passed_count")).unwrap_or_else(|| {
        checks
            .iter()
            .filter(|c| c.status == TaPrGateCheckStatus::Passed)
            .count() as i64
    });
    let failed_count = json_int(payload.get("failed_count")).unwrap_or_else(|| {
        checks
            .iter()
            .filter(|c| c.status == TaPrGateCheckStatus::Failed)
            .count() as i64
    });
    let skipped_count = json_int(payload.get("skipped_count")).unwrap_or_else(|| {
        checks
            .iter()
            .filter(|c| c.status == TaPrGateCheckStatus::Skipped)
            .count() as i64
    });
    let running_count = json_int(payload.get("running_count")).unwrap_or_else(|| {
        checks
            .iter()
            .filter(|c| c.status == TaPrGateCheckStatus::Running)
            .count() as i64
    });
    let total_count = json_int(payload.get("total_count")).unwrap_or(checks.len() as i64);

    let error_count = json_int(payload.get("error_count")).unwrap_or_else(|| {
        checks
            .iter()
            .filter(|c| c.outcome.as_deref() == Some("error"))
            .count() as i64
    });
    let deferred_count = json_int(payload.get("deferred_count")).unwrap_or_else(|| {
        checks
            .iter()
            .map(|c| {
                if c.outcome.as_deref() == Some("deferred") {
                    1
                } else {
                    c.subcommands
                        .iter()
                        .filter(|s| s.outcome.as_deref() == Some("deferred"))
                        .count()
                }
            })
            .sum::<usize>() as i64
    });

    Some(TaPrGateLiveState {
        phase: json_str(payload, "phase").unwrap_or("running").to_string(),
        status: json_str(payload, "status").unwrap_or("running").to_string(),
        preset: json_str(payload, "preset").map(str::to_string),
        persona_name: json_str(payload, "persona_name").map(str::to_string),
        repository: json_str(payload, "repository").map(str::to_string),
        branch: json_str(payload, "branch").map(str::to_string),
        config_source: json_str(payload, "config_source").map(str::to_string),
        config_modified,
        draft_pr_url: json_str(payload, "draft_pr_url").map(str::to_string),
        draft_pr_number: json_int(payload.get("draft_pr_number")),
        remediation_attempt: json_int(payload.get("remediation_attempt")),
        max_remediation_attempts: json_int(payload.get("max_remediation_attempts")),
        duration_ms: json_int(payload.get("duration_ms")),
        passed_count,
        failed_count,
        skipped_count,
        running_count,
        total_count,
        checks,
        updated_at: at,
        stage: json_str(payload, "stage").map(str::to_string),
        head_sha: json_str(payload, "head_sha").map(str::to_string),
        verdict: json_str(payload, "verdict").map(str::to_string),
        error_count,
        deferred_count,
    })
}

fn parse_recalled_context(payload: &Map<String, Value>) -> Option<TaRecalledContext> {
    let raw_items = payload.get("items").and_then(Value::as_array)?;
    let mut items = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        let Some(obj) = raw.as_object() else {
            continue;
        };
        let Some(id) = json_str(obj, "id").filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(kind) = json_str(obj, "kind").filter(|s| !s.is_empty()) else {
            continue;
        };
        let title = json_str(obj, "title").unwrap_or("");
        let score = obj.get("score").and_then(Value::as_f64).unwrap_or(0.0);
        let pinned = obj.get("pinned").and_then(Value::as_bool).unwrap_or(false);
        items.push(TaRecalledContextItem {
            id: id.to_string(),
            kind: kind.to_string(),
            title: if title.is_empty() {
                id.to_string()
            } else {
                title.to_string()
            },
            subtitle: json_str(obj, "subtitle").map(str::to_string),
            snippet: json_str(obj, "snippet").unwrap_or("").to_string(),
            href: json_str(obj, "href").unwrap_or("").to_string(),
            score,
            pinned,
            pin_scope: json_str(obj, "pin_scope").map(str::to_string),
            reason: json_str(obj, "reason").map(str::to_string),
        });
    }
    if items.is_empty() {
        return None;
    }
    Some(TaRecalledContext {
        items,
        elapsed_ms: json_int(payload.get("elapsed_ms")),
        model: json_str(payload, "model").map(str::to_string),
    })
}

fn compute_active_target(
    calls: &[InternalCall],
    between: bool,
    phase: Option<&TaActivePhase>,
) -> Option<String> {
    if let Some(newest) = calls.last()
        && !newest.call.done
        && newest.call.tool != REPLY_BLOCK_TOOL
        && !is_bookkeeping(&newest.call.tool)
    {
        return target_of_tool(&newest.call.tool, &newest.input);
    }
    if matches!(phase, Some(TaActivePhase::WritingReply)) {
        return None;
    }
    if let Some(TaActivePhase::Thinking { detail: Some(d) }) = phase
        && !d.is_empty()
    {
        return Some(d.clone());
    }
    // Same rule as the steps' "Planning the next step" row: once the newest tool is done and the
    // harness reports thinking, the card stops pointing at that finished tool.
    if between || phase.is_some() {
        return None;
    }
    let newest = calls.last()?;
    if newest.call.tool == REPLY_BLOCK_TOOL || is_bookkeeping(&newest.call.tool) {
        return None;
    }
    target_of_tool(&newest.call.tool, &newest.input)
}

fn compute_status(
    calls: &[InternalCall],
    between: bool,
    phase: Option<&TaActivePhase>,
) -> TaStatusInfo {
    if let Some(newest) = calls.last()
        && (newest.call.tool == REPLY_BLOCK_TOOL || !newest.call.done)
    {
        return status_of_tool(&newest.call.tool, &newest.input);
    }
    if matches!(phase, Some(TaActivePhase::WritingReply)) {
        return TaStatusInfo::new("writing-reply", "drafting a reply");
    }
    let Some(newest) = calls.last() else {
        return TaStatusInfo::new("thinking", "thinking");
    };
    // Match the steps' "Planning the next step" row, which any thinking phase opens (with or
    // without a heading), so the card and the list never disagree about what is happening.
    if between || matches!(phase, Some(TaActivePhase::Thinking { .. })) {
        return TaStatusInfo::new("next-step", "planning the next step");
    }
    status_of_tool(&newest.call.tool, &newest.input)
}

fn plan_snapshot(seq: i64, steps: Option<&Value>) -> PlanSnapshot {
    let Some(rows) = steps.and_then(Value::as_array) else {
        return PlanSnapshot {
            seq,
            items: Vec::new(),
        };
    };
    let mut items = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let title = val_str(row, "title").unwrap_or("");
        if title.trim().is_empty() {
            continue;
        }
        let id = val_str(row, "id").unwrap_or("");
        let detail = val_str(row, "detail")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        items.push(PlanItem {
            id: if id.is_empty() {
                (i + 1).to_string()
            } else {
                id.to_string()
            },
            title: title.to_string(),
            state: plan_state(val_str(row, "status").unwrap_or("")),
            detail,
        });
    }
    PlanSnapshot { seq, items }
}

fn plan_state(raw: &str) -> TaStepState {
    match raw {
        "completed" => TaStepState::Done,
        "failed" => TaStepState::Failed,
        "in_progress" => TaStepState::Active,
        _ => TaStepState::Planned,
    }
}

fn plan_versions(calls: &[InternalCall], plans: &[PlanSnapshot]) -> Vec<PlanVersion> {
    if !plans.is_empty() {
        return plans
            .iter()
            .map(|plan| PlanVersion {
                items: plan.items.clone(),
                call_index: calls
                    .iter()
                    .position(|c| c.call.key > plan.seq)
                    .unwrap_or(calls.len()),
            })
            .collect();
    }

    static RE_TASK_ID: OnceLock<Regex> = OnceLock::new();
    let re_task_id = RE_TASK_ID.get_or_init(|| Regex::new(r"#(\d+)").unwrap());

    let mut versions = Vec::new();
    let mut tasks: Vec<PlanItem> = Vec::new();

    for (idx, ic) in calls.iter().enumerate() {
        let tool = bare_tool(&ic.call.tool);
        match tool.as_str() {
            "TodoWrite" | "todowrite" => {
                let Some(items) = ic.input.get("todos").and_then(Value::as_array) else {
                    continue;
                };
                let mut parsed = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    let title = val_str(item, "content").unwrap_or("");
                    let raw_state = val_str(item, "status").unwrap_or("");
                    if title.is_empty() || raw_state == "cancelled" {
                        continue;
                    }
                    parsed.push(PlanItem {
                        id: i.to_string(),
                        title: title.to_string(),
                        state: plan_state(raw_state),
                        detail: None,
                    });
                }
                versions.push(PlanVersion {
                    items: parsed,
                    call_index: idx,
                });
            }
            "TaskCreate" => {
                let subject = val_str(&ic.input, "subject").unwrap_or("").to_string();
                let id = ic
                    .call
                    .output
                    .as_deref()
                    .and_then(|out| re_task_id.captures(out))
                    .and_then(|caps| caps.get(1))
                    .map(|m| m.as_str().to_string())
                    .unwrap_or_else(|| (tasks.len() + 1).to_string());
                tasks.push(PlanItem {
                    id,
                    title: subject,
                    state: TaStepState::Planned,
                    detail: None,
                });
                versions.push(PlanVersion {
                    items: tasks.clone(),
                    call_index: idx,
                });
            }
            "TaskUpdate" => {
                let id = val_str(&ic.input, "taskId").unwrap_or("");
                if !tasks.iter().any(|t| t.id == id) {
                    continue;
                }
                let status = val_str(&ic.input, "status").unwrap_or("");
                if status == "deleted" {
                    tasks.retain(|t| t.id != id);
                } else {
                    let next_subject = val_str(&ic.input, "subject").filter(|s| !s.is_empty());
                    for item in &mut tasks {
                        if item.id == id {
                            if let Some(subj) = next_subject {
                                item.title = subj.to_string();
                            }
                            if !status.is_empty() {
                                item.state = plan_state(status);
                            }
                        }
                    }
                }
                versions.push(PlanVersion {
                    items: tasks.clone(),
                    call_index: idx,
                });
            }
            _ => {}
        }
    }
    versions
}

struct PlanStepWork {
    kind: String,
    failed: bool,
    detail: Option<String>,
    narration: Option<TaDecisionNarration>,
}

fn plan_work(
    calls: &[InternalCall],
    call_narrations: &HashMap<i64, TaDecisionNarration>,
    versions: &[PlanVersion],
) -> HashMap<String, PlanStepWork> {
    let mut work: HashMap<String, PlanStepWork> = HashMap::new();
    let mut v: isize = -1;
    for (i, ic) in calls.iter().enumerate() {
        while ((v + 1) as usize) < versions.len() && versions[(v + 1) as usize].call_index <= i {
            v += 1;
        }
        if v < 0 || is_bookkeeping(&ic.call.tool) || ic.call.tool == REPLY_BLOCK_TOOL {
            continue;
        }
        let Some(active) = versions[v as usize]
            .items
            .iter()
            .find(|item| item.state == TaStepState::Active)
        else {
            continue;
        };
        let info = status_of_tool(&ic.call.tool, &ic.input);
        let failed = ic.call.failed && is_failable_kind(&info.kind);
        let existing = work.get(&active.title);
        let target = target_of_tool(&ic.call.tool, &ic.input)
            .or_else(|| existing.and_then(|e| e.detail.clone()));
        let narration = call_narrations
            .get(&ic.call.key)
            .cloned()
            .or_else(|| existing.and_then(|e| e.narration.clone()));
        work.insert(
            active.title.clone(),
            PlanStepWork {
                kind: info.kind,
                failed,
                detail: target,
                narration,
            },
        );
    }
    work
}

fn build_steps(
    calls: &[InternalCall],
    call_times: &HashMap<i64, (f64, Option<f64>)>,
    call_narrations: &HashMap<i64, TaDecisionNarration>,
    between: bool,
    phase: Option<&TaActivePhase>,
    plans: &[PlanSnapshot],
    scripts: &ScriptFold,
) -> (Vec<TaTurnStep>, bool) {
    let versions = plan_versions(calls, plans);
    if let Some(latest) = versions.last().map(|v| &v.items)
        && !latest.is_empty()
    {
        let baseline = versions
            .iter()
            .find(|v| {
                v.items
                    .iter()
                    .any(|item| item.state != TaStepState::Planned)
            })
            .map(|v| &v.items);
        let original: HashSet<&str> = baseline
            .unwrap_or(latest)
            .iter()
            .map(|i| i.title.as_str())
            .collect();
        let work = plan_work(calls, call_narrations, &versions);
        let mut seen: HashMap<&str, usize> = HashMap::new();
        let mut steps: Vec<TaTurnStep> = latest
            .iter()
            .map(|item| {
                let n = *seen.get(item.title.as_str()).unwrap_or(&0);
                seen.insert(item.title.as_str(), n + 1);
                let w = if item.state == TaStepState::Planned {
                    None
                } else {
                    work.get(&item.title)
                };
                let state = if item.state == TaStepState::Done && w.is_some_and(|w| w.failed) {
                    TaStepState::Failed
                } else {
                    item.state
                };
                TaTurnStep {
                    key: format!("{}#{n}", item.title),
                    title: item.title.clone(),
                    state,
                    kind: w.map(|w| w.kind.clone()),
                    added: !original.contains(item.title.as_str()),
                    detail: item
                        .detail
                        .clone()
                        .or_else(|| w.and_then(|w| w.detail.clone())),
                    intent: w.and_then(|w| w.narration.as_ref().map(|n| n.text.clone())),
                    tag: w.and_then(|w| w.narration.as_ref().and_then(|n| n.tag)),
                    reasoning: false,
                    started_at: None,
                    ended_at: None,
                    script_id: None,
                }
            })
            .collect();

        let newest = calls.last();
        if let Some(phase) = phase
            && (newest.is_none()
                || newest.is_some_and(|n| n.call.done && n.call.tool != REPLY_BLOCK_TOOL))
            && let Some(active_idx) = steps.iter().position(|s| s.state == TaStepState::Active)
            && latest[active_idx].detail.is_none()
        {
            match phase {
                TaActivePhase::WritingReply => {
                    steps[active_idx].detail = Some("Drafting a reply".to_string());
                }
                TaActivePhase::Thinking { detail: Some(d) } if !d.is_empty() => {
                    steps[active_idx].detail = Some(d.clone());
                }
                _ => {}
            }
        }
        return (steps, true);
    }

    // Planless: coalesce consecutive calls with the same phrase.
    let mut steps: Vec<TaTurnStep> = Vec::new();
    let mut last_phrase: Option<String> = None;
    for ic in calls {
        if is_bookkeeping(&ic.call.tool) {
            continue;
        }
        let info = status_of_tool(&ic.call.tool, &ic.input);
        let script_id = scripts.script_for_call.get(&ic.call.key).cloned();
        let script = script_id.as_deref().and_then(|id| scripts.by_id.get(id));
        let is_failed = (ic.call.failed && is_failable_kind(&info.kind))
            || script.is_some_and(|s| s.status.failed());
        let times = call_times.get(&ic.call.key).copied();
        let target = script
            .map(TaScriptRun::summary)
            .or_else(|| target_of_tool(&ic.call.tool, &ic.input));
        let narration = call_narrations.get(&ic.call.key);

        if last_phrase.as_deref() == Some(info.phrase.as_str())
            && info.kind != "script"
            && let Some(last_step) = steps.last_mut()
        {
            last_step.state = if is_failed {
                TaStepState::Failed
            } else {
                TaStepState::Done
            };
            if let Some(done) = times.map(|(at, done_at)| done_at.unwrap_or(at)) {
                last_step.ended_at = Some(done);
            }
            if let Some(t) = target {
                last_step.detail = Some(t);
            }
            if let Some(n) = narration {
                last_step.intent = Some(n.text.clone());
                last_step.tag = n.tag;
            }
            continue;
        }

        last_phrase = Some(info.phrase.clone());
        let title = capitalize_first(&info.phrase);
        steps.push(TaTurnStep {
            key: ic.call.key.to_string(),
            title,
            state: if is_failed {
                TaStepState::Failed
            } else {
                TaStepState::Done
            },
            kind: Some(info.kind),
            added: false,
            detail: target,
            intent: narration.map(|n| n.text.clone()),
            tag: narration.and_then(|n| n.tag),
            reasoning: false,
            started_at: times.map(|(at, _)| at),
            ended_at: times.map(|(at, done_at)| done_at.unwrap_or(at)),
            script_id,
        });
    }

    if steps.is_empty() {
        return match phase {
            Some(TaActivePhase::WritingReply) => (
                vec![TaTurnStep {
                    key: NEXT_STEP_KEY.to_string(),
                    title: "Drafting a reply".to_string(),
                    state: TaStepState::Active,
                    kind: Some("writing-reply".to_string()),
                    added: false,
                    detail: None,
                    intent: None,
                    tag: None,
                    reasoning: false,
                    started_at: None,
                    ended_at: None,
                    script_id: None,
                }],
                false,
            ),
            Some(TaActivePhase::Thinking { detail: Some(d) }) if !d.is_empty() => (
                vec![TaTurnStep {
                    key: NEXT_STEP_KEY.to_string(),
                    title: "Thinking".to_string(),
                    state: TaStepState::Active,
                    kind: Some("thinking".to_string()),
                    added: false,
                    detail: Some(d.clone()),
                    intent: None,
                    tag: None,
                    reasoning: false,
                    started_at: None,
                    ended_at: None,
                    script_id: None,
                }],
                false,
            ),
            _ => (Vec::new(), false),
        };
    }

    let last_idx = steps.len() - 1;
    let newest_finished = steps[last_idx].state;
    steps[last_idx].state = TaStepState::Active;
    let last_call_running = calls.last().is_some_and(|c| !c.call.done);
    if !last_call_running && (between || phase.is_some()) {
        steps[last_idx].state = newest_finished;
        if matches!(phase, Some(TaActivePhase::WritingReply)) {
            steps.push(TaTurnStep {
                key: NEXT_STEP_KEY.to_string(),
                title: "Drafting a reply".to_string(),
                state: TaStepState::Active,
                kind: Some("writing-reply".to_string()),
                added: false,
                detail: None,
                intent: None,
                tag: None,
                reasoning: false,
                started_at: None,
                ended_at: None,
                script_id: None,
            });
        } else {
            let detail = match phase {
                Some(TaActivePhase::Thinking { detail }) => detail.clone(),
                _ => None,
            };
            steps.push(TaTurnStep {
                key: NEXT_STEP_KEY.to_string(),
                title: "Planning the next step".to_string(),
                state: TaStepState::Active,
                kind: Some("next-step".to_string()),
                added: false,
                detail,
                intent: None,
                tag: None,
                reasoning: false,
                started_at: None,
                ended_at: None,
                script_id: None,
            });
        }
    }

    (steps, false)
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = first.to_uppercase().to_string();
    out.push_str(chars.as_str());
    out
}
