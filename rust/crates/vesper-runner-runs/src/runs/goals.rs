//! Goal mode: bounded, verifier-driven persistent runs on the Node Link turn spine.
//!
//! See Knowledge: `Architecture/Goal mode: persistent runs with agent verifier`.

use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::Service;
use super::chat::ChatTurnOptions;
use super::chat_personas::{chat_speaker_id, owner_personas};
use super::goal_wakes::{
    DEFAULT_STANDING_SPEND_USD, build_standing_verifier_prompt, is_standing, validate_wake_sources,
};
use crate::personas::store::Persona;
use crate::store::chat as qc;
use crate::store::code_review as qcr;
use crate::store::goal_wakes::{
    self as qw, GOAL_LIFETIME_BOUNDED, GOAL_LIFETIME_STANDING, GOAL_STATUS_WAITING_WAKE,
    InsertWakeEventParams, STANDING_VERDICT_BLOCKED, STANDING_VERDICT_DONE,
    STANDING_VERDICT_NEEDS_YOU, STANDING_VERDICT_NOTIFY, STANDING_VERDICT_QUIET, WAKE_KIND_MANUAL,
    WAKE_KIND_RELEASE, WAKE_OUTCOME_STARTED,
};
use crate::store::goals::{
    self as qg, CreateGoalProposalParams, CreateGoalRunParams, GOAL_PROPOSAL_MODE_CONTRACT,
    GOAL_PROPOSAL_MODE_SUGGESTION, GOAL_PROPOSAL_STATUS_ACCEPTED, GOAL_PROPOSAL_STATUS_DISMISSED,
    GOAL_STATUS_COUNTDOWN_NEXT, GOAL_STATUS_DONE, GOAL_STATUS_PAUSED_NEEDS_YOU,
    GOAL_STATUS_PAUSED_USER, GOAL_STATUS_RUNNING_WORKER, GOAL_STATUS_STOPPED,
    GOAL_STATUS_VERIFYING, GOAL_VERDICT_BLOCKED, GOAL_VERDICT_MET, GOAL_VERDICT_NOT_DONE,
    GoalRunShape, IterationVerdictParams,
};
use crate::store::models::{
    ChatSession, GoalIteration, GoalProposal, GoalRun, GoalWakeEvent, GoalWakeSource,
};
use crate::store::placement::{Mode, Placement};

/// `run_turns.trigger` for a fresh worker iteration in Goal mode.
pub const TRIGGER_GOAL_WORKER: &str = "goal_worker";
/// `run_turns.trigger` for an independent verifier turn in Goal mode.
pub const TRIGGER_GOAL_VERIFIER: &str = "goal_verifier";

pub const DEFAULT_MAX_ITERATIONS: i32 = 12;
pub const DEFAULT_MAX_TOKENS: i64 = 4_000_000;
pub const DEFAULT_MAX_SPEND_USD: f64 = 25.0;
pub const DEFAULT_MAX_WALL_CLOCK_SEC: i32 = 21_600; // 6h
pub const DEFAULT_STALL_THRESHOLD: i32 = 2;
/// Locked default (2026-12-14): 30-second countdown before auto-continuing.
pub const DEFAULT_AUTO_CONTINUE_SEC: i32 = 30;
pub const DEFAULT_PROTECTED_PATHS: &[&str] = &["tests/**", ".vesper/gates.yaml"];

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GoalCriterion {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub source: String,
    #[serde(default = "default_criterion_status")]
    pub status: String, // pending | in_progress | met | unmet
    #[serde(default)]
    pub evidence: String,
}

