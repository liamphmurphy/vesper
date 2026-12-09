//! Core types, constants, and narrow integration traits for the War Room &
//! Calibrated Decision Ledger, ported from `server/internal/warroom/types.go`.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;
use vesper_core::error::AppError;

pub const STATUS_DRAFT: &str = "draft";
pub const STATUS_QUEUED: &str = "queued";
pub const STATUS_BLIND_RUNNING: &str = "blind_running";
pub const STATUS_RED_TEAM_RUNNING: &str = "red_team_running";
pub const STATUS_SYNTHESIZING: &str = "synthesizing";
pub const STATUS_READY: &str = "ready";
pub const STATUS_DECIDED: &str = "decided";
pub const STATUS_FAILED: &str = "failed";

pub const PHASE_BLIND: &str = "blind";
pub const PHASE_RED_TEAM: &str = "red_team";
pub const PHASE_SYNTHESIZE: &str = "synthesize";
pub const PHASE_ALL: &str = "all";

pub const DECISION_OPEN: &str = "open";
pub const DECISION_DUE: &str = "due";
pub const DECISION_REVIEWED: &str = "reviewed";
pub const DECISION_SUPERSEDED: &str = "superseded";

pub const OUTCOME_SUCCEEDED: &str = "succeeded";
pub const OUTCOME_MIXED: &str = "mixed";
pub const OUTCOME_FAILED: &str = "failed";

pub const MIN_PERSONAS: usize = 2;
pub const MAX_PERSONAS: usize = 6;
pub const DEFAULT_REVIEW_INTERVAL_DAYS: i32 = 90;
pub const MIN_REVIEW_INTERVAL_DAYS: i32 = 1;
pub const MAX_REVIEW_INTERVAL_DAYS: i32 = 3650;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Snapshot of a persona participating in a War Room.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonaProfile {
    pub id: Uuid,
    pub name: String,
    pub color: String,
    pub role: String,
    pub instructions: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ephemeral: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Session-scoped temporary persona input.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EphemeralPersonaInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instructions: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestPanelInput {
    pub title: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub context_summary: String,
    #[serde(default)]
    pub count: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub preset: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestPanelResponse {
    pub personas: Vec<PersonaProfile>,
    pub source: String,
}

/// Passed to a [`PersonaRunner`] for one deliberation step. In `PHASE_BLIND`,
/// `sibling_entries`, `all_blind_entries`, and `all_red_team_entries` are
/// strictly empty so no persona can see another persona's blind position paper.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PersonaPromptRequest {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub session_id: Uuid,
    pub phase: String,
    pub persona: PersonaProfile,
    pub title: String,
    pub prompt: String,
    pub context_summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sibling_entries: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub all_blind_entries: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub all_red_team_entries: Vec<Entry>,
}

/// Structured analytical output returned by a [`PersonaRunner`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonaPromptResponse {
    pub stance: String,
    pub confidence_pct: i32,
    pub summary: String,
    pub body_markdown: String,
    #[serde(default)]
    pub assumptions: Vec<String>,
    #[serde(default)]
    pub risks: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_entry_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_persona: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model_used: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consensus_points: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tradeoff_matrix: Vec<TradeoffRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggested_kill_criteria: Vec<String>,
}

/// Executes one persona turn for blind, red_team, or synthesize phases
/// (Go `warroom.PersonaRunner`).
pub trait PersonaRunner: Send + Sync {
    fn run<'a>(
        &'a self,
        req: PersonaPromptRequest,
    ) -> BoxFuture<'a, Result<PersonaPromptResponse, String>>;
}

/// Generates a panel of temporary personas for a decision prompt
/// (Go `warroom.PanelSuggester`).
pub trait PanelSuggester: Send + Sync {
    fn suggest<'a>(
        &'a self,
        ws: Uuid,
        user_id: Uuid,
        input: SuggestPanelInput,
    ) -> BoxFuture<'a, Result<(Vec<PersonaProfile>, String), String>>;
}

/// Input passed to [`DecisionNoteStore::create_decision_note`].
/// Mirrors `artifacts.NewArtifact` in `server/internal/warroom/store.go:createDecisionNote`.
#[derive(Clone, Debug)]
pub struct NewDecisionNote {
    pub path: String,
    pub title: String,
    pub summary: String,
    pub properties: Value,
    pub body_md: String,
}

/// Narrow stand-in trait for `server/internal/artifacts.Service.Create` called
/// by `warroom.Service.createDecisionNote` (`server/internal/warroom/store.go`).
pub trait DecisionNoteStore: Send + Sync {
    fn create_decision_note<'a>(
        &'a self,
        ws: Uuid,
        user_id: Uuid,
        note: NewDecisionNote,
    ) -> BoxFuture<'a, Result<(Uuid, String), AppError>>;
}

/// Input passed to [`DecisionReminderStore::create_reminder`].
/// Mirrors `calendar.CreateReminderInput` in `server/internal/warroom/decisions.go:CommitDecision`.
#[derive(Clone, Debug)]
pub struct NewDecisionReminder {
    pub list_name: String,
    pub title: String,
    pub notes: String,
    pub due_at: DateTime<Utc>,
    pub priority: i32,
}

