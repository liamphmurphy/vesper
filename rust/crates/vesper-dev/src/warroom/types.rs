//! Core types, constants, and narrow integration traits for the War Room.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const STATUS_DRAFT: &str = "draft";
pub const STATUS_QUEUED: &str = "queued";
pub const STATUS_BLIND_RUNNING: &str = "blind_running";
pub const STATUS_RED_TEAM_RUNNING: &str = "red_team_running";
pub const STATUS_SYNTHESIZING: &str = "synthesizing";
pub const STATUS_READY: &str = "ready";
pub const STATUS_FAILED: &str = "failed";

pub const PHASE_BLIND: &str = "blind";
pub const PHASE_RED_TEAM: &str = "red_team";
pub const PHASE_SYNTHESIZE: &str = "synthesize";
pub const PHASE_ALL: &str = "all";

pub const MIN_PERSONAS: usize = 2;
pub const MAX_PERSONAS: usize = 6;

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

/// Executes one persona turn for blind, red_team, or synthesize phases.
pub trait PersonaRunner: Send + Sync {
    fn run<'a>(
        &'a self,
        req: PersonaPromptRequest,
    ) -> BoxFuture<'a, Result<PersonaPromptResponse, String>>;
}

/// Generates a panel of temporary personas for a decision prompt.
pub trait PanelSuggester: Send + Sync {
    fn suggest<'a>(
        &'a self,
        ws: Uuid,
        user_id: Uuid,
        input: SuggestPanelInput,
    ) -> BoxFuture<'a, Result<(Vec<PersonaProfile>, String), String>>;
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