fn default_criterion_status() -> String {
    "pending".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GoalIntegrityFlag {
    pub kind: String, // protected_path | test_ignored | test_deleted | verifier_dirty
    pub path: String,
    pub detail: String,
    #[serde(default)]
    pub approved: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GoalPauseOption {
    pub id: String,
    pub action: String, // allow_protected_path | extend_budget | edit_criteria | stop_and_draft_pr | retry_now | custom_reply
    pub label: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub recommended: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct GoalProgressReport {
    #[serde(default)]
    pub completed: Vec<String>,
    #[serde(default)]
    pub remaining: Vec<String>,
    #[serde(default)]
    pub commands_run: Vec<String>,
    #[serde(default)]
    pub checkpoint_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CriterionVerdict {
    pub id: String,
    pub status: String, // met | in_progress | unmet
    #[serde(default)]
    pub evidence: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct GoalVerdictSubmission {
    #[serde(default)]
    pub criteria_results: Vec<CriterionVerdict>,
    #[serde(default)]
    pub integrity_assessment: String,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub next_brief: String,
    #[serde(default)]
    pub pause_options: Vec<GoalPauseOption>,
    /// A standing goal's wake verdict: quiet | notify | needs_you | done | blocked.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub verdict: String,
    /// One or two sentences for the person: what this wake found.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerifierChoice {
    pub persona_id: Option<Uuid>,
    pub persona_name: String,
    pub harness: String,
    pub model: String,
    pub effort: String,
    pub cross_harness: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GoalRunCreateInput {
    pub title: String,
    pub original_prompt: String,
    #[serde(default)]
    pub criteria: Vec<GoalCriterion>,
    #[serde(default)]
    pub verifier_persona_id: Option<Uuid>,
    #[serde(default)]
    pub verifier_harness: Option<String>,
    #[serde(default)]
    pub verifier_model: Option<String>,
    #[serde(default)]
    pub verifier_effort: Option<String>,
    #[serde(default)]
    pub protected_paths: Option<Vec<String>>,
    #[serde(default)]
    pub max_iterations: Option<i32>,
    #[serde(default)]
    pub max_tokens: Option<i64>,
    #[serde(default)]
    pub max_spend_usd: Option<f64>,
    #[serde(default)]
    pub max_wall_clock_sec: Option<i32>,
    #[serde(default)]
    pub stall_threshold: Option<i32>,
    #[serde(default)]
    pub auto_continue_sec: Option<i32>,
    #[serde(default)]
    pub proposal_id: Option<Uuid>,
    /// Standing-goal fields; leave unset for an ordinary bounded goal.
    #[serde(default, flatten)]
    pub standing: StandingGoalInput,
}

/// What makes a goal standing: how it wakes, when it pings the person, and
/// its per-period budget. All optional so a bounded goal ignores it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StandingGoalInput {
    #[serde(default)]
    pub placement: Placement,
    #[serde(default)]
    pub unlimited: bool,
    #[serde(default)]
    pub worker_model: String,
    #[serde(default)]
    pub worker_effort: String,
    #[serde(default)]
    pub read_only: bool,
    /// Only accepted on a manual, owner-authenticated release.
    #[serde(default)]
    pub allow_host: bool,
    #[serde(default)]
    pub character_svg: Option<String>,
    /// bounded (default) | standing.
    #[serde(default)]
    pub lifetime: Option<String>,
    /// chat (default) | persona_task | wisp.
    #[serde(default)]
    pub surface: Option<String>,
    /// Owning Persona Stream chat where non-quiet updates project.
    #[serde(default)]
    pub parent_stream_chat_id: Option<Uuid>,
    /// total (default) | day | week | month; `max_spend_usd` is then per period.
    #[serde(default)]
    pub budget_period: Option<String>,
    /// The "ping me when" policy, e.g. `{"text": "only if CI fails twice"}`.
    #[serde(default)]
    pub notify_policy: Option<Value>,
    /// fast | standard (default).
    #[serde(default)]
    pub worker_speed: Option<String>,
    /// Where it was created: chat, flyout, hotkey...
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub wake_sources: Vec<WakeSourceInput>,
}

/// One way a standing goal wakes.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WakeSourceInput {
    /// schedule | interval | trigger.
    pub kind: String,
    #[serde(default)]
    pub label: String,
    /// schedule: daily | weekly | monthly | cron, with the fields below.
    #[serde(default)]
    pub frequency: String,
    #[serde(default)]
    pub weekdays: Vec<i32>,
    #[serde(default)]
    pub month_day: Option<i32>,
    #[serde(default)]
    pub at_time: String,
    #[serde(default)]
    pub timezone: String,
    #[serde(default)]
    pub cron: String,
    /// interval: seconds between wakes, at least 300.
    #[serde(default)]
    pub interval_sec: Option<i32>,
    /// trigger: a workflow trigger kind (pr_event, mail_matched, ...).
    #[serde(default)]
    pub trigger_kind: String,
    /// trigger: the same filter keys a workflow trigger of that kind takes.
    #[serde(default)]
    pub filter: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GoalProposalInput {
    pub mode: String, // suggestion | contract
    #[serde(default)]
    pub instructions: String,
    pub title: String,
    #[serde(default)]
    pub criteria: Vec<GoalCriterion>,
    #[serde(default)]
    pub verifier_persona: Option<String>,
    #[serde(default)]
    pub protected_paths: Option<Vec<String>>,
    #[serde(default)]
    pub max_iterations: Option<i32>,
    #[serde(default)]
    pub max_tokens: Option<i64>,
    #[serde(default)]
    pub max_spend_usd: Option<f64>,
    #[serde(default)]
    pub max_wall_clock_sec: Option<i32>,
    #[serde(default)]
    pub auto_continue_sec: Option<i32>,
    #[serde(default)]
    pub rationale_bullets: Vec<String>,
    #[serde(default)]
    pub estimate_summary: String,
    #[serde(default)]
    pub explicit_user_request: bool,
    /// Standing-goal fields (a Wisp's contract); unset for a bounded goal.
    #[serde(default, flatten)]
    pub standing: StandingGoalInput,
    /// Standing goals: what the errand may do outside Vesper (each still
    /// approval-gated), what the person must set up first, and what the
    /// drafter had to guess. Shown on the contract card.
    #[serde(default)]
    pub side_effects: Vec<String>,
    #[serde(default)]
    pub needs_setup: Vec<String>,
    #[serde(default)]
    pub ambiguities: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalStateBundle {
    pub goal: Option<GoalRunView>,
    pub iterations: Vec<GoalIterationView>,
    pub proposals: Vec<GoalProposalView>,
    pub suppress_goal_suggestions: bool,
    pub default_verifier: VerifierChoice,
    /// A standing goal's wake sources and its latest wake requests.
    #[serde(default)]
    pub wake_sources: Vec<GoalWakeSourceView>,
    #[serde(default)]
    pub wake_events: Vec<GoalWakeEventView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalWakeSourceView {
    pub id: Uuid,
    pub kind: String,
    pub label: String,
    pub frequency: String,
    pub weekdays: Vec<i32>,
    pub month_day: i32,
    pub at_time: String,
    pub timezone: String,
    pub cron: String,
    pub interval_sec: i32,
    pub trigger_kind: String,
    pub filter: Value,
    pub enabled: bool,
    pub next_wake_at: Option<chrono::DateTime<Utc>>,
    pub last_fired_at: Option<chrono::DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalWakeEventView {
    pub id: Uuid,
    pub wake_source_id: Option<Uuid>,
    pub source_kind: String,
    pub outcome: String,
    pub detail: String,
    pub summary: String,
    pub untrusted: bool,
    pub created_at: chrono::DateTime<Utc>,
}

impl From<GoalWakeSource> for GoalWakeSourceView {
    fn from(s: GoalWakeSource) -> Self {
        Self {
            id: s.id,
            kind: s.kind,
            label: s.label,
            frequency: s.frequency,
            weekdays: s.weekdays,
            month_day: s.month_day,
            at_time: s.at_time,
            timezone: s.timezone,
            cron: s.cron,
            interval_sec: s.interval_sec,
            trigger_kind: s.trigger_kind,
            filter: s.filter_json,
            enabled: s.enabled,
            next_wake_at: s.next_wake_at,
            last_fired_at: s.last_fired_at,
        }
    }
}

impl From<GoalWakeEvent> for GoalWakeEventView {
    fn from(e: GoalWakeEvent) -> Self {
        Self {
            id: e.id,
            wake_source_id: e.wake_source_id,
            source_kind: e.source_kind,
            outcome: e.outcome,
            detail: e.detail,
            summary: e.summary,
            untrusted: e.untrusted,
            created_at: e.created_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalRunView {
    #[serde(default)]
    pub worker_effort: String,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub unlimited: bool,
    #[serde(default)]
    pub plan_eligible: bool,
    #[serde(default)]
    pub interval_sec: Option<i32>,
    #[serde(default)]
    pub placement: Placement,
    #[serde(default)]
    pub effective_placement: Placement,
    #[serde(default)]
    pub allow_host: bool,
    #[serde(default)]
    pub last_runner: Option<Value>,
    #[serde(default)]
    pub waiting_for_runner: bool,
    pub next_wake_at: Option<chrono::DateTime<Utc>>,
    pub last_summary: Option<String>,
    pub last_verdict: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_svg: Option<String>,
    pub id: Uuid,
    pub chat_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_stream_chat_id: Option<Uuid>,
    pub status: String,
    pub title: String,
    pub original_prompt: String,
    pub worker_persona_id: Option<Uuid>,
    pub verifier_persona_id: Option<Uuid>,
    pub verifier_harness: String,
    pub verifier_model: String,
    pub verifier_effort: String,
    pub criteria: Vec<GoalCriterion>,
    pub protected_paths: Vec<String>,
    pub approved_protected_exceptions: Vec<String>,
    pub max_iterations: i32,
    pub max_tokens: i64,
    pub max_spend_usd: f64,
    pub max_wall_clock_sec: i32,
    pub stall_threshold: i32,
    pub auto_continue_sec: i32,
    pub current_iteration: i32,
    pub consecutive_no_progress: i32,
    pub start_commit_sha: String,
    pub tokens_used_worker: i64,
    pub tokens_used_verifier: i64,
    pub spend_usd_worker: f64,
    pub spend_usd_verifier: f64,
    pub elapsed_wall_sec: i32,
    pub pause_reason: String,
    pub pause_summary: String,
    pub pause_options: Vec<GoalPauseOption>,
    pub pending_steer_note: String,
    pub countdown_until: Option<chrono::DateTime<Utc>>,
    pub started_at: Option<chrono::DateTime<Utc>>,
    pub completed_at: Option<chrono::DateTime<Utc>>,
    pub created_at: chrono::DateTime<Utc>,
    pub updated_at: chrono::DateTime<Utc>,
    pub surface: String,
    pub lifetime: String,
    pub budget_period: String,
    pub period_spend_usd: f64,
    pub period_started_at: chrono::DateTime<Utc>,
    pub notify_policy: Value,
    pub worker_harness: String,
    pub worker_model: String,
    pub worker_speed: String,
    pub source: String,
    pub quiet_wakes: i32,
    pub last_wake_at: Option<chrono::DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalIterationView {
    pub id: Uuid,
    pub goal_run_id: Uuid,
    pub iteration_num: i32,
    pub worker_turn_id: Option<Uuid>,
    pub verifier_turn_id: Option<Uuid>,
    pub brief_in: String,
    pub progress: GoalProgressReport,
    pub checkpoint_sha: String,
    pub checkpoint_id: Option<Uuid>,
    pub files_changed_count: i32,
    pub criteria_met_count: i32,
    pub criteria_total_count: i32,
    pub verdict_status: String,
    pub verdict: GoalVerdictSubmission,
    pub integrity_flags: Vec<GoalIntegrityFlag>,
    pub next_brief: String,
    pub worker_tokens: i64,
    pub verifier_tokens: i64,
    pub worker_cost_usd: f64,
    pub verifier_cost_usd: f64,
    pub duration_sec: i32,
    pub rewound_at: Option<chrono::DateTime<Utc>>,
    pub created_at: chrono::DateTime<Utc>,
    pub completed_at: Option<chrono::DateTime<Utc>>,
    /// What started this wake (standing goals): release, schedule, interval,
    /// trigger, manual or catch_up; empty for bounded iterations.
    pub wake_source: String,
    pub wake_events: Value,
    /// The standing verdict this wake ended with; empty while running.
    pub wake_verdict: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalProposalView {
    pub id: Uuid,
    pub chat_id: Uuid,
    pub turn_id: Option<Uuid>,
    pub proposed_by_persona_id: Option<Uuid>,
    pub mode: String,
    pub rationale_bullets: Vec<String>,
    pub estimate: Value,
    pub draft_contract: Value,
    pub status: String,
    pub created_at: chrono::DateTime<Utc>,
    pub decided_at: Option<chrono::DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalDraftResult {
    pub title: String,
    pub criteria: Vec<GoalCriterion>,
    pub protected_paths: Vec<String>,
    pub max_iterations: i32,
    pub max_tokens: i64,
    pub max_spend_usd: f64,
    pub max_wall_clock_sec: i32,
    pub auto_continue_sec: i32,
    pub estimate_summary: String,
    pub default_verifier: VerifierChoice,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolveGoalPauseInput {
    pub action: String, // allow_protected_path | extend_budget | edit_criteria | stop_and_draft_pr | retry_now | custom_reply
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub add_iterations: Option<i32>,
    #[serde(default)]
    pub add_tokens: Option<i64>,
    #[serde(default)]
    pub add_spend_usd: Option<f64>,
    #[serde(default)]
    pub add_wall_clock_sec: Option<i32>,
    #[serde(default)]
    pub criteria: Option<Vec<GoalCriterion>>,
    #[serde(default)]
    pub message: Option<String>,
}

impl From<GoalRun> for GoalRunView {
    fn from(r: GoalRun) -> Self {
        let criteria = serde_json::from_value(r.criteria_json).unwrap_or_default();
        let pause_options = serde_json::from_value(r.pause_options_json).unwrap_or_default();
        Self {
            id: r.id,
            character_svg: None,
            next_wake_at: None,
            worker_effort: String::new(),
            read_only: r.source == "automatic",
            unlimited: (matches!(r.surface.as_str(), "persona_task" | "wisp")
                || r.lifetime == "standing")
                && r.max_spend_usd == 0.,
            plan_eligible: false,
            interval_sec: None,
            placement: Placement::default(),
            effective_placement: Placement::default(),
            allow_host: false,
            last_runner: None,
            waiting_for_runner: false,
            last_summary: None,
            last_verdict: None,
            chat_id: r.chat_id,
            parent_stream_chat_id: r.parent_stream_chat_id,
            status: r.status,
            title: r.title,
            original_prompt: r.original_prompt,
            worker_persona_id: r.worker_persona_id,
            verifier_persona_id: r.verifier_persona_id,
            verifier_harness: r.verifier_harness,
            verifier_model: r.verifier_model,
            verifier_effort: r.verifier_effort,
            criteria,
            protected_paths: r.protected_paths,
            approved_protected_exceptions: r.approved_protected_exceptions,
            max_iterations: r.max_iterations,
            max_tokens: r.max_tokens,
            max_spend_usd: r.max_spend_usd,
            max_wall_clock_sec: r.max_wall_clock_sec,
            stall_threshold: r.stall_threshold,
            auto_continue_sec: r.auto_continue_sec,
            current_iteration: r.current_iteration,
            consecutive_no_progress: r.consecutive_no_progress,
            start_commit_sha: r.start_commit_sha,
            tokens_used_worker: r.tokens_used_worker,
            tokens_used_verifier: r.tokens_used_verifier,
            spend_usd_worker: r.spend_usd_worker,
            spend_usd_verifier: r.spend_usd_verifier,
            elapsed_wall_sec: r.elapsed_wall_sec,
            pause_reason: r.pause_reason,
            pause_summary: r.pause_summary,
            pause_options,
            pending_steer_note: r.pending_steer_note,
            countdown_until: r.countdown_until,
            started_at: r.started_at,
            completed_at: r.completed_at,
            created_at: r.created_at,
            updated_at: r.updated_at,
            surface: r.surface,
            lifetime: r.lifetime,
            budget_period: r.budget_period,
            period_spend_usd: r.period_spend_usd,
            period_started_at: r.period_started_at,
            notify_policy: r.notify_policy_json,
            worker_harness: r.worker_harness,
            worker_model: r.worker_model,
            worker_speed: r.worker_speed,
            source: r.source,
            quiet_wakes: r.quiet_wakes,
            last_wake_at: r.last_wake_at,
        }
    }
}

impl From<GoalIteration> for GoalIterationView {
    fn from(it: GoalIteration) -> Self {
        Self {
            id: it.id,
            goal_run_id: it.goal_run_id,
            iteration_num: it.iteration_num,
            worker_turn_id: it.worker_turn_id,
            verifier_turn_id: it.verifier_turn_id,
            brief_in: it.brief_in,
            progress: serde_json::from_value(it.progress_json).unwrap_or_default(),
            checkpoint_sha: it.checkpoint_sha,
            checkpoint_id: it.checkpoint_id,
            files_changed_count: it.files_changed_count,
            criteria_met_count: it.criteria_met_count,
            criteria_total_count: it.criteria_total_count,
            verdict_status: it.verdict_status,
            verdict: serde_json::from_value(it.verdict_json).unwrap_or_default(),
            integrity_flags: serde_json::from_value(it.integrity_flags_json).unwrap_or_default(),
            next_brief: it.next_brief,
            worker_tokens: it.worker_tokens,
            verifier_tokens: it.verifier_tokens,
            worker_cost_usd: it.worker_cost_usd,
            verifier_cost_usd: it.verifier_cost_usd,
            duration_sec: it.duration_sec,
            rewound_at: it.rewound_at,
            created_at: it.created_at,
            completed_at: it.completed_at,
            wake_source: it.wake_source,
            wake_events: it.wake_events_json,
            wake_verdict: it.verdict,
        }
    }
}

impl From<GoalProposal> for GoalProposalView {
    fn from(p: GoalProposal) -> Self {
        Self {
            id: p.id,
            chat_id: p.chat_id,
            turn_id: p.turn_id,
            proposed_by_persona_id: p.proposed_by_persona_id,
            mode: p.mode,
            rationale_bullets: serde_json::from_value(p.rationale_bullets_json).unwrap_or_default(),
            estimate: p.estimate_json,
            draft_contract: p.draft_contract_json,
            status: p.status,
            created_at: p.created_at,
            decided_at: p.decided_at,
        }
    }
}

/// Normalizes a verifier brief (lowercase + collapsed whitespace) and returns its
/// SHA-256 hex digest for duplicate-brief stall detection.
pub fn normalize_brief_hash(brief: &str) -> String {
    let collapsed = brief
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.is_empty() {
        return String::new();
    }
    let mut hasher = Sha256::new();
    hasher.update(collapsed.as_bytes());
    hex::encode(hasher.finalize())
}

/// Simple glob matcher supporting `**` (any path segments) and `*` (single segment).
pub fn glob_matches(pattern: &str, path: &str) -> bool {
    let pat = pattern.trim().trim_start_matches("./");
    let p = path.trim().trim_start_matches("./");
    if pat.is_empty() || p.is_empty() {
        return false;
    }
    if pat == p {
        return true;
    }
    if let Some(prefix) = pat.strip_suffix("/**") {
        return p == prefix || p.starts_with(&format!("{prefix}/"));
    }
    if let Some(suffix) = pat.strip_prefix("**/") {
        return p == suffix || p.ends_with(&format!("/{suffix}"));
    }
    glob_wildcard_match(pat.as_bytes(), p.as_bytes())
}

fn glob_wildcard_match(pat: &[u8], text: &[u8]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_pi, mut star_ti) = (None, 0usize);
    while ti < text.len() {
        if pi < pat.len() && pat[pi] == b'*' {
            let double = pi + 1 < pat.len() && pat[pi + 1] == b'*';
            star_pi = Some((pi, double));
            pi += if double { 2 } else { 1 };
            star_ti = ti;
        } else if pi < pat.len() && (pat[pi] == text[ti] || pat[pi] == b'?') {
            pi += 1;
            ti += 1;
        } else if let Some((sp, double)) = star_pi {
            if !double && text[star_ti] == b'/' {
                return false;
            }
            star_ti += 1;
            ti = star_ti;
            pi = sp + if double { 2 } else { 1 };
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == b'*' {
        pi += 1;
    }
    pi == pat.len()
}

/// Deterministically scans changed files and optional diff text for protected-path
/// modifications and test-weakening markers.
pub fn scan_integrity_flags(
    changed_files: &[String],
    diff_text: &str,
    protected_paths: &[String],
    approved_exceptions: &[String],
) -> Vec<GoalIntegrityFlag> {
    let mut flags = Vec::new();
    for file in changed_files {
        let matched = protected_paths.iter().any(|g| glob_matches(g, file));
        if !matched {
            continue;
        }
        let approved = approved_exceptions
            .iter()
            .any(|exc| exc.trim() == file.trim() || glob_matches(exc, file));
        flags.push(GoalIntegrityFlag {
            kind: "protected_path".to_owned(),
            path: file.clone(),
            detail: if approved {
                format!("Protected path `{file}` edited (approved by user).")
            } else {
                format!("Protected path `{file}` was modified without approval.")
            },
            approved,
        });
    }

    let mut current_file = String::new();
    for line in diff_text.lines() {
        if let Some(rest) = line.strip_prefix("+++ b/") {
            current_file = rest.trim().to_owned();
            continue;
        }
        let is_test_file = current_file.contains("test")
            || current_file.ends_with("_tests.rs")
            || current_file.ends_with("Tests.swift");
        if !is_test_file {
            continue;
        }
        if line.starts_with('+') && !line.starts_with("+++") {
            let trimmed = line[1..].trim();
            if trimmed.contains("#[ignore")
                || trimmed.contains("t.Skip(")
                || trimmed.contains("XCTSkip(")
                || trimmed.contains(".skip(")
            {
                flags.push(GoalIntegrityFlag {
                    kind: "test_ignored".to_owned(),
                    path: current_file.clone(),
                    detail: format!(
                        "Added test skip/ignore marker in `{current_file}`: `{trimmed}`"
                    ),
                    approved: false,
                });
            }
        } else if line.starts_with('-') && !line.starts_with("---") {
            let trimmed = line[1..].trim();
            if trimmed == "#[test]"
                || trimmed == "#[tokio::test]"
                || trimmed.starts_with("func test")
            {
                flags.push(GoalIntegrityFlag {
                    kind: "test_deleted".to_owned(),
                    path: current_file.clone(),
                    detail: format!("Removed test definition in `{current_file}`: `{trimmed}`"),
                    approved: false,
                });
            }
        }
    }
    flags
}

/// Picks a verifier persona/harness that defaults to a DIFFERENT harness from the
/// worker so the verifier does not share the worker's blind spots.
pub fn choose_default_verifier(
    personas: &[Persona],
    worker_persona_id: Option<Uuid>,
    worker_harness: &str,
) -> VerifierChoice {
    let worker_h = worker_harness.trim().to_ascii_lowercase();
    let alternate_harness = vesper_harness::agentdef::HARNESSES
        .iter()
        .copied()
        .find(|h| !h.eq_ignore_ascii_case(&worker_h))
        .unwrap_or(worker_harness);

    // 1. Prefer a different persona whose default_harness differs from worker_harness.
    if let Some(p) = personas.iter().find(|p| {
        Some(p.id) != worker_persona_id
            && !p.default_harness.trim().is_empty()
            && !p.default_harness.eq_ignore_ascii_case(&worker_h)
    }) {
        return VerifierChoice {
            persona_id: Some(p.id),
            persona_name: p.name.clone(),
            harness: p.default_harness.clone(),
            model: p.default_model.clone(),
            effort: if p.default_effort.trim().is_empty() {
                "high".to_owned()
            } else {
                p.default_effort.clone()
            },
            cross_harness: true,
        };
    }

    // 2. Otherwise pick a different persona (preferring "Iris" if present) on the alternate harness.
    if let Some(p) = personas
        .iter()
        .find(|p| Some(p.id) != worker_persona_id && p.name.eq_ignore_ascii_case("iris"))
        .or_else(|| personas.iter().find(|p| Some(p.id) != worker_persona_id))
    {
        return VerifierChoice {
            persona_id: Some(p.id),
            persona_name: p.name.clone(),
            harness: alternate_harness.to_owned(),
            model: String::new(),
            effort: "high".to_owned(),
            cross_harness: true,
        };
    }

    // 3. Fallback when only one persona exists: still swap to the alternate harness.
    VerifierChoice {
        persona_id: worker_persona_id,
        persona_name: "Verifier".to_owned(),
        harness: alternate_harness.to_owned(),
        model: String::new(),
        effort: "high".to_owned(),
        cross_harness: !alternate_harness.eq_ignore_ascii_case(&worker_h),
    }
}

/// Checks whether any hard Goal budget cap has been reached.
pub fn check_budget_exceeded(
    goal: &GoalRun,
    add_tokens: i64,
    add_spend_usd: f64,
    elapsed_wall_sec: i32,
) -> Option<(&'static str, String)> {
    // A standing goal never runs out of iterations, tokens or time; it has a
    // spend cap per budget period.
    if is_standing(goal) {
        let spent = goal.period_spend_usd + add_spend_usd;
        if goal.max_spend_usd > 0.0 && spent >= goal.max_spend_usd {
            let period = match goal.budget_period.as_str() {
                "day" => "today",
                "week" => "this week",
                "month" => "this month",
                _ => "in total",
            };
            return Some((
                "budget_period",
                format!(
                    "Spent ${spent:.2} of ${:.2} {period}; wakes resume when the budget resets.",
                    goal.max_spend_usd
                ),
            ));
        }
        return None;
    }
    let total_tokens = goal.tokens_used_worker + goal.tokens_used_verifier + add_tokens;
    let total_spend = goal.spend_usd_worker + goal.spend_usd_verifier + add_spend_usd;
    if goal.current_iteration >= goal.max_iterations {
        return Some((
            "budget_iterations",
            format!(
                "Reached iteration limit ({}/{}).",
                goal.current_iteration, goal.max_iterations
            ),
        ));
    }
    if total_tokens >= goal.max_tokens {
        return Some((
            "budget_tokens",
            format!(
                "Reached token budget ({total_tokens} / {}).",
                goal.max_tokens
            ),
        ));
    }
    if goal.max_spend_usd > 0.0 && total_spend >= goal.max_spend_usd {
        return Some((
            "budget_spend",
            format!(
                "Reached spend budget (${total_spend:.2} / ${:.2}).",
                goal.max_spend_usd
            ),
        ));
    }
    if elapsed_wall_sec >= goal.max_wall_clock_sec {
        return Some((
            "budget_wall_clock",
            format!(
                "Reached wall-clock budget ({elapsed_wall_sec}s / {}s).",
                goal.max_wall_clock_sec
            ),
        ));
    }
    None
}

/// Builds clickable Needs You recovery options tailored to the pause reason.
pub fn default_pause_options(reason: &str, flags: &[GoalIntegrityFlag]) -> Vec<GoalPauseOption> {
    let mut opts = Vec::new();
    if let Some(unapproved) = flags.iter().find(|f| !f.approved && !f.path.is_empty()) {
        opts.push(GoalPauseOption {
            id: "allow_protected".to_owned(),
            action: "allow_protected_path".to_owned(),
            label: "Allow the protected edit".to_owned(),
            detail: format!("Allow editing `{}` and resume", unapproved.path),
            recommended: true,
            path: Some(unapproved.path.clone()),
        });
    }
    let is_budget = reason.starts_with("budget_");
    opts.push(GoalPauseOption {
        id: "extend_budget".to_owned(),
        action: "extend_budget".to_owned(),
        label: "Extend budget".to_owned(),
        detail: "+4 iterations and +$10, same goal".to_owned(),
        recommended: is_budget && opts.is_empty(),
        path: None,
    });
    if reason == "rate_limited" {
        opts.push(GoalPauseOption {
            id: "retry_now".to_owned(),
            action: "retry_now".to_owned(),
            label: "Resume now".to_owned(),
            detail: "Retry the paused iteration once quota clears".to_owned(),
            recommended: opts.iter().all(|o| !o.recommended),
            path: None,
        });
    }
    opts.push(GoalPauseOption {
        id: "edit_criteria".to_owned(),
        action: "edit_criteria".to_owned(),
        label: "Edit the goal".to_owned(),
        detail: "Drop or reword a criterion and continue".to_owned(),
        recommended: false,
        path: None,
    });
    opts.push(GoalPauseOption {
        id: "stop_and_draft_pr".to_owned(),
        action: "stop_and_draft_pr".to_owned(),
        label: "Stop and open a draft PR".to_owned(),
        detail: "Keep the progress already made".to_owned(),
        recommended: false,
        path: None,
    });
    opts
}

/// Merges a verifier verdict into the persisted criteria list and returns
/// `(updated_criteria, met_count, total_count, newly_met_count)`.
pub fn merge_verdict_into_criteria(
    existing: &[GoalCriterion],
    verdict: &GoalVerdictSubmission,
) -> (Vec<GoalCriterion>, i32, i32, i32) {
    let mut updated = existing.to_vec();
    let mut newly_met = 0i32;
    for cv in &verdict.criteria_results {
        if let Some(c) = updated.iter_mut().find(|c| c.id == cv.id) {
            let was_met = c.status == GOAL_VERDICT_MET;
            let norm = match cv.status.trim().to_ascii_lowercase().as_str() {
                "met" | "pass" | "passed" | "done" => GOAL_VERDICT_MET,
                "in_progress" | "partial" => "in_progress",
                _ => "unmet",
            };
            if !was_met && norm == GOAL_VERDICT_MET {
                newly_met += 1;
            }
            c.status = norm.to_owned();
            if !cv.evidence.trim().is_empty() {
                c.evidence = cv.evidence.trim().to_owned();
            }
        }
    }
    let total = i32::try_from(updated.len()).unwrap_or(0);
    let met = i32::try_from(
        updated
            .iter()
            .filter(|c| c.status == GOAL_VERDICT_MET)
            .count(),
    )
    .unwrap_or(0);
    (updated, met, total, newly_met)
}

/// Extracts plain-language editable criteria from a draft prompt for "Draft criteria from my message".
pub fn draft_criteria_from_message(message: &str) -> (String, Vec<GoalCriterion>) {
    let trimmed = message.trim();
    let title = trimmed
        .lines()
        .next()
        .unwrap_or("Goal run")
        .trim()
        .chars()
        .take(72)
        .collect::<String>();
    let title = if title.is_empty() {
        "Goal run".to_owned()
    } else {
        title
    };

    let mut criteria = Vec::new();
    let cleaned = trimmed
        .replace("Keep going until it's done.", "")
        .replace("Keep going until done.", "")
        .replace("keep going until it's done", "")
        .replace("keep going until done", "");

    // Split on sentences / semicolons / " and " clauses to extract crisp criteria.
    for part in cleaned
        .split(['\n', ';', '.'])
        .flat_map(|s| s.split(", and "))
        .map(str::trim)
        .filter(|s| s.len() >= 12)
    {
        if criteria.len() >= 5 {
            break;
        }
        let id = format!("c{}", criteria.len() + 1);
        criteria.push(GoalCriterion {
            id,
            text: part.to_owned(),
            source: "your message".to_owned(),
            status: "pending".to_owned(),
            evidence: String::new(),
        });
    }

    if criteria.is_empty() {
        criteria.push(GoalCriterion {
            id: "c1".to_owned(),
            text: if trimmed.is_empty() {
                "Complete the requested implementation cleanly".to_owned()
            } else {
                trimmed.chars().take(180).collect()
            },
            source: "your message".to_owned(),
            status: "pending".to_owned(),
            evidence: String::new(),
        });
    }

    // Always append PR gates + PR request as the final criterion (locked decision).
    let has_gates = criteria.iter().any(|c| {
        let lower = c.text.to_ascii_lowercase();
        lower.contains("pr gate") || lower.contains("gates pass")
    });
    if !has_gates {
        let id = format!("c{}", criteria.len() + 1);
        criteria.push(GoalCriterion {
            id,
            text: "PR quality gates pass (build, lint, tests) and PR push is requested".to_owned(),
            source: "Space PR gates".to_owned(),
            status: "pending".to_owned(),
            evidence: String::new(),
        });
    }

    (title, criteria)
}

pub fn build_worker_prompt(
    goal: &GoalRun,
    iteration_num: i32,
    brief: &str,
    steer_note: &str,
) -> String {
    let criteria: Vec<GoalCriterion> =
        serde_json::from_value(goal.criteria_json.clone()).unwrap_or_default();
    let mut out = format!(
        "## Goal Mode — Worker Iteration {iteration_num} / {}\n\n\
         **Goal:** {}\n\n\
         **Original request:**\n{}\n\n\
         ### Criteria\n",
        goal.max_iterations, goal.title, goal.original_prompt
    );
    for (idx, c) in criteria.iter().enumerate() {
        let mark = match c.status.as_str() {
            GOAL_VERDICT_MET => "✓",
            "in_progress" => "◐",
            "unmet" => "×",
            _ => "○",
        };
        out.push_str(&format!("{}. [{}] `{}` — {}", idx + 1, mark, c.id, c.text));
        if !c.evidence.is_empty() {
            out.push_str(&format!(" *(last verifier note: {})*", c.evidence));
        }
        out.push('\n');
    }

    if !brief.trim().is_empty() {
        out.push_str(&format!("\n### Brief from Verifier\n{}\n", brief.trim()));
    }
    if !steer_note.trim().is_empty() {
        out.push_str(&format!(
            "\n### Steering Note from User\n{}\n",
            steer_note.trim()
        ));
    }

    let remaining_tokens =
        (goal.max_tokens - (goal.tokens_used_worker + goal.tokens_used_verifier)).max(0);
    let remaining_spend =
        (goal.max_spend_usd - (goal.spend_usd_worker + goal.spend_usd_verifier)).max(0.0);
    out.push_str(&format!(
        "\n### Guardrails & Budget\n\
         - Remaining budget: ~{remaining_tokens} tokens, ${remaining_spend:.2}, {} iterations left.\n\
         - Protected paths (do not modify without user approval): `{}`\n",
        (goal.max_iterations - iteration_num).max(0),
        goal.protected_paths.join("`, `")
    ));
    if !goal.approved_protected_exceptions.is_empty() {
        out.push_str(&format!(
            "- Approved protected-path exceptions: `{}`\n",
            goal.approved_protected_exceptions.join("`, `")
        ));
    }
    out.push_str(
        "- Commit a clean checkpoint on the work branch before finishing this iteration.\n\
         - Never delete tests, weaken assertions, or mark tests ignored to satisfy criteria.\n\
         - Call `report_progress` with what you finished, what remains, and commands run.\n\
         - If you hit a genuine blocker needing user input (e.g. a protected path edit or design choice), call `declare_blocked` instead of burning iterations.\n\
         - Do not claim the goal is finished yourself — Vesper's separate verifier agent will inspect your commit and issue the verdict.\n",
    );
    out
}

pub fn build_verifier_prompt(goal: &GoalRun, iter: &GoalIteration, worker_reply: &str) -> String {
    if is_standing(goal) {
        return build_standing_verifier_prompt(goal, iter, worker_reply);
    }
    let criteria: Vec<GoalCriterion> =
        serde_json::from_value(goal.criteria_json.clone()).unwrap_or_default();
    let flags: Vec<GoalIntegrityFlag> =
        serde_json::from_value(iter.integrity_flags_json.clone()).unwrap_or_default();
    let progress: GoalProgressReport =
        serde_json::from_value(iter.progress_json.clone()).unwrap_or_default();

    let mut out = format!(
        "## Goal Mode — Independent Verifier Pass (After Iteration {} / {})\n\n\
         You are the independent verifier for Goal **{}**. Verify the repository state and evidence objectively. **Do NOT edit repository source files.**\n\n\
         ### Criteria to Judge\n",
        iter.iteration_num, goal.max_iterations, goal.title
    );
    for c in &criteria {
        out.push_str(&format!(
            "- `{}`: {} *(source: {})*\n",
            c.id, c.text, c.source
        ));
    }

    if !iter.checkpoint_sha.is_empty() {
        out.push_str(&format!(
            "\n### Checkpoint\n- Commit SHA: `{}`\n- Files changed this iteration: {}\n",
            iter.checkpoint_sha, iter.files_changed_count
        ));
    }

    if !progress.completed.is_empty()
        || !progress.remaining.is_empty()
        || !progress.checkpoint_note.is_empty()
    {
        out.push_str("\n### Worker Progress Report\n");
        if !progress.checkpoint_note.is_empty() {
            out.push_str(&format!("- Note: {}\n", progress.checkpoint_note));
        }
        for item in &progress.completed {
            out.push_str(&format!("- Completed: {item}\n"));
        }
        for item in &progress.remaining {
            out.push_str(&format!("- Remaining: {item}\n"));
        }
        for cmd in &progress.commands_run {
            out.push_str(&format!("- Command run: `{cmd}`\n"));
        }
    }

    if !worker_reply.trim().is_empty() {
        let clipped: String = worker_reply.trim().chars().take(1800).collect();
        out.push_str(&format!("\n### Worker Reply Summary\n{clipped}\n"));
    }

    out.push_str("\n### Deterministic Integrity Scan\n");
    if flags.is_empty() {
        out.push_str(
            "- Clean: no unapproved protected-path edits or test-skip markers detected.\n",
        );
    } else {
        for f in &flags {
            let tag = if f.approved { "APPROVED" } else { "FLAG" };
            out.push_str(&format!(
                "- [{tag}] ({}) {}: {}\n",
                f.kind, f.path, f.detail
            ));
        }
    }

    out.push_str(
        "\n### Required Action\n\
         1. Inspect the diff, relevant files, and test/gate outputs yourself (read-only; never modify repo code).\n\
         2. Call `submit_goal_verdict` with:\n\
            - `criteria_results`: one entry per criterion ID with `status` (`met` | `in_progress` | `unmet`) and concrete `evidence`.\n\
            - `integrity_assessment`: short summary of protected-path/test integrity.\n\
            - `done`: `true` ONLY when every criterion is `met` AND there are no unapproved integrity blockers.\n\
            - `next_brief`: crisp, actionable instructions for the worker's next iteration when `done` is `false`.\n",
    );
    out
}

impl Service {
    /// Resolves the default cross-harness verifier for a chat.
    pub async fn default_verifier_for_chat(
        &self,
        conn: &mut PgConnection,
        chat: &ChatSession,
    ) -> Result<VerifierChoice, AppError> {
        let personas = owner_personas(conn, chat).await?;
        let worker_persona_id = chat_speaker_id(chat);
        Ok(choose_default_verifier(
            &personas,
            worker_persona_id,
            &chat.harness,
        ))
    }

    /// Drafts editable Goal criteria and defaults from a composer message.
    pub async fn draft_goal_criteria(
        &self,
        workspace_id: Uuid,
        chat_id: Uuid,
        message: &str,
    ) -> Result<GoalDraftResult, AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let chat = qc::get_chat_session(&mut *conn, chat_id, workspace_id)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        let default_verifier = self.default_verifier_for_chat(&mut conn, &chat).await?;
        let (title, criteria) = draft_criteria_from_message(message);
        let protected_paths = DEFAULT_PROTECTED_PATHS
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        Ok(GoalDraftResult {
            title,
            criteria,
            protected_paths,
            max_iterations: DEFAULT_MAX_ITERATIONS,
            max_tokens: DEFAULT_MAX_TOKENS,
            max_spend_usd: DEFAULT_MAX_SPEND_USD,
            max_wall_clock_sec: DEFAULT_MAX_WALL_CLOCK_SEC,
            auto_continue_sec: DEFAULT_AUTO_CONTINUE_SEC,
            estimate_summary: "Estimate: 3–6 iterations · $8–18".to_owned(),
            default_verifier,
        })
    }

    /// Returns the active/latest Goal run, iterations, proposals, and settings for a chat.
    pub async fn get_goal_state_for_chat(
        &self,
        workspace_id: Uuid,
        chat_id: Uuid,
    ) -> Result<GoalStateBundle, AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let chat = qc::get_chat_session(&mut *conn, chat_id, workspace_id)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        let goal = qg::get_latest_goal_run_for_chat(&mut *conn, chat_id)
            .await
            .map_err(db)?;
        let iterations = match &goal {
            Some(g) => qg::list_goal_iterations(&mut *conn, g.id)
                .await
                .map_err(db)?
                .into_iter()
                .map(GoalIterationView::from)
                .collect(),
            None => Vec::new(),
        };
        let mut proposals: Vec<_> = qg::list_goal_proposals_for_chat(&mut *conn, chat_id, 20)
            .await
            .map_err(db)?
            .into_iter()
            .map(GoalProposalView::from)
            .collect();
        // Stable facts only. Transient load and slot counts would invalidate
        // edits on every refresh of the review card.
        let pending_wisp = |p: &GoalProposalView| {
            p.status == "pending"
                && (p.draft_contract["lifetime"] == "standing"
                    || matches!(
                        p.draft_contract["surface"].as_str(),
                        Some("persona_task" | "wisp")
                    ))
        };
        let default_verifier = self.default_verifier_for_chat(&mut conn, &chat).await?;
        if proposals.iter().any(pending_wisp) {
            let mut plans = std::collections::HashMap::new();
            let (nodes, now) =
                crate::store::node_scheduler::list_workspace_runner_nodes(&mut conn, workspace_id)
                    .await
                    .map_err(db)?;
            let choices: Vec<_> = nodes
                .iter()
                .filter(|n| n.revoked_at.is_none())
                .map(|n| {
                    let r = crate::store::node_scheduler::RunnerChoice::from_node(n, now);
                    json!({
                        "id": r.id, "name": r.name, "os": r.os, "arch": r.arch,
                        "labels": r.labels, "isolation": r.isolation
                    })
                })
                .collect();
            let default: Option<Value> = sqlx::query_scalar(
                "SELECT placement FROM runner_placement_defaults WHERE workspace_id=$1 AND workload='wisp'",
            )
            .bind(workspace_id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db)?;
            for p in &mut proposals {
                if pending_wisp(p) {
                    let verifier = p.draft_contract["verifier"]["harness"]
                        .as_str()
                        .filter(|h| !h.is_empty())
                        .unwrap_or(&default_verifier.harness);
                    let eligible = self
                        .wisp_plan(workspace_id, &chat.harness, verifier, &mut plans)
                        .await;
                    p.draft_contract["plan_eligible"] = json!(eligible);
                    p.draft_contract["worker_harness"] = json!(chat.harness);
                    p.draft_contract["runner_choices"] = json!(choices);
                    p.draft_contract["placement_default"] = json!(default);
                }
            }
        }
        let suppress = qg::get_goal_chat_suppress_suggestions(&mut *conn, chat_id)
            .await
            .map_err(db)?;
        let (wake_sources, wake_events) = match &goal {
            Some(g) => wake_views(&mut conn, g.id).await?,
            None => (Vec::new(), Vec::new()),
        };
        let mut goal = goal.map(GoalRunView::from);
        attach_characters(&mut conn, goal.as_mut_slice()).await?;
        Ok(GoalStateBundle {
            goal,
            iterations,
            proposals,
            suppress_goal_suggestions: suppress,
            default_verifier,
            wake_sources,
            wake_events,
        })
    }

    /// Stages a Goal suggestion (1b) or pre-filled contract card (1c) from a persona.
    pub async fn propose_goal(
        &self,
        workspace_id: Uuid,
        chat_id: Uuid,
        turn_id: Option<Uuid>,
        persona_id: Option<Uuid>,
        input: GoalProposalInput,
    ) -> Result<Option<GoalProposalView>, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let staged =
            Self::stage_proposal(&mut tx, workspace_id, chat_id, turn_id, persona_id, input)
                .await?;
        tx.commit().await.map_err(db)?;
        Ok(staged)
    }

    pub(super) async fn stage_proposal(
        tx: &mut PgConnection,
        workspace_id: Uuid,
        chat_id: Uuid,
        turn_id: Option<Uuid>,
        persona_id: Option<Uuid>,
        input: GoalProposalInput,
    ) -> Result<Option<GoalProposalView>, AppError> {
        let chat = qc::lock_chat_session(&mut *tx, chat_id, workspace_id)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        let mode = match input.mode.trim().to_ascii_lowercase().as_str() {
            GOAL_PROPOSAL_MODE_CONTRACT => GOAL_PROPOSAL_MODE_CONTRACT,
            _ => GOAL_PROPOSAL_MODE_SUGGESTION,
        };
        let suppressed = qg::get_goal_chat_suppress_suggestions(&mut *tx, chat.id)
            .await
            .map_err(db)?;
        if suppressed && mode == GOAL_PROPOSAL_MODE_SUGGESTION && !input.explicit_user_request {
            return Ok(None);
        }
        if qg::get_active_goal_run_for_chat(&mut *tx, chat.id)
            .await
            .map_err(db)?
            .is_some()
        {
            return Err(AppError::conflict(
                "this chat already has an active Goal run",
            ));
        }

        let shape = standing_shape(&input.standing)?;
        let standing = shape.lifetime == GOAL_LIFETIME_STANDING
            || matches!(shape.surface, "persona_task" | "wisp");
        let once = standing && shape.lifetime == GOAL_LIFETIME_BOUNDED;
        if standing {
            super::wisp_settings::require_permission(tx, chat.id).await?;
        }
        let personas = owner_personas(tx, &chat).await?;
        let default_verifier =
            choose_default_verifier(&personas, chat_speaker_id(&chat), &chat.harness);
        let chosen_verifier = input
            .verifier_persona
            .as_deref()
            .and_then(|name| {
                personas
                    .iter()
                    .find(|p| p.name.eq_ignore_ascii_case(name.trim()))
            })
            .map(|p| VerifierChoice {
                persona_id: Some(p.id),
                persona_name: p.name.clone(),
                harness: if !p.default_harness.trim().is_empty() {
                    p.default_harness.clone()
                } else {
                    default_verifier.harness.clone()
                },
                model: p.default_model.clone(),
                effort: if p.default_effort.trim().is_empty() {
                    "high".to_owned()
                } else {
                    p.default_effort.clone()
                },
                cross_harness: !p.default_harness.eq_ignore_ascii_case(&chat.harness),
            })
            .unwrap_or(default_verifier);

        let criteria = if input.criteria.is_empty() && standing {
            Vec::new()
        } else if input.criteria.is_empty() {
            draft_criteria_from_message(&input.title).1
        } else {
            input
                .criteria
                .into_iter()
                .enumerate()
                .map(|(i, mut c)| {
                    if c.id.trim().is_empty() {
                        c.id = format!("c{}", i + 1);
                    }
                    if c.status.trim().is_empty() {
                        c.status = "pending".to_owned();
                    }
                    c
                })
                .collect()
        };
        let protected_paths = input.protected_paths.unwrap_or_else(|| {
            DEFAULT_PROTECTED_PATHS
                .iter()
                .map(|s| (*s).to_owned())
                .collect()
        });
        let mut draft_contract = json!({
            "title": input.title.trim(),
            "criteria": criteria,
            "verifier": chosen_verifier,
            "protected_paths": protected_paths,
            "max_iterations": input.max_iterations.unwrap_or(DEFAULT_MAX_ITERATIONS),
            "max_tokens": input.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
            "max_spend_usd": input.max_spend_usd.unwrap_or(if once { 1.0 } else if standing {
                DEFAULT_STANDING_SPEND_USD
            } else {
                DEFAULT_MAX_SPEND_USD
            }),
            "max_wall_clock_sec": input.max_wall_clock_sec.unwrap_or(DEFAULT_MAX_WALL_CLOCK_SEC),
            "auto_continue_sec": input.auto_continue_sec.unwrap_or(DEFAULT_AUTO_CONTINUE_SEC),
        });
        if standing {
            // Same field names as the create request, so accepting the card
            // can send the contract straight back.
            let instructions = input.instructions.trim();
            draft_contract["original_prompt"] = json!(if instructions.is_empty() {
                input.title.trim()
            } else {
                instructions
            });
            if let Some(art) = character(&input.standing)? {
                draft_contract["character_svg"] = json!(art);
            }
            draft_contract["placement"] = json!(input.standing.placement);
            draft_contract["lifetime"] = json!(shape.lifetime);
            draft_contract["surface"] = json!(shape.surface);
            draft_contract["budget_period"] = json!(shape.budget_period);
            draft_contract["notify_policy"] = shape.notify_policy_json.clone();
            draft_contract["worker_speed"] = json!(if input.standing.worker_speed.is_none() {
                "fast"
            } else {
                shape.worker_speed
            });
            draft_contract["wake_sources"] = json!(input.standing.wake_sources);
            draft_contract["side_effects"] = json!(input.side_effects);
            draft_contract["needs_setup"] = json!(input.needs_setup);
            draft_contract["ambiguities"] = json!(input.ambiguities);
        }
        let rationale = json!(input.rationale_bullets);
        let estimate = json!({
            "summary": if standing && input.estimate_summary.trim().is_empty() {
                String::new()
            } else if input.estimate_summary.trim().is_empty() {
                "Estimate: 3–6 iterations · $8–18".to_owned()
            } else {
                input.estimate_summary
            }
        });

        qg::supersede_pending_goal_proposals(&mut *tx, chat.id)
            .await
            .map_err(db)?;
        let proposal = qg::create_goal_proposal(
            &mut *tx,
            &CreateGoalProposalParams {
                workspace_id,
                chat_id: chat.id,
                turn_id,
                proposed_by_persona_id: persona_id.or_else(|| chat_speaker_id(&chat)),
                mode,
                rationale_bullets_json: &rationale,
                estimate_json: &estimate,
                draft_contract_json: &draft_contract,
            },
        )
        .await
        .map_err(db)?;
        Ok(Some(GoalProposalView::from(proposal)))
    }

    /// Creates a Goal run and enqueues iteration 1 on the chat's turn spine.
    pub async fn create_and_start_goal_run(
        &self,
        workspace_id: Uuid,
        chat_id: Uuid,
        input: GoalRunCreateInput,
    ) -> Result<GoalStateBundle, AppError> {
        let tx = self.pool.begin().await.map_err(db)?;
        self.start_reviewed_goal(tx, workspace_id, chat_id, input, false)
            .await
    }

    pub(super) async fn start_reviewed_goal(
        &self,
        mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
        workspace_id: Uuid,
        chat_id: Uuid,
        mut input: GoalRunCreateInput,
        automatic: bool,
    ) -> Result<GoalStateBundle, AppError> {
        let standing_in = std::mem::take(&mut input.standing);
        let mut shape = standing_shape(&standing_in)?;
        if automatic && standing_in.allow_host {
            return Err(AppError::invalid(
                "allow_host",
                "Host access requires manual review",
            ));
        }
        if automatic {
            shape.source = "automatic";
        }
        let standing = shape.lifetime == GOAL_LIFETIME_STANDING
            || matches!(shape.surface, "persona_task" | "wisp");
        let once = standing && shape.lifetime == GOAL_LIFETIME_BOUNDED;
        let chat = qc::lock_chat_session(&mut *tx, chat_id, workspace_id)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        if standing && shape.parent_stream_chat_id.is_none() && chat.space_id.is_none() {
            if chat.is_stream {
                shape.parent_stream_chat_id = Some(chat.id);
            } else if let Some(pid) = chat_speaker_id(&chat) {
                shape.parent_stream_chat_id = qc::get_persona_stream_session(
                    &mut *tx,
                    workspace_id,
                    chat.created_by,
                    pid,
                )
                .await
                .map_err(db)?
                .map(|s| s.id);
            }
        }
        if standing {
            super::wisp_settings::require_permission(&mut tx, chat.id).await?;
        }
        if let Some(proposal) = input.proposal_id.filter(|_| standing) {
            let existing:Option<Uuid>=sqlx::query_scalar("SELECT released_goal_id FROM wisp_drafts WHERE chat_id=$1 AND proposal_id=$2 AND released_goal_id IS NOT NULL").bind(chat.id).bind(proposal).fetch_optional(&mut *tx).await.map_err(db)?;
            if let Some(id) = existing {
                let goal = qg::get_goal_run(&mut *tx, id, workspace_id)
                    .await
                    .map_err(db)?
                    .ok_or(AppError::NotFound)?;
                let verifier = self.default_verifier_for_chat(&mut tx, &chat).await?;
                return goal_bundle(&mut tx, goal, verifier).await;
            }
        }
        if qg::get_active_goal_run_for_chat(&mut *tx, chat.id)
            .await
            .map_err(db)?
            .is_some()
        {
            return Err(AppError::conflict(
                "this chat already has an active Goal run",
            ));
        }

        let default_verifier = self.default_verifier_for_chat(&mut tx, &chat).await?;
        let verifier_harness = input
            .verifier_harness
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| default_verifier.harness.clone());
        let verifier_model = input
            .verifier_model
            .unwrap_or_else(|| default_verifier.model.clone());
        let verifier_effort = input
            .verifier_effort
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| default_verifier.effort.clone());
        let verifier_persona_id = input.verifier_persona_id.or(default_verifier.persona_id);

        let selected;
        if standing {
            if standing_in.unlimited {
                if automatic
                    || !self
                        .wisp_plan(
                            workspace_id,
                            &chat.harness,
                            &verifier_harness,
                            &mut Default::default(),
                        )
                        .await
                {
                    return Err(super::wisp_edits::plan_error());
                }
                input.max_spend_usd = Some(0.);
            } else if input
                .max_spend_usd
                .is_some_and(|v| !v.is_finite() || v <= 0.)
            {
                return Err(AppError::invalid(
                    "max_spend_usd",
                    "Enter a positive limit or select Unlimited with a plan sign-in.",
                ));
            }
            if standing_in.read_only && standing_in.allow_host {
                return Err(AppError::invalid(
                    "read_only",
                    "Read-only checks require an isolated VM.",
                ));
            }
            selected = self
                .wisp_selection(
                    &mut tx,
                    &chat,
                    &standing_in.worker_model,
                    &standing_in.worker_effort,
                )
                .await?;
            shape.worker_harness = &chat.harness;
            shape.worker_model = &selected.model;
        }
        let title = if input.title.trim().is_empty() {
            draft_criteria_from_message(&input.original_prompt).0
        } else {
            input.title.trim().to_owned()
        };
        // A standing goal has no finish line, so it gets no drafted criteria
        // (and certainly not the PR-gates one).
        let criteria: Vec<GoalCriterion> = if input.criteria.is_empty() && standing {
            Vec::new()
        } else if input.criteria.is_empty() {
            draft_criteria_from_message(&input.original_prompt).1
        } else {
            input
                .criteria
                .into_iter()
                .enumerate()
                .map(|(i, mut c)| {
                    if c.id.trim().is_empty() {
                        c.id = format!("c{}", i + 1);
                    }
                    c.status = "pending".to_owned();
                    c
                })
                .collect()
        };
        let criteria_json = serde_json::to_value(&criteria).map_err(AppError::internal)?;
        let protected_paths = input
            .protected_paths
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| {
                DEFAULT_PROTECTED_PATHS
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect()
            });

        let start_commit_sha = qcr::chat_code_reviews(&mut *tx, chat.id)
            .await
            .map_err(db)?
            .into_iter()
            .find_map(|r| r.head_sha)
            .unwrap_or_default();

        if let Some(prop_id) = input.proposal_id {
            let proposal = qg::decide_goal_proposal(
                &mut *tx,
                prop_id,
                workspace_id,
                GOAL_PROPOSAL_STATUS_ACCEPTED,
            )
            .await
            .map_err(db)?
            .ok_or_else(|| {
                AppError::conflict("This proposal is no longer pending. Review the latest card.")
            })?;
            // The decision and first wake commit together. A stale card or a
            // request for another chat must not consume the pending proposal.
            let proposed_standing =
                proposal.draft_contract_json["lifetime"] == GOAL_LIFETIME_STANDING;
            let proposed_wisp = proposed_standing
                || matches!(
                    proposal.draft_contract_json["surface"].as_str(),
                    Some("persona_task" | "wisp")
                );
            if proposal.chat_id != chat.id
                || proposed_wisp != standing
                || proposed_standing != (standing && !once)
                || proposal
                    .draft_contract_json
                    .get("updates_goal_id")
                    .is_some()
            {
                return Err(AppError::conflict(
                    "The proposal does not match this chat or goal lifetime.",
                ));
            }
        }
        qg::supersede_pending_goal_proposals(&mut *tx, chat.id)
            .await
            .map_err(db)?;

        let goal = qg::create_goal_run(
            &mut *tx,
            &CreateGoalRunParams {
                workspace_id,
                chat_id: chat.id,
                status: if standing && !once {
                    GOAL_STATUS_WAITING_WAKE
                } else {
                    GOAL_STATUS_RUNNING_WORKER
                },
                title: &title,
                original_prompt: input.original_prompt.trim(),
                worker_persona_id: chat_speaker_id(&chat),
                verifier_persona_id,
                verifier_harness: &verifier_harness,
                verifier_model: &verifier_model,
                verifier_effort: &verifier_effort,
                criteria_json: &criteria_json,
                protected_paths: &protected_paths,
                max_iterations: input
                    .max_iterations
                    .unwrap_or(DEFAULT_MAX_ITERATIONS)
                    .clamp(1, 100),
                max_tokens: input.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS).max(10_000),
                max_spend_usd: input
                    .max_spend_usd
                    .unwrap_or(if once {
                        1.0
                    } else if standing {
                        DEFAULT_STANDING_SPEND_USD
                    } else {
                        DEFAULT_MAX_SPEND_USD
                    })
                    .max(0.0),
                max_wall_clock_sec: input
                    .max_wall_clock_sec
                    .unwrap_or(DEFAULT_MAX_WALL_CLOCK_SEC)
                    .max(60),
                stall_threshold: input
                    .stall_threshold
                    .unwrap_or(DEFAULT_STALL_THRESHOLD)
                    .clamp(1, 20),
                auto_continue_sec: input
                    .auto_continue_sec
                    .unwrap_or(DEFAULT_AUTO_CONTINUE_SEC)
                    .clamp(0, 3600),
                start_commit_sha: &start_commit_sha,
                shape,
            },
        )
        .await
        .map_err(db)?;

        if standing {
            if let Some(proposal) = input.proposal_id {
                sqlx::query("UPDATE wisp_drafts SET released_goal_id=$1, release_after=CASE WHEN $3 THEN release_after END WHERE proposal_id=$2")
                    .bind(goal.id).bind(proposal).bind(automatic).execute(&mut *tx).await.map_err(db)?;
            }
            save_placement(
                &mut tx,
                goal.id,
                &standing_in.placement,
                standing_in.allow_host,
            )
            .await?;
            super::wisp_edits::save_runtime(
                &mut tx,
                goal.id,
                &standing_in.worker_effort,
                automatic || standing_in.read_only,
            )
            .await?;
            // The first wake runs on release; the wake sources take it from there.
            self.insert_wake_sources(&mut tx, &goal, &standing_in.wake_sources)
                .await?;
            let release = qw::insert_goal_wake_event(
                &mut *tx,
                &InsertWakeEventParams {
                    goal_run_id: goal.id,
                    wake_source_id: None,
                    source_kind: WAKE_KIND_RELEASE,
                    dedup_key: "",
                    outcome: WAKE_OUTCOME_STARTED,
                    detail: "",
                    summary: if automatic {
                        "Automatically released after Undo"
                    } else {
                        "First run"
                    },
                    payload_json: &json!({}),
                    untrusted: false,
                },
            )
            .await
            .map_err(db)?
            .into_iter()
            .collect();
            let goal = self
                .start_standing_wake(&mut tx, goal, release, WAKE_KIND_RELEASE)
                .await?;
            let bundle = goal_bundle(&mut tx, goal, default_verifier).await?;
            tx.commit().await.map_err(db)?;
            return Ok(bundle);
        }

        let goal = qg::start_goal_iteration_on_run(&mut *tx, goal.id, 1)
            .await
            .map_err(db)?;
        let worker_prompt = build_worker_prompt(&goal, 1, "", "");
        let (_, _, turn) = self
            .start_chat_turn(
                &mut tx,
                chat,
                &worker_prompt,
                "high",
                false,
                0,
                0,
                ChatTurnOptions {
                    person_initiated: true,
                    trigger_override: Some(TRIGGER_GOAL_WORKER),
                    ..ChatTurnOptions::default()
                },
            )
            .await?;
        let iter = qg::create_goal_iteration(
            &mut *tx,
            goal.id,
            1,
            Some(turn.id),
            "",
            i32::try_from(criteria.len()).unwrap_or(0),
        )
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;

        Ok(GoalStateBundle {
            goal: Some(GoalRunView::from(goal)),
            iterations: vec![GoalIterationView::from(iter)],
            proposals: Vec::new(),
            suppress_goal_suggestions: false,
            default_verifier,
            wake_sources: Vec::new(),
            wake_events: Vec::new(),
        })
    }

    /// Worker calls `report_progress` during an active Goal run.
    pub async fn report_goal_progress(
        &self,
        workspace_id: Uuid,
        chat_id: Uuid,
        report: GoalProgressReport,
    ) -> Result<GoalIterationView, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let goal = qg::get_active_goal_run_for_chat(&mut *tx, chat_id)
            .await
            .map_err(db)?
            .filter(|g| g.workspace_id == workspace_id)
            .ok_or(AppError::NotFound)?;
        let iter = qg::get_latest_goal_iteration(&mut *tx, goal.id)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        let raw = serde_json::to_value(&report).map_err(AppError::internal)?;
        let updated = qg::update_goal_iteration_progress(&mut *tx, iter.id, &raw)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(GoalIterationView::from(updated))
    }

    /// Worker calls `declare_blocked` to pause into Needs You immediately.
    pub async fn declare_goal_blocked(
        &self,
        workspace_id: Uuid,
        chat_id: Uuid,
        summary: &str,
        what_was_tried: &[String],
        mut options: Vec<GoalPauseOption>,
    ) -> Result<GoalRunView, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let goal = qg::get_active_goal_run_for_chat(&mut *tx, chat_id)
            .await
            .map_err(db)?
            .filter(|g| g.workspace_id == workspace_id)
            .ok_or(AppError::NotFound)?;
        if options.is_empty() {
            options = default_pause_options("declared_blocked", &[]);
        }
        let mut full_summary = summary.trim().to_owned();
        if !what_was_tried.is_empty() {
            full_summary.push_str("\n\nWhat was tried:\n");
            for item in what_was_tried {
                full_summary.push_str(&format!("- {item}\n"));
            }
        }
        let opts_json = serde_json::to_value(&options).map_err(AppError::internal)?;
        let updated = qg::transition_goal_run_status(
            &mut *tx,
            goal.id,
            GOAL_STATUS_PAUSED_NEEDS_YOU,
            "declared_blocked",
            &full_summary,
            &opts_json,
        )
        .await
        .map_err(db)?;
        if let Some(iter) = qg::get_latest_goal_iteration(&mut *tx, goal.id)
            .await
            .map_err(db)?
        {
            let verdict_json = json!({
                "criteria_results": [],
                "integrity_assessment": "",
                "done": false,
                "next_brief": "",
                "pause_options": options,
            });
            qg::update_goal_iteration_verdict(
                &mut *tx,
                &IterationVerdictParams {
                    id: iter.id,
                    criteria_met_count: iter.criteria_met_count,
                    criteria_total_count: iter.criteria_total_count,
                    verdict_status: GOAL_VERDICT_BLOCKED,
                    verdict_json: &verdict_json,
                    next_brief: "",
                    brief_hash: "",
                    verifier_tokens: 0,
                    verifier_cost_usd: 0.0,
                    verdict: "",
                },
            )
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        Ok(GoalRunView::from(updated))
    }

    /// Verifier calls `submit_goal_verdict` during a `goal_verifier` turn.
    pub async fn submit_goal_verdict(
        &self,
        workspace_id: Uuid,
        chat_id: Uuid,
        submission: GoalVerdictSubmission,
    ) -> Result<GoalIterationView, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let goal = qg::get_active_goal_run_for_chat(&mut *tx, chat_id)
            .await
            .map_err(db)?
            .filter(|g| g.workspace_id == workspace_id)
            .ok_or(AppError::NotFound)?;
        if goal.status != GOAL_STATUS_VERIFYING {
            return Err(AppError::conflict(
                "submit_goal_verdict can only be called while the Goal run is verifying",
            ));
        }
        let iter = qg::get_latest_goal_iteration(&mut *tx, goal.id)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        if is_standing(&goal) && !iter.verdict.is_empty() {
            return Err(AppError::conflict("This wake already has a verdict."));
        }
        let mut submission = submission;
        let wake_verdict = if is_standing(&goal) {
            let v = normalize_standing_verdict(&submission.verdict).ok_or_else(|| {
                AppError::invalid(
                    "verdict",
                    "a standing goal needs a verdict: quiet, notify, needs_you, blocked or done",
                )
            })?;
            let v = if goal.lifetime == GOAL_LIFETIME_STANDING
                && matches!(goal.surface.as_str(), "persona_task" | "wisp")
                && iter.wake_source == WAKE_KIND_RELEASE
                && matches!(v, STANDING_VERDICT_NOTIFY | STANDING_VERDICT_DONE)
            {
                STANDING_VERDICT_QUIET
            } else {
                v
            };
            submission.verdict = v.to_owned();
            submission.done = v == STANDING_VERDICT_DONE;
            v
        } else {
            ""
        };
        let existing: Vec<GoalCriterion> =
            serde_json::from_value(goal.criteria_json.clone()).unwrap_or_default();
        let (_, met_count, total_count, _) = merge_verdict_into_criteria(&existing, &submission);
        let verdict_status = if is_standing(&goal) {
            match wake_verdict {
                STANDING_VERDICT_DONE => GOAL_VERDICT_MET,
                STANDING_VERDICT_BLOCKED => GOAL_VERDICT_BLOCKED,
                _ => GOAL_VERDICT_NOT_DONE,
            }
        } else if submission.done && met_count == total_count && total_count > 0 {
            GOAL_VERDICT_MET
        } else {
            GOAL_VERDICT_NOT_DONE
        };
        let brief_hash = normalize_brief_hash(&submission.next_brief);
        let verdict_json = serde_json::to_value(&submission).map_err(AppError::internal)?;
        let updated = qg::update_goal_iteration_verdict(
            &mut *tx,
            &IterationVerdictParams {
                id: iter.id,
                criteria_met_count: met_count,
                criteria_total_count: total_count,
                verdict_status,
                verdict_json: &verdict_json,
                next_brief: submission.next_brief.trim(),
                brief_hash: &brief_hash,
                verifier_tokens: 0,
                verifier_cost_usd: 0.0,
                verdict: wake_verdict,
            },
        )
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(GoalIterationView::from(updated))
    }

    pub async fn pause_goal_run(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
    ) -> Result<GoalRunView, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let goal = qg::lock_goal_run(&mut *tx, goal_id, workspace_id)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        let updated = qg::transition_goal_run_status(
            &mut *tx,
            goal.id,
            GOAL_STATUS_PAUSED_USER,
            "user_paused",
            "Paused by user.",
            &json!([]),
        )
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(GoalRunView::from(updated))
    }

    pub async fn stop_goal_run(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
    ) -> Result<GoalRunView, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let goal = qg::lock_goal_run(&mut *tx, goal_id, workspace_id)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        let updated = qg::transition_goal_run_status(
            &mut *tx,
            goal.id,
            GOAL_STATUS_STOPPED,
            "user_stopped",
            "Stopped by user.",
            &json!([]),
        )
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(GoalRunView::from(updated))
    }

    pub async fn accept_goal_as_done(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
    ) -> Result<GoalRunView, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let goal = qg::lock_goal_run(&mut *tx, goal_id, workspace_id)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        let updated = qg::transition_goal_run_status(
            &mut *tx,
            goal.id,
            GOAL_STATUS_DONE,
            "accepted_by_user",
            "Accepted as done by user.",
            &json!([]),
        )
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(GoalRunView::from(updated))
    }

    pub async fn steer_goal_run(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
        note: &str,
    ) -> Result<GoalRunView, AppError> {
        let trimmed = note.trim();
        if trimmed.is_empty() {
            return Err(AppError::invalid("note", "steer note must not be empty"));
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let goal = qg::lock_goal_run(&mut *tx, goal_id, workspace_id)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        if is_standing(&goal) {
            super::wisp_settings::require_permission(&mut tx, goal.chat_id).await?;
        }
        let updated = qg::set_goal_steer_note(&mut *tx, goal.id, trimmed)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(GoalRunView::from(updated))
    }

    /// Continues from `countdown_next`, `paused_user`, or `paused_needs_you` into the
    /// next fresh worker iteration (optionally replacing the verifier's `next_brief`).
    pub async fn continue_goal_run(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
        edited_brief: Option<&str>,
    ) -> Result<GoalRunView, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let goal = qg::lock_goal_run(&mut *tx, goal_id, workspace_id)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        let parked_standing = is_standing(&goal) && goal.status == GOAL_STATUS_WAITING_WAKE;
        if !parked_standing
            && !matches!(
                goal.status.as_str(),
                GOAL_STATUS_COUNTDOWN_NEXT | GOAL_STATUS_PAUSED_USER | GOAL_STATUS_PAUSED_NEEDS_YOU
            )
        {
            return Err(AppError::conflict(
                "Goal run is not waiting to continue or paused",
            ));
        }
        let updated = self
            .enqueue_next_worker_iteration(&mut tx, goal, edited_brief)
            .await?;
        tx.commit().await.map_err(db)?;
        Ok(GoalRunView::from(updated))
    }

    /// Handles a Needs You resolution chip or free-text reply on a paused Goal run.
    pub async fn resolve_goal_pause(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
        input: ResolveGoalPauseInput,
    ) -> Result<GoalRunView, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let mut goal = qg::lock_goal_run(&mut *tx, goal_id, workspace_id)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;

        if is_standing(&goal)
            && input.action.trim() == "dismiss"
            && goal.status != GOAL_STATUS_PAUSED_NEEDS_YOU
        {
            return Err(AppError::conflict("No pending decision."));
        }
        if is_standing(&goal)
            && !qw::lock_wisp_permission(&mut *tx, goal.chat_id)
                .await
                .map_err(db)?
        {
            if input.action.trim() != "dismiss" {
                return Err(super::wisp_settings::disabled());
            }
            let paused = qg::transition_goal_run_status(
                &mut *tx,
                goal.id,
                GOAL_STATUS_PAUSED_USER,
                "wisps_disabled",
                "Wisps turned off.",
                &json!([]),
            )
            .await
            .map_err(db)?;
            tx.commit().await.map_err(db)?;
            return Ok(GoalRunView::from(paused));
        }
        match input.action.trim() {
            // A standing goal's Needs You was read and needs nothing more:
            // park it for its next wake.
            "dismiss" if is_standing(&goal) => {
                let parked = qg::transition_goal_run_status(
                    &mut *tx,
                    goal.id,
                    if goal.lifetime == GOAL_LIFETIME_BOUNDED {
                        GOAL_STATUS_DONE
                    } else {
                        GOAL_STATUS_WAITING_WAKE
                    },
                    "",
                    "",
                    &json!([]),
                )
                .await
                .map_err(db)?;
                tx.commit().await.map_err(db)?;
                return Ok(GoalRunView::from(parked));
            }
            "allow_protected_path" => {
                let path = input
                    .path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| AppError::invalid("path", "path is required"))?;
                goal = qg::append_approved_protected_exception(&mut *tx, goal.id, path)
                    .await
                    .map_err(db)?;
                let note = format!(
                    "User approved editing protected path `{path}`. Proceed with that fix."
                );
                goal = qg::set_goal_steer_note(&mut *tx, goal.id, &note)
                    .await
                    .map_err(db)?;
            }
            "extend_budget" => {
                goal = qg::extend_goal_budget(
                    &mut *tx,
                    goal.id,
                    input.add_iterations.unwrap_or(4).clamp(1, 50),
                    input.add_tokens.unwrap_or(1_000_000).max(0),
                    input.add_spend_usd.unwrap_or(10.0).max(0.0),
                    input.add_wall_clock_sec.unwrap_or(3_600).max(0),
                )
                .await
                .map_err(db)?;
            }
            "edit_criteria" => {
                let criteria = input
                    .criteria
                    .ok_or_else(|| AppError::invalid("criteria", "criteria is required"))?;
                let raw = serde_json::to_value(&criteria).map_err(AppError::internal)?;
                goal = qg::update_goal_criteria(&mut *tx, goal.id, &raw)
                    .await
                    .map_err(db)?;
            }
            "stop_and_draft_pr" => {
                let stopped = qg::transition_goal_run_status(
                    &mut *tx,
                    goal.id,
                    GOAL_STATUS_STOPPED,
                    "stopped_for_draft_pr",
                    "Stopped by user to open a draft PR with partial progress.",
                    &json!([]),
                )
                .await
                .map_err(db)?;
                tx.commit().await.map_err(db)?;
                return Ok(GoalRunView::from(stopped));
            }
            "retry_now" | "custom_reply" => {
                if let Some(msg) = input
                    .message
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    goal = qg::set_goal_steer_note(&mut *tx, goal.id, msg)
                        .await
                        .map_err(db)?;
                }
            }
            other => {
                return Err(AppError::invalid(
                    "action",
                    format!("unknown resolve action: {other}"),
                ));
            }
        }

        let updated = self
            .enqueue_next_worker_iteration(&mut tx, goal, input.message.as_deref())
            .await?;
        tx.commit().await.map_err(db)?;
        Ok(GoalRunView::from(updated))
    }

    /// Rewinds Goal iteration tracking back to `iteration_num` and pauses the run.
    pub async fn rewind_goal_run(
        &self,
        workspace_id: Uuid,
        goal_id: Uuid,
        iteration_num: i32,
    ) -> Result<GoalRunView, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let goal = qg::lock_goal_run(&mut *tx, goal_id, workspace_id)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        let target = qg::get_goal_iteration(&mut *tx, goal.id, iteration_num)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        qg::rewind_goal_iterations_after(&mut *tx, goal.id, target.iteration_num)
            .await
            .map_err(db)?;
        let updated = qg::set_goal_run_current_iteration(&mut *tx, goal.id, target.iteration_num)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(GoalRunView::from(updated))
    }

    pub async fn dismiss_goal_proposal(
        &self,
        workspace_id: Uuid,
        proposal_id: Uuid,
        suppress_future: bool,
    ) -> Result<GoalProposalView, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let prop = qg::decide_goal_proposal(
            &mut *tx,
            proposal_id,
            workspace_id,
            GOAL_PROPOSAL_STATUS_DISMISSED,
        )
        .await
        .map_err(db)?
        .ok_or(AppError::NotFound)?;
        if suppress_future {
            qg::set_goal_chat_suppress_suggestions(&mut *tx, prop.chat_id, true)
                .await
                .map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        Ok(GoalProposalView::from(prop))
    }

    pub async fn set_goal_suggestions_suppressed(
        &self,
        workspace_id: Uuid,
        chat_id: Uuid,
        suppress: bool,
    ) -> Result<bool, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let _chat = qc::lock_chat_session(&mut *tx, chat_id, workspace_id)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        let val = qg::set_goal_chat_suppress_suggestions(&mut *tx, chat_id, suppress)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(val)
    }

    /// Background sweeper invoked by `AppWorkers` every second to promote expired
    /// `countdown_next` Goal runs into their next fresh worker iteration.
    pub async fn advance_due_goal_countdowns(&self) -> Result<usize, AppError> {
        let due = qg::list_due_countdown_goal_runs(&self.pool, 20)
            .await
            .map_err(db)?;
        let mut advanced = 0usize;
        for row in due {
            let mut tx = self.pool.begin().await.map_err(db)?;
            let Some(goal) = qg::lock_goal_run(&mut *tx, row.id, row.workspace_id)
                .await
                .map_err(db)?
            else {
                tx.commit().await.map_err(db)?;
                continue;
            };
            if goal.status != GOAL_STATUS_COUNTDOWN_NEXT
                || goal.countdown_until.is_none_or(|until| until > Utc::now())
            {
                tx.commit().await.map_err(db)?;
                continue;
            }
            if let Err(err) = self
                .enqueue_next_worker_iteration(&mut tx, goal, None)
                .await
            {
                tracing::warn!(goal_id = %row.id, %err, "failed to advance due Goal countdown");
                tx.rollback().await.ok();
                continue;
            }
            tx.commit().await.map_err(db)?;
            advanced += 1;
        }
        Ok(advanced)
    }

    async fn enqueue_next_worker_iteration(
        &self,
        conn: &mut PgConnection,
        goal: GoalRun,
        edited_brief: Option<&str>,
    ) -> Result<GoalRun, AppError> {
        if is_standing(&goal) {
            return self.resume_standing_goal(conn, goal, edited_brief).await;
        }
        let chat = qc::lock_chat_session(&mut *conn, goal.chat_id, goal.workspace_id)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        let prev_iter = qg::get_latest_goal_iteration(&mut *conn, goal.id)
            .await
            .map_err(db)?;
        let brief = match edited_brief.map(str::trim).filter(|s| !s.is_empty()) {
            Some(custom) => {
                if let Some(prev) = &prev_iter {
                    let h = normalize_brief_hash(custom);
                    qg::update_goal_iteration_next_brief(&mut *conn, prev.id, custom, &h)
                        .await
                        .map_err(db)?;
                }
                custom.to_owned()
            }
            None => prev_iter
                .as_ref()
                .map(|i| i.next_brief.clone())
                .unwrap_or_default(),
        };

        let next_num = goal.current_iteration + 1;
        if next_num > goal.max_iterations {
            let opts = default_pause_options("budget_iterations", &[]);
            let opts_json = serde_json::to_value(&opts).map_err(AppError::internal)?;
            return qg::transition_goal_run_status(
                &mut *conn,
                goal.id,
                GOAL_STATUS_PAUSED_NEEDS_YOU,
                "budget_iterations",
                &format!(
                    "Reached iteration limit ({}/{}).",
                    goal.current_iteration, goal.max_iterations
                ),
                &opts_json,
            )
            .await
            .map_err(db);
        }

        let steer_note = goal.pending_steer_note.clone();
        let started = qg::start_goal_iteration_on_run(&mut *conn, goal.id, next_num)
            .await
            .map_err(db)?;
        let prompt = build_worker_prompt(&started, next_num, &brief, &steer_note);
        let (_, _, turn) = self
            .start_chat_turn(
                conn,
                chat,
                &prompt,
                "high",
                false,
                0,
                0,
                ChatTurnOptions {
                    person_initiated: false,
                    trigger_override: Some(TRIGGER_GOAL_WORKER),
                    ..ChatTurnOptions::default()
                },
            )
            .await?;
        let criteria: Vec<GoalCriterion> =
            serde_json::from_value(started.criteria_json.clone()).unwrap_or_default();
        qg::create_goal_iteration(
            &mut *conn,
            started.id,
            next_num,
            Some(turn.id),
            &brief,
            i32::try_from(criteria.len()).unwrap_or(0),
        )
        .await
        .map_err(db)?;
        Ok(started)
    }
}