/// Narrow stand-in trait for `server/internal/calendar.Service.{CreateReminder,CompleteReminder}`
/// called by `warroom.Service.{CommitDecision,RecordOutcome}`
/// (`server/internal/warroom/decisions.go`).
pub trait DecisionReminderStore: Send + Sync {
    fn create_reminder<'a>(
        &'a self,
        ws: Uuid,
        user_id: Uuid,
        input: NewDecisionReminder,
    ) -> BoxFuture<'a, Result<Uuid, AppError>>;

    fn complete_reminder<'a>(
        &'a self,
        ws: Uuid,
        user_id: Uuid,
        reminder_id: Uuid,
        completed: bool,
    ) -> BoxFuture<'a, Result<(), AppError>>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeoffRow {
    pub option: String,
    pub upside: String,
    pub downside: String,
    pub reversible: bool,
    pub time_to_signal: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DissentItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona_id: Option<Uuid>,
    pub persona_name: String,
    pub persona_color: String,
    pub stance: String,
    pub confidence_pct: i32,
    pub objection: String,
    pub key_risk: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Synthesis {
    pub recommended_bet: String,
    pub recommended_confidence_pct: i32,
    pub consensus_points: Vec<String>,
    pub tradeoff_matrix: Vec<TradeoffRow>,
    pub dissent_register: Vec<DissentItem>,
    pub suggested_kill_criteria: Vec<String>,
    pub summary_markdown: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<Uuid>,
    pub title: String,
    pub prompt: String,
    pub context_summary: String,
    pub linked_paths: Vec<String>,
    pub repo_url: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub requested_phase: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_model: String,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub persona_models: HashMap<String, String>,
    pub persona_ids: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ephemeral_personas: Vec<PersonaProfile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub personas: Vec<PersonaProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synthesis: Option<Synthesis>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error_message: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: Uuid,
    pub session_id: Uuid,
    pub workspace_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona_id: Option<Uuid>,
    pub persona_name: String,
    pub persona_color: String,
    pub persona_role: String,
    pub phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_entry_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_persona: String,
    pub stance: String,
    pub confidence_pct: i32,
    pub summary: String,
    pub body_markdown: String,
    pub assumptions: Vec<String>,
    pub risks: Vec<String>,
    pub model_used: String,
    pub latency_ms: i32,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionDetail {
    pub session: Session,
    pub personas: Vec<PersonaProfile>,
    pub blind_entries: Vec<Entry>,
    pub red_team_entries: Vec<Entry>,
    pub linked_decisions: Vec<DecisionEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreateSessionInput {
    #[serde(default)]
    pub space_id: Option<Uuid>,
    pub title: String,
    pub prompt: String,
    #[serde(default)]
    pub context_summary: String,
    #[serde(default)]
    pub linked_paths: Vec<String>,
    #[serde(default)]
    pub repo_url: String,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub persona_models: HashMap<String, String>,
    #[serde(default)]
    pub persona_ids: Vec<Uuid>,
    #[serde(default)]
    pub ephemeral_personas: Vec<EphemeralPersonaInput>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionAlternative {
    pub option: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecisionEntry {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub war_room_session_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<Uuid>,
    pub title: String,
    pub decision_summary: String,
    pub chosen_option: String,
    pub alternatives: Vec<DecisionAlternative>,
    pub confidence_pct: i32,
    pub kill_criteria: String,
    pub dissent_summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knowledge_artifact_id: Option<Uuid>,
    pub knowledge_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reminder_id: Option<Uuid>,
    pub review_interval_days: i32,
    pub review_due_at: DateTime<Utc>,
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome_score: Option<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub outcome_notes: String,
    pub prescient_persona_ids: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CommitDecisionInput {
    #[serde(default)]
    pub space_id: Option<Uuid>,
    pub title: String,
    pub decision_summary: String,
    #[serde(default)]
    pub chosen_option: String,
    #[serde(default)]
    pub alternatives: Vec<DecisionAlternative>,
    pub confidence_pct: i32,
    #[serde(default)]
    pub kill_criteria: String,
    #[serde(default)]
    pub dissent_summary: String,
    #[serde(default)]
    pub review_interval_days: i32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RecordOutcomeInput {
    pub outcome: String,
    #[serde(default)]
    pub outcome_notes: String,
    #[serde(default)]
    pub prescient_persona_ids: Vec<Uuid>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CalibrationBucket {
    pub label: String,
    pub min_pct: i32,
    pub max_pct: i32,
    pub count: i32,
    pub avg_confidence_pct: f64,
    pub actual_success_pct: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PersonaPrescienceStat {
    pub persona_id: Uuid,
    pub persona_name: String,
    pub persona_color: String,
    pub prescient_count: i32,
    pub participated_count: i32,
    pub prescience_rate: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CalibrationStats {
    pub total_decisions: i32,
    pub reviewed_count: i32,
    pub due_count: i32,
    pub open_count: i32,
    pub avg_confidence_pct: f64,
    pub avg_outcome_rate: f64,
    pub brier_score: Option<f64>,
    pub calibration_grade: String,
    pub buckets: Vec<CalibrationBucket>,
    pub persona_prescience: Vec<PersonaPrescienceStat>,
}