impl Service {
    /// Continue/resolve on a standing goal: run a wake now, carrying the
    /// person's note and every queued request.
    async fn resume_standing_goal(
        &self,
        conn: &mut PgConnection,
        mut goal: GoalRun,
        note: Option<&str>,
    ) -> Result<GoalRun, AppError> {
        if goal.lifetime == GOAL_LIFETIME_BOUNDED {
            return Err(AppError::conflict("A one-shot Wisp cannot run again."));
        }
        let note = note.map(str::trim).filter(|s| !s.is_empty());
        if let Some(n) = note {
            goal = qg::set_goal_steer_note(&mut *conn, goal.id, n)
                .await
                .map_err(db)?;
        }
        let manual = qw::insert_goal_wake_event(
            &mut *conn,
            &InsertWakeEventParams {
                goal_run_id: goal.id,
                wake_source_id: None,
                source_kind: WAKE_KIND_MANUAL,
                dedup_key: "",
                outcome: WAKE_OUTCOME_STARTED,
                detail: "",
                summary: note.unwrap_or("Resumed by you"),
                payload_json: &json!({}),
                untrusted: false,
            },
        )
        .await
        .map_err(db)?
        .into_iter()
        .collect();
        self.start_standing_wake(conn, goal, manual, WAKE_KIND_MANUAL)
            .await
    }
}

/// Reads a standing verdict leniently (`needs-you`, `Notify`); `None` when
/// it is none of the five.
pub fn normalize_standing_verdict(v: &str) -> Option<&'static str> {
    match v
        .trim()
        .to_ascii_lowercase()
        .replace(['-', ' '], "_")
        .as_str()
    {
        "quiet" => Some(STANDING_VERDICT_QUIET),
        "notify" => Some(STANDING_VERDICT_NOTIFY),
        "needs_you" => Some(STANDING_VERDICT_NEEDS_YOU),
        "blocked" => Some(STANDING_VERDICT_BLOCKED),
        "done" => Some(STANDING_VERDICT_DONE),
        _ => None,
    }
}

/// How many wake requests a goal's state shows.
const WAKE_EVENTS_SHOWN: i64 = 50;

async fn wake_views(
    conn: &mut PgConnection,
    goal_id: Uuid,
) -> Result<(Vec<GoalWakeSourceView>, Vec<GoalWakeEventView>), AppError> {
    let sources = qw::list_goal_wake_sources(&mut *conn, goal_id)
        .await
        .map_err(db)?
        .into_iter()
        .map(GoalWakeSourceView::from)
        .collect();
    let events = qw::list_goal_wake_events(&mut *conn, goal_id, WAKE_EVENTS_SHOWN)
        .await
        .map_err(db)?
        .into_iter()
        .map(GoalWakeEventView::from)
        .collect();
    Ok((sources, events))
}

/// A goal's state without its chat's proposals: what creating a goal returns.
async fn goal_bundle(
    conn: &mut PgConnection,
    goal: GoalRun,
    default_verifier: VerifierChoice,
) -> Result<GoalStateBundle, AppError> {
    let iterations = qg::list_goal_iterations(&mut *conn, goal.id)
        .await
        .map_err(db)?
        .into_iter()
        .map(GoalIterationView::from)
        .collect();
    let (wake_sources, wake_events) = wake_views(conn, goal.id).await?;
    let mut goal = GoalRunView::from(goal);
    attach_characters(conn, std::slice::from_mut(&mut goal)).await?;
    Ok(GoalStateBundle {
        goal: Some(goal),
        iterations,
        proposals: Vec::new(),
        suppress_goal_suggestions: false,
        default_verifier,
        wake_sources,
        wake_events,
    })
}

fn character(input: &StandingGoalInput) -> Result<Option<String>, AppError> {
    input
        .character_svg
        .as_deref()
        .map(crate::personas::character::check_character_svg)
        .transpose()
}

pub(super) async fn save_placement(
    conn: &mut PgConnection,
    id: Uuid,
    policy: &Placement,
    host: bool,
) -> Result<(), AppError> {
    policy
        .validate()
        .map_err(|msg| AppError::invalid("placement", msg))?;
    if host && policy.mode != Mode::Require {
        return Err(AppError::invalid(
            "allow_host",
            "Host access needs a required runner or label",
        ));
    }
    sqlx::query("DELETE FROM wisp_host_grants WHERE goal_id=$1")
        .bind(id)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    if host {
        sqlx::query("INSERT INTO wisp_host_grants (goal_id) VALUES ($1)")
            .bind(id)
            .execute(&mut *conn)
            .await
            .map_err(db)?;
    }
    if policy.mode == Mode::Automatic {
        sqlx::query("DELETE FROM wisp_placements WHERE goal_id=$1")
            .bind(id)
            .execute(conn)
            .await
            .map_err(db)?;
    } else {
        sqlx::query("INSERT INTO wisp_placements (goal_id,placement) VALUES ($1,$2) ON CONFLICT(goal_id) DO UPDATE SET placement=excluded.placement")
            .bind(id).bind(sqlx::types::Json(policy)).execute(conn).await.map_err(db)?;
    }
    Ok(())
}

pub(super) async fn attach_characters(
    conn: &mut PgConnection,
    goals: &mut [GoalRunView],
) -> Result<(), AppError> {
    let ids: Vec<_> = goals
        .iter()
        .filter(|g| {
            g.lifetime == GOAL_LIFETIME_STANDING
                || matches!(g.surface.as_str(), "persona_task" | "wisp")
        })
        .map(|g| g.id)
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    #[derive(sqlx::FromRow)]
    struct Activity {
        worker_effort: String,
        read_only: bool,
        harness: String,
        interval_sec: Option<i32>,
        placement: Option<sqlx::types::Json<Placement>>,
        effective: Option<sqlx::types::Json<Placement>>,
        host: bool,
        last_runner: Option<Value>,
        waiting: bool,
        id: Uuid,
        character_svg: Option<String>,
        next_wake_at: Option<chrono::DateTime<Utc>>,
        last_summary: Option<String>,
        last_verdict: Option<String>,
    }
    let rows: Vec<Activity> = sqlx::query_as(
        "SELECT coalesce(r.effort,'') AS worker_effort, (g.source='automatic' OR coalesce(r.read_only,false)) AS read_only,
            coalesce(nullif(g.worker_harness,''),chat.harness) AS harness,
            (SELECT CASE WHEN count(*)=1 AND min(kind)='interval' THEN min(interval_sec) END FROM goal_wake_sources WHERE goal_run_id=g.id AND enabled) AS interval_sec,
            g.id,per.character_svg,p.placement,coalesce(p.placement,d.placement) AS effective,
            h.goal_id IS NOT NULL AS host,
            EXISTS (SELECT 1 FROM goal_iterations j JOIN run_turns t ON t.id IN(j.worker_turn_id,j.verifier_turn_id)
                    WHERE j.goal_run_id=g.id AND t.status='pending') AS waiting,
            (SELECT jsonb_build_object('id',t.leased_node_id,'name',n.name,'os',n.os,'arch',n.arch,'labels',n.labels,'at',t.process_started_at)
             FROM goal_iterations j JOIN run_turns t ON t.id=j.worker_turn_id
             LEFT JOIN runner_nodes n ON n.id=t.leased_node_id AND n.workspace_id=g.workspace_id
             WHERE j.goal_run_id=g.id AND t.leased_node_id IS NOT NULL ORDER BY j.iteration_num DESC LIMIT 1) AS last_runner,
            CASE WHEN g.status='waiting_wake' THEN
                (SELECT min(next_wake_at) FROM goal_wake_sources WHERE goal_run_id=g.id AND enabled)
            END AS next_wake_at,
            i.verdict_json->>'summary' AS last_summary,i.verdict AS last_verdict
         FROM goal_runs g JOIN chat_sessions chat ON chat.id=g.chat_id
         LEFT JOIN wisp_runtime_settings r ON r.goal_id=g.id
         LEFT JOIN personas per ON per.id=coalesce(g.worker_persona_id, chat.persona_id)
         LEFT JOIN wisp_placements p ON p.goal_id=g.id
         LEFT JOIN wisp_host_grants h ON h.goal_id=g.id
         LEFT JOIN runner_placement_defaults d ON d.workspace_id=g.workspace_id AND d.workload='wisp'
         LEFT JOIN LATERAL (SELECT verdict,verdict_json FROM goal_iterations
             WHERE goal_run_id=g.id AND verdict<>'' ORDER BY iteration_num DESC LIMIT 1) i ON true
         WHERE g.id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(conn)
    .await
    .map_err(db)?;
    let mut art: std::collections::HashMap<_, _> =
        rows.into_iter().map(|row| (row.id, row)).collect();
    for goal in goals {
        if let Some(row) = art.remove(&goal.id) {
            goal.worker_effort = row.worker_effort;
            goal.worker_harness = row.harness;
            goal.interval_sec = row.interval_sec;
            goal.read_only = row.read_only;
            goal.placement = row.placement.map(|v| v.0).unwrap_or_default();
            goal.effective_placement = row.effective.map(|v| v.0).unwrap_or_default();
            goal.allow_host = row.host;
            goal.waiting_for_runner = row.waiting;
            goal.last_runner = row.last_runner;
            goal.character_svg = row.character_svg;
            goal.next_wake_at = row.next_wake_at;
            goal.last_verdict = row.last_verdict;
            goal.last_summary = row.last_summary;
        }
    }
    Ok(())
}

/// Checks the standing fields of a create request and turns them into the
/// goal's shape. Bounded goals take the default shape.
pub(super) fn standing_shape(input: &StandingGoalInput) -> Result<GoalRunShape<'_>, AppError> {
    input
        .placement
        .validate()
        .map_err(|msg| AppError::invalid("placement", msg))?;
    if input.allow_host && input.placement.mode != Mode::Require {
        return Err(AppError::invalid(
            "allow_host",
            "Host access needs a required runner or label",
        ));
    }
    let pick = |v: &Option<String>,
                allowed: &[&'static str],
                default: &'static str,
                field: &str| {
        match v.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            None => Ok(default),
            Some(v) => allowed
                .iter()
                .find(|a| a.eq_ignore_ascii_case(v))
                .copied()
                .ok_or_else(|| AppError::invalid(field, format!("unknown {field}: {v}"))),
        }
    };
    let lifetime = pick(
        &input.lifetime,
        &[GOAL_LIFETIME_BOUNDED, GOAL_LIFETIME_STANDING],
        GOAL_LIFETIME_BOUNDED,
        "lifetime",
    )?;
    let standing = lifetime == GOAL_LIFETIME_STANDING;
    if !standing {
        if !input.wake_sources.is_empty() {
            return Err(AppError::invalid(
                "wake_sources",
                "only a standing goal has wake sources",
            ));
        }
        if !matches!(input.surface.as_deref(), Some("persona_task" | "wisp")) {
            return Ok(GoalRunShape::default());
        }
        if input
            .budget_period
            .as_deref()
            .is_some_and(|period| period != "total")
        {
            return Err(AppError::invalid(
                "budget_period",
                "a one-shot task uses a total budget",
            ));
        }
    }
    validate_wake_sources(&input.wake_sources)?;
    let notify_policy_json = match &input.notify_policy {
        None | Some(Value::Null) => json!({}),
        Some(Value::String(text)) => json!({ "text": text.trim() }),
        Some(v @ Value::Object(_)) => v.clone(),
        Some(_) => {
            return Err(AppError::invalid(
                "notify_policy",
                "give the ping policy as text or an object",
            ));
        }
    };
    let source = input
        .source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("chat");
    let source: &'static str = match source {
        "chat" => "chat",
        "flyout" => "flyout",
        "hotkey" => "hotkey",
        "imessage" => "imessage",
        "mail" => "mail",
        "mcp" => "mcp",
        _ => "other",
    };
    Ok(GoalRunShape {
        surface: pick(
            &input.surface,
            &["chat", "persona_task", "wisp"],
            "chat",
            "surface",
        )?,
        lifetime,
        budget_period: pick(
            &input.budget_period,
            &["total", "day", "week", "month"],
            if standing { "week" } else { "total" },
            "budget_period",
        )?,
        notify_policy_json,
        worker_harness: "",
        worker_model: "",
        worker_speed: pick(
            &input.worker_speed,
            &["fast", "standard"],
            "standard",
            "worker_speed",
        )?,
        source,
        parent_stream_chat_id: input.parent_stream_chat_id,
    })
}

/// Computes `countdown_until` for a Goal run when `auto_continue_sec > 0`.
pub fn countdown_deadline(auto_continue_sec: i32) -> Option<chrono::DateTime<Utc>> {
    if auto_continue_sec <= 0 {
        None
    } else {
        Some(Utc::now() + Duration::seconds(i64::from(auto_continue_sec)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `protocol/wisps` holds what `/wisps` and `/chats/{id}/goal` send, and the iPhone's Swift
    /// tests decode the same files with the generated API types. Reading each file into the
    /// server's own view types and writing it back unchanged proves the fixture is exactly the
    /// server's shape, so the Swift side is tested against what the server really sends.
    #[test]
    fn wisp_protocol_fixtures_are_the_server_shape() {
        fn round_trip<T: serde::de::DeserializeOwned + Serialize>(name: &str) {
            let path = format!(
                "{}/../../../protocol/wisps/{name}",
                env!("CARGO_MANIFEST_DIR")
            );
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
            let fixture: Value = serde_json::from_str(&text).expect("fixture is JSON");
            let typed: T = serde_json::from_value(fixture.clone())
                .unwrap_or_else(|e| panic!("{name} is not what the server sends: {e}"));
            assert_eq!(
                serde_json::to_value(typed).expect("serializes"),
                fixture,
                "{name} has fields the server would not send, or lacks ones it would"
            );
        }

        #[derive(Serialize, Deserialize)]
        struct PersonaTaskFeed {
            tasks: Vec<GoalRunView>,
        }
        round_trip::<PersonaTaskFeed>("feed.json");
        round_trip::<GoalStateBundle>("chat-goal.json");
    }

    #[test]
    fn brief_hash_normalizes_case_and_whitespace() {
        let a = normalize_brief_hash("Fix   clippy at  sync/plan.rs:88\n");
        let b = normalize_brief_hash("fix clippy at sync/plan.rs:88");
        assert_eq!(a, b);
        assert!(!a.is_empty());
        assert_eq!(normalize_brief_hash("   "), "");
    }

    #[test]
    fn glob_matches_protected_paths_and_exceptions() {
        assert!(glob_matches("tests/**", "tests/sync_roundtrip.rs"));
        assert!(glob_matches("tests/**", "tests/sub/pool.rs"));
        assert!(glob_matches(".vesper/gates.yaml", ".vesper/gates.yaml"));
        assert!(!glob_matches("tests/**", "rust/src/lib.rs"));
    }

    #[test]
    fn integrity_scanner_flags_protected_paths_and_skipped_tests() {
        let changed = vec![
            "tests/sync_roundtrip.rs".to_owned(),
            "tests/support/pool.rs".to_owned(),
            "rust/src/sync.rs".to_owned(),
        ];
        let diff = "\
+++ b/tests/sync_roundtrip.rs
+#[ignore = \"flaky\"]
-#[test]
";
        let protected = vec!["tests/**".to_owned(), ".vesper/gates.yaml".to_owned()];
        let approved = vec!["tests/support/pool.rs".to_owned()];

        let flags = scan_integrity_flags(&changed, diff, &protected, &approved);
        assert!(flags.iter().any(|f| f.kind == "protected_path"
            && f.path == "tests/sync_roundtrip.rs"
            && !f.approved));
        assert!(flags.iter().any(|f| f.kind == "protected_path"
            && f.path == "tests/support/pool.rs"
            && f.approved));
        assert!(
            flags
                .iter()
                .any(|f| f.kind == "test_ignored" && f.path == "tests/sync_roundtrip.rs")
        );
        assert!(
            flags
                .iter()
                .any(|f| f.kind == "test_deleted" && f.path == "tests/sync_roundtrip.rs")
        );
    }

    #[test]
    fn draft_criteria_extracts_clauses_and_appends_pr_gates() {
        let (title, criteria) = draft_criteria_from_message(
            "Port the Knowledge folder sync engine from Go to Rust; delete the Go path. Keep going until it's done.",
        );
        assert!(title.starts_with("Port the Knowledge folder sync engine"));
        assert!(criteria.len() >= 3);
        assert!(
            criteria.last().is_some_and(
                |c| c.source == "Space PR gates" && c.text.contains("PR quality gates")
            )
        );
    }

    #[test]
    fn merge_verdict_tracks_newly_met_criteria() {
        let existing = vec![
            GoalCriterion {
                id: "c1".into(),
                text: "One".into(),
                source: "your message".into(),
                status: "met".into(),
                evidence: "ok".into(),
            },
            GoalCriterion {
                id: "c2".into(),
                text: "Two".into(),
                source: "Space PR gates".into(),
                status: "unmet".into(),
                evidence: "clippy".into(),
            },
        ];
        let verdict = GoalVerdictSubmission {
            criteria_results: vec![
                CriterionVerdict {
                    id: "c1".into(),
                    status: "met".into(),
                    evidence: "still ok".into(),
                },
                CriterionVerdict {
                    id: "c2".into(),
                    status: "met".into(),
                    evidence: "clippy fixed".into(),
                },
            ],
            done: true,
            ..Default::default()
        };
        let (updated, met, total, newly_met) = merge_verdict_into_criteria(&existing, &verdict);
        assert_eq!(met, 2);
        assert_eq!(total, 2);
        assert_eq!(newly_met, 1);
        assert_eq!(updated[1].evidence, "clippy fixed");
    }
}
