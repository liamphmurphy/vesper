//! Rust domain API services for WarRoom, Evals, and LocalModels.

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::transport::{ApiHttpTransport, ApiSessionConfig, ApiTransportClient, ApiTransportError};

const DEFAULT_TIMEOUT_SECS: f64 = 15.0;

fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        let is_unreserved =
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if is_unreserved {
            out.push(char::from(*byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn default_true() -> bool {
    true
}

fn default_one_f64() -> f64 {
    1.0
}

fn default_war_room_status() -> String {
    "draft".to_string()
}

fn default_war_room_decision_status() -> String {
    "open".to_string()
}

fn default_war_room_phase() -> String {
    "blind".to_string()
}

fn default_war_room_review_days() -> i64 {
    90
}

fn default_war_room_suggest_source() -> String {
    "heuristic".to_string()
}

fn default_eval_case_comparison_status() -> String {
    "unchanged".to_string()
}

fn default_local_model_kind() -> String {
    "ollama".to_string()
}

// ============================================================================
// WarRoom Types & Endpoints
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWarRoomPersonaProfile {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub ephemeral: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWarRoomEphemeralPersonaInput {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWarRoomTradeoffRow {
    #[serde(default)]
    pub option: String,
    #[serde(default)]
    pub upside: String,
    #[serde(default)]
    pub downside: String,
    #[serde(default)]
    pub reversible: bool,
    #[serde(default)]
    pub time_to_signal: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWarRoomDissentItem {
    #[serde(default)]
    pub persona_id: Option<String>,
    #[serde(default)]
    pub persona_name: String,
    #[serde(default)]
    pub persona_color: String,
    #[serde(default)]
    pub stance: String,
    #[serde(default)]
    pub confidence_pct: i64,
    #[serde(default)]
    pub objection: String,
    #[serde(default)]
    pub key_risk: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWarRoomSynthesis {
    #[serde(default)]
    pub recommended_bet: String,
    #[serde(default)]
    pub recommended_confidence_pct: i64,
    #[serde(default)]
    pub consensus_points: Vec<String>,
    #[serde(default)]
    pub tradeoff_matrix: Vec<ApiWarRoomTradeoffRow>,
    #[serde(default)]
    pub dissent_register: Vec<ApiWarRoomDissentItem>,
    #[serde(default)]
    pub suggested_kill_criteria: Vec<String>,
    #[serde(default)]
    pub summary_markdown: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWarRoomSession {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub space_id: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub context_summary: String,
    #[serde(default)]
    pub linked_paths: Vec<String>,
    #[serde(default)]
    pub repo_url: String,
    #[serde(default = "default_war_room_status")]
    pub status: String,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub persona_models: HashMap<String, String>,
    #[serde(default)]
    pub persona_ids: Vec<String>,
    #[serde(default)]
    pub personas: Vec<ApiWarRoomPersonaProfile>,
    #[serde(default)]
    pub synthesis: Option<ApiWarRoomSynthesis>,
    #[serde(default)]
    pub error_message: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWarRoomEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub persona_id: Option<String>,
    #[serde(default)]
    pub persona_name: String,
    #[serde(default)]
    pub persona_color: String,
    #[serde(default)]
    pub persona_role: String,
    #[serde(default = "default_war_room_phase")]
    pub phase: String,
    #[serde(default)]
    pub target_entry_id: Option<String>,
    #[serde(default)]
    pub target_persona: String,
    #[serde(default)]
    pub stance: String,
    #[serde(default)]
    pub confidence_pct: i64,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub body_markdown: String,
    #[serde(default)]
    pub assumptions: Vec<String>,
    #[serde(default)]
    pub risks: Vec<String>,
    #[serde(default)]
    pub model_used: String,
    #[serde(default)]
    pub latency_ms: i64,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWarRoomDecisionAlternative {
    #[serde(default)]
    pub option: String,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWarRoomDecisionEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub war_room_session_id: Option<String>,
    #[serde(default)]
    pub space_id: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub decision_summary: String,
    #[serde(default)]
    pub chosen_option: String,
    #[serde(default)]
    pub alternatives: Vec<ApiWarRoomDecisionAlternative>,
    #[serde(default)]
    pub confidence_pct: i64,
    #[serde(default)]
    pub kill_criteria: String,
    #[serde(default)]
    pub dissent_summary: String,
    #[serde(default)]
    pub knowledge_artifact_id: Option<String>,
    #[serde(default)]
    pub knowledge_path: String,
    #[serde(default)]
    pub reminder_id: Option<String>,
    #[serde(default = "default_war_room_review_days")]
    pub review_interval_days: i64,
    #[serde(default)]
    pub review_due_at: String,
    #[serde(default = "default_war_room_decision_status")]
    pub status: String,
    #[serde(default)]
    pub outcome: String,
    #[serde(default)]
    pub outcome_score: Option<f64>,
    #[serde(default)]
    pub outcome_notes: String,
    #[serde(default)]
    pub prescient_persona_ids: Vec<String>,
    #[serde(default)]
    pub reviewed_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWarRoomSessionDetail {
    pub session: ApiWarRoomSession,
    #[serde(default)]
    pub personas: Vec<ApiWarRoomPersonaProfile>,
    #[serde(default)]
    pub blind_entries: Vec<ApiWarRoomEntry>,
    #[serde(default)]
    pub red_team_entries: Vec<ApiWarRoomEntry>,
    #[serde(default)]
    pub linked_decisions: Vec<ApiWarRoomDecisionEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWarRoomSessionListResponse {
    #[serde(default)]
    pub sessions: Vec<ApiWarRoomSession>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWarRoomDecisionListResponse {
    #[serde(default)]
    pub decisions: Vec<ApiWarRoomDecisionEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWarRoomCalibrationBucket {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub min_pct: i64,
    #[serde(default)]
    pub max_pct: i64,
    #[serde(default)]
    pub count: i64,
    #[serde(default)]
    pub avg_confidence_pct: f64,
    #[serde(default)]
    pub actual_success_pct: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWarRoomPersonaPrescienceStat {
    #[serde(default)]
    pub persona_id: String,
    #[serde(default)]
    pub persona_name: String,
    #[serde(default)]
    pub persona_color: String,
    #[serde(default)]
    pub prescient_count: i64,
    #[serde(default)]
    pub participated_count: i64,
    #[serde(default)]
    pub prescience_rate: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWarRoomCalibrationStats {
    #[serde(default)]
    pub total_decisions: i64,
    #[serde(default)]
    pub reviewed_count: i64,
    #[serde(default)]
    pub due_count: i64,
    #[serde(default)]
    pub open_count: i64,
    #[serde(default)]
    pub avg_confidence_pct: f64,
    #[serde(default)]
    pub avg_outcome_rate: f64,
    #[serde(default)]
    pub brier_score: Option<f64>,
    #[serde(default)]
    pub calibration_grade: String,
    #[serde(default)]
    pub buckets: Vec<ApiWarRoomCalibrationBucket>,
    #[serde(default)]
    pub persona_prescience: Vec<ApiWarRoomPersonaPrescienceStat>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCreateWarRoomSessionRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    pub title: String,
    pub prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_paths: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persona_models: Option<HashMap<String, String>>,
    pub persona_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ephemeral_personas: Option<Vec<ApiWarRoomEphemeralPersonaInput>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_run: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRunWarRoomDeliberationRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCommitWarRoomDecisionRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub war_room_session_id: Option<String>,
    pub title: String,
    pub decision_summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chosen_option: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alternatives: Option<Vec<ApiWarRoomDecisionAlternative>>,
    pub confidence_pct: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kill_criteria: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dissent_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_interval_days: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRecordWarRoomOutcomeRequest {
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome_notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prescient_persona_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSuggestWarRoomPanelRequest {
    pub title: String,
    pub prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSuggestWarRoomPanelResponse {
    #[serde(default)]
    pub personas: Vec<ApiWarRoomPersonaProfile>,
    #[serde(default = "default_war_room_suggest_source")]
    pub source: String,
}

#[uniffi::export]
pub async fn api_war_room_list_sessions(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiWarRoomSessionListResponse, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .get_json("/api/v1/war-room/sessions", DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_war_room_create_session(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiCreateWarRoomSessionRequest,
) -> Result<ApiWarRoomSessionDetail, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .send_json(
            "POST",
            "/api/v1/war-room/sessions",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

#[uniffi::export]
pub async fn api_war_room_get_session(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiWarRoomSessionDetail, ApiTransportError> {
    let path = format!(
        "/api/v1/war-room/sessions/{}",
        percent_encode_component(&id)
    );
    ApiTransportClient::from_config(config, transport)
        .get_json(&path, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_war_room_delete_session(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let path = format!(
        "/api/v1/war-room/sessions/{}",
        percent_encode_component(&id)
    );
    ApiTransportClient::from_config(config, transport)
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_war_room_run_session(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    phase: Option<String>,
) -> Result<ApiWarRoomSessionDetail, ApiTransportError> {
    let path = format!(
        "/api/v1/war-room/sessions/{}/run",
        percent_encode_component(&id)
    );
    let body = ApiRunWarRoomDeliberationRequest { phase };
    ApiTransportClient::from_config(config, transport)
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_war_room_commit_decision(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    session_id: String,
    body: ApiCommitWarRoomDecisionRequest,
) -> Result<ApiWarRoomDecisionEntry, ApiTransportError> {
    let path = format!(
        "/api/v1/war-room/sessions/{}/commit",
        percent_encode_component(&session_id)
    );
    ApiTransportClient::from_config(config, transport)
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_war_room_list_decisions(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    status: Option<String>,
) -> Result<ApiWarRoomDecisionListResponse, ApiTransportError> {
    let trimmed = status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));
    let path = match trimmed {
        Some(s) => format!(
            "/api/v1/war-room/decisions?status={}",
            percent_encode_component(s)
        ),
        None => "/api/v1/war-room/decisions".to_string(),
    };
    ApiTransportClient::from_config(config, transport)
        .get_json(&path, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_war_room_create_standalone_decision(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiCommitWarRoomDecisionRequest,
) -> Result<ApiWarRoomDecisionEntry, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .send_json(
            "POST",
            "/api/v1/war-room/decisions",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

#[uniffi::export]
pub async fn api_war_room_list_due_decisions(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiWarRoomDecisionListResponse, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .get_json("/api/v1/war-room/decisions/due", DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_war_room_record_outcome(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    decision_id: String,
    body: ApiRecordWarRoomOutcomeRequest,
) -> Result<ApiWarRoomDecisionEntry, ApiTransportError> {
    let path = format!(
        "/api/v1/war-room/decisions/{}/outcome",
        percent_encode_component(&decision_id)
    );
    ApiTransportClient::from_config(config, transport)
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_war_room_get_calibration(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiWarRoomCalibrationStats, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .get_json("/api/v1/war-room/calibration", DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_war_room_suggest_panel(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiSuggestWarRoomPanelRequest,
) -> Result<ApiSuggestWarRoomPanelResponse, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .send_json(
            "POST",
            "/api/v1/war-room/suggest-panel",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

// ============================================================================
// Evals Types & Endpoints
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEvalAssertion {
    #[serde(default)]
    #[uniffi(default = "")]
    pub kind: String,
    #[serde(default)]
    #[uniffi(default = "")]
    pub value: String,
    #[serde(default)]
    #[uniffi(default = 0.0)]
    pub min: f64,
    #[serde(default)]
    #[uniffi(default = 0.0)]
    pub max: f64,
    #[serde(default)]
    #[uniffi(default = "")]
    pub path: String,
    #[serde(default)]
    #[uniffi(default = 0.0)]
    pub weight: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEvalAssertionResult {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub passed: bool,
    #[serde(default)]
    pub score: f64,
    #[serde(default)]
    pub detail: String,
    #[serde(default = "default_one_f64")]
    pub weight: f64,
    #[serde(default)]
    pub skipped: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEvalCase {
    #[serde(default)]
    #[uniffi(default = "")]
    pub id: String,
    #[serde(default)]
    #[uniffi(default = "")]
    pub name: String,
    #[serde(default)]
    #[uniffi(default = "")]
    pub prompt: String,
    #[serde(default)]
    #[uniffi(default = "")]
    pub system_prompt: String,
    #[serde(default)]
    #[uniffi(default = None)]
    pub source_chat_id: Option<String>,
    #[serde(default)]
    #[uniffi(default = 0)]
    pub source_message_seq: i64,
    #[serde(default)]
    #[uniffi(default = "")]
    pub expected_output: String,
    #[serde(default)]
    #[uniffi(default = [])]
    pub assertions: Vec<ApiEvalAssertion>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEvalSuite {
    pub id: String,
    #[serde(default)]
    #[uniffi(default = "")]
    pub workspace_id: String,
    #[serde(default)]
    #[uniffi(default = "")]
    pub user_id: String,
    #[serde(default)]
    #[uniffi(default = "")]
    pub name: String,
    #[serde(default)]
    #[uniffi(default = "")]
    pub description: String,
    #[serde(default)]
    #[uniffi(default = [])]
    pub cases: Vec<ApiEvalCase>,
    #[serde(default)]
    #[uniffi(default = "")]
    pub created_at: String,
    #[serde(default)]
    #[uniffi(default = "")]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEvalSuitesResponse {
    #[serde(default)]
    pub suites: Vec<ApiEvalSuite>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEvalCaptureChatResponse {
    pub suite: ApiEvalSuite,
    #[serde(rename = "case")]
    pub eval_case: ApiEvalCase,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEvalRunSummary {
    #[serde(default)]
    pub total_cases: i64,
    #[serde(default)]
    pub passed_cases: i64,
    #[serde(default)]
    pub failed_cases: i64,
    #[serde(default)]
    pub pass_rate: f64,
    #[serde(default)]
    pub avg_score: f64,
    #[serde(default)]
    pub avg_latency_ms: f64,
    #[serde(default)]
    pub total_latency_ms: i64,
    #[serde(default)]
    pub total_input_tokens: i64,
    #[serde(default)]
    pub total_output_tokens: i64,
    #[serde(default)]
    pub total_cache_read_tokens: i64,
    #[serde(default)]
    pub total_tokens: i64,
    #[serde(default)]
    pub cache_hit_rate: f64,
    #[serde(default)]
    pub total_est_cost_usd: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEvalRun {
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub suite_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub harness: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub effort: String,
    #[serde(default)]
    pub persona_id: Option<String>,
    #[serde(default)]
    pub code_mode: Option<bool>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub summary: ApiEvalRunSummary,
    #[serde(default)]
    pub error_text: String,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEvalRunsResponse {
    #[serde(default)]
    pub runs: Vec<ApiEvalRun>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEvalCaseResult {
    pub id: String,
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub case_id: String,
    #[serde(default)]
    pub case_name: String,
    #[serde(default)]
    pub output_text: String,
    #[serde(default)]
    pub passed: bool,
    #[serde(default)]
    pub score: f64,
    #[serde(default)]
    pub assertion_results: Vec<ApiEvalAssertionResult>,
    #[serde(default)]
    pub latency_ms: i64,
    #[serde(default)]
    pub input_tokens: i64,
    #[serde(default)]
    pub output_tokens: i64,
    #[serde(default)]
    pub cache_read_tokens: i64,
    #[serde(default)]
    pub est_cost_usd: f64,
    #[serde(default)]
    pub error_text: String,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEvalRunDetail {
    pub run: ApiEvalRun,
    #[serde(default)]
    pub case_results: Vec<ApiEvalCaseResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEvalCaseComparison {
    #[serde(default)]
    pub case_id: String,
    #[serde(default)]
    pub case_name: String,
    #[serde(default = "default_eval_case_comparison_status")]
    pub status: String,
    #[serde(default)]
    pub baseline_passed: Option<bool>,
    #[serde(default)]
    pub candidate_passed: Option<bool>,
    #[serde(default)]
    pub baseline_score: f64,
    #[serde(default)]
    pub candidate_score: f64,
    #[serde(default)]
    pub score_delta: f64,
    #[serde(default)]
    pub latency_delta_ms: i64,
    #[serde(default)]
    pub tokens_delta: i64,
    #[serde(default)]
    pub est_cost_delta_usd: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEvalRunComparison {
    pub baseline_run: ApiEvalRun,
    pub candidate_run: ApiEvalRun,
    #[serde(default)]
    pub baseline_summary: ApiEvalRunSummary,
    #[serde(default)]
    pub candidate_summary: ApiEvalRunSummary,
    #[serde(default)]
    pub pass_rate_delta: f64,
    #[serde(default)]
    pub avg_score_delta: f64,
    #[serde(default)]
    pub avg_latency_ms_delta: f64,
    #[serde(default)]
    pub total_tokens_delta: i64,
    #[serde(default)]
    pub cache_hit_rate_delta: f64,
    #[serde(default)]
    pub est_cost_usd_delta: f64,
    #[serde(default)]
    pub regressed_count: i64,
    #[serde(default)]
    pub improved_count: i64,
    #[serde(default)]
    pub unchanged_count: i64,
    #[serde(default)]
    pub new_case_count: i64,
    #[serde(default)]
    pub removed_case_count: i64,
    #[serde(default)]
    pub cases: Vec<ApiEvalCaseComparison>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCreateEvalSuiteBody {
    pub name: String,
    pub description: String,
    pub cases: Vec<ApiEvalCase>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiUpdateEvalSuiteBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cases: Option<Vec<ApiEvalCase>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCaptureEvalChatBody {
    pub chat_id: String,
    pub message_seq: i64,
    pub name: String,
    pub assertions: Vec<ApiEvalAssertion>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiExecuteEvalRunBody {
    pub label: String,
    pub harness: String,
    pub model: String,
    pub effort: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persona_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_mode: Option<bool>,
}

#[uniffi::export]
pub async fn api_evals_list_suites(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiEvalSuitesResponse, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .get_json("/api/v1/evals/suites", DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_evals_create_suite(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiCreateEvalSuiteBody,
) -> Result<ApiEvalSuite, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .send_json(
            "POST",
            "/api/v1/evals/suites",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

#[uniffi::export]
pub async fn api_evals_get_suite(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiEvalSuite, ApiTransportError> {
    let path = format!("/api/v1/evals/suites/{}", percent_encode_component(&id));
    ApiTransportClient::from_config(config, transport)
        .get_json(&path, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_evals_update_suite(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiUpdateEvalSuiteBody,
) -> Result<ApiEvalSuite, ApiTransportError> {
    let path = format!("/api/v1/evals/suites/{}", percent_encode_component(&id));
    ApiTransportClient::from_config(config, transport)
        .send_json("PATCH", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_evals_delete_suite(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let path = format!("/api/v1/evals/suites/{}", percent_encode_component(&id));
    ApiTransportClient::from_config(config, transport)
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_evals_capture_from_chat(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    suite_id: String,
    body: ApiCaptureEvalChatBody,
) -> Result<ApiEvalCaptureChatResponse, ApiTransportError> {
    let path = format!(
        "/api/v1/evals/suites/{}/capture-chat",
        percent_encode_component(&suite_id)
    );
    ApiTransportClient::from_config(config, transport)
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_evals_list_runs(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    suite_id: String,
) -> Result<ApiEvalRunsResponse, ApiTransportError> {
    let path = format!(
        "/api/v1/evals/suites/{}/runs",
        percent_encode_component(&suite_id)
    );
    ApiTransportClient::from_config(config, transport)
        .get_json(&path, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_evals_execute_run(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    suite_id: String,
    body: ApiExecuteEvalRunBody,
    timeout_secs: f64,
) -> Result<ApiEvalRunDetail, ApiTransportError> {
    let path = format!(
        "/api/v1/evals/suites/{}/runs",
        percent_encode_component(&suite_id)
    );
    ApiTransportClient::from_config(config, transport)
        .send_json("POST", &path, Some(&body), timeout_secs)
        .await
}

#[uniffi::export]
pub async fn api_evals_get_run(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    run_id: String,
) -> Result<ApiEvalRunDetail, ApiTransportError> {
    let path = format!("/api/v1/evals/runs/{}", percent_encode_component(&run_id));
    ApiTransportClient::from_config(config, transport)
        .get_json(&path, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_evals_delete_run(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    run_id: String,
) -> Result<(), ApiTransportError> {
    let path = format!("/api/v1/evals/runs/{}", percent_encode_component(&run_id));
    ApiTransportClient::from_config(config, transport)
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_evals_compare_runs(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    baseline_id: String,
    candidate_id: String,
) -> Result<ApiEvalRunComparison, ApiTransportError> {
    let path = format!(
        "/api/v1/evals/compare?baseline={}&candidate={}",
        percent_encode_component(&baseline_id),
        percent_encode_component(&candidate_id)
    );
    ApiTransportClient::from_config(config, transport)
        .get_json(&path, DEFAULT_TIMEOUT_SECS)
        .await
}

// ============================================================================
// LocalModels Types & Endpoints
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiDiscoveredLocalModel {
    pub id: String,
    #[serde(default)]
    pub owned_by: String,
    #[serde(default)]
    pub context_window: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiLocalModelProvider {
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_local_model_kind")]
    pub kind: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub has_api_key: bool,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub fast_model: String,
    #[serde(default)]
    pub deep_model: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub auto_fallback: bool,
    #[serde(default)]
    pub background_tasks_local: bool,
    #[serde(default)]
    pub discovered_models: Vec<ApiDiscoveredLocalModel>,
    #[serde(default)]
    pub last_checked_at: Option<String>,
    #[serde(default)]
    pub last_status: String,
    #[serde(default)]
    pub last_error: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCatalogLocalModel {
    #[serde(default)]
    pub provider_id: String,
    #[serde(default)]
    pub provider_name: String,
    #[serde(default)]
    pub provider_kind: String,
    #[serde(default)]
    pub model_id: String,
    #[serde(default)]
    pub owned_by: String,
    #[serde(default)]
    pub context_window: i64,
    #[serde(default)]
    pub tiers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiLocalModelProviderResponse {
    pub provider: ApiLocalModelProvider,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiLocalModelsProvidersResponse {
    #[serde(default)]
    pub providers: Vec<ApiLocalModelProvider>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiLocalModelsStatusResponse {
    #[serde(default)]
    pub providers: Vec<ApiLocalModelProvider>,
    #[serde(default)]
    pub models: Vec<ApiCatalogLocalModel>,
    #[serde(default)]
    pub auto_fallback: bool,
    #[serde(default)]
    pub background_tasks_local: bool,
    #[serde(default)]
    pub has_healthy_provider: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiLocalOnlyToggleResponse {
    pub id: String,
    #[serde(default)]
    pub local_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiLocalPrivacyLockItem {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub local_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiLocalPrivacyLocksResponse {
    #[serde(default)]
    pub spaces: Vec<ApiLocalPrivacyLockItem>,
    #[serde(default)]
    pub personas: Vec<ApiLocalPrivacyLockItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCreateLocalModelProviderBody {
    pub name: String,
    pub kind: String,
    pub base_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    pub default_model: String,
    pub fast_model: String,
    pub deep_model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_fallback: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_tasks_local: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPatchLocalModelProviderBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fast_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deep_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_fallback: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_tasks_local: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SetLocalOnlyBody {
    local_only: bool,
}

#[uniffi::export]
pub async fn api_local_models_list_providers(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiLocalModelsProvidersResponse, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .get_json("/api/v1/local-models/providers", DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_local_models_create_provider(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiCreateLocalModelProviderBody,
) -> Result<ApiLocalModelProviderResponse, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .send_json(
            "POST",
            "/api/v1/local-models/providers",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

#[uniffi::export]
pub async fn api_local_models_patch_provider(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiPatchLocalModelProviderBody,
) -> Result<ApiLocalModelProviderResponse, ApiTransportError> {
    let path = format!(
        "/api/v1/local-models/providers/{}",
        percent_encode_component(&id)
    );
    ApiTransportClient::from_config(config, transport)
        .send_json("PATCH", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_local_models_delete_provider(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let path = format!(
        "/api/v1/local-models/providers/{}",
        percent_encode_component(&id)
    );
    ApiTransportClient::from_config(config, transport)
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_local_models_probe_provider(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiLocalModelProviderResponse, ApiTransportError> {
    let path = format!(
        "/api/v1/local-models/providers/{}/probe",
        percent_encode_component(&id)
    );
    ApiTransportClient::from_config(config, transport)
        .send_json::<(), _>("POST", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_local_models_get_status(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiLocalModelsStatusResponse, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .get_json("/api/v1/local-models/status", DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_local_models_set_space_local_only(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    space_id: String,
    local_only: bool,
) -> Result<ApiLocalOnlyToggleResponse, ApiTransportError> {
    let path = format!(
        "/api/v1/spaces/{}/local-only",
        percent_encode_component(&space_id)
    );
    let body = SetLocalOnlyBody { local_only };
    ApiTransportClient::from_config(config, transport)
        .send_json("PUT", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_local_models_set_persona_local_only(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    persona_id: String,
    local_only: bool,
) -> Result<ApiLocalOnlyToggleResponse, ApiTransportError> {
    let path = format!(
        "/api/v1/personas/{}/local-only",
        percent_encode_component(&persona_id)
    );
    let body = SetLocalOnlyBody { local_only };
    ApiTransportClient::from_config(config, transport)
        .send_json("PUT", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_local_models_set_chat_local_only(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    chat_id: String,
    local_only: bool,
) -> Result<ApiLocalOnlyToggleResponse, ApiTransportError> {
    let path = format!(
        "/api/v1/chats/{}/local-only",
        percent_encode_component(&chat_id)
    );
    let body = SetLocalOnlyBody { local_only };
    ApiTransportClient::from_config(config, transport)
        .send_json("PUT", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_local_models_get_privacy_locks(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiLocalPrivacyLocksResponse, ApiTransportError> {
    ApiTransportClient::from_config(config, transport)
        .get_json("/api/v1/local-models/privacy-locks", DEFAULT_TIMEOUT_SECS)
        .await
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eval_run_decodes_code_mode() {
        let run: ApiEvalRun = serde_json::from_str(
            r#"{"id":"run-1","suite_id":"suite-1","label":"ab-on","harness":"antigravity",
            "model":"gemini-2.5-pro","effort":"high","persona_id":"persona-1","code_mode":true,
            "status":"completed","summary":{"total_cases":5,"passed_cases":5,"failed_cases":0,
            "pass_rate":1.0,"avg_score":1.0,"avg_latency_ms":1200,"total_latency_ms":6000,
            "total_input_tokens":500,"total_output_tokens":250,"total_cache_read_tokens":1500,
            "total_tokens":750,"cache_hit_rate":0.75,"total_est_cost_usd":0.012},
            "created_at":"2026-12-11T00:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(run.id, "run-1");
        assert_eq!(run.harness, "antigravity");
        assert_eq!(run.persona_id.as_deref(), Some("persona-1"));
        assert_eq!(run.code_mode, Some(true));
    }

    use crate::client::ApiAuthMethod;
    use crate::transport::{ApiHttpRequest, ApiHttpResponse};
    use std::future::Future;
    use std::sync::Mutex;

    struct FakeTransport {
        last_request: Mutex<Option<ApiHttpRequest>>,
        response: ApiHttpResponse,
    }

    impl FakeTransport {
        fn ok_json(body: &str) -> Arc<Self> {
            Arc::new(Self {
                last_request: Mutex::new(None),
                response: ApiHttpResponse {
                    status_code: 200,
                    body: body.as_bytes().to_vec(),
                },
            })
        }

        fn no_content() -> Arc<Self> {
            Arc::new(Self {
                last_request: Mutex::new(None),
                response: ApiHttpResponse {
                    status_code: 204,
                    body: Vec::new(),
                },
            })
        }

        fn last_request(&self) -> ApiHttpRequest {
            self.last_request
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .expect("expected captured request")
        }
    }

    #[async_trait::async_trait]
    impl ApiHttpTransport for FakeTransport {
        async fn execute(
            &self,
            request: ApiHttpRequest,
        ) -> Result<ApiHttpResponse, ApiTransportError> {
            *self.last_request.lock().unwrap_or_else(|e| e.into_inner()) = Some(request);
            Ok(self.response.clone())
        }
    }

    fn test_config() -> ApiSessionConfig {
        ApiSessionConfig {
            base_url: "http://127.0.0.1:8080".to_string(),
            auth: Some(ApiAuthMethod::Bearer {
                token: "tok-test".to_string(),
            }),
        }
    }

    fn block_on_ready<F: Future>(fut: F) -> F::Output {
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let mut pinned = Box::pin(fut);
        match pinned.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(out) => out,
            std::task::Poll::Pending => panic!("expected immediate completion"),
        }
    }

    #[test]
    fn war_room_list_sessions_and_decisions_status_query() {
        let fake = FakeTransport::ok_json(r#"{"sessions":[{"id":"wr-1","title":"Launch?"}]}"#);
        let res = block_on_ready(api_war_room_list_sessions(test_config(), fake.clone()))
            .expect("list sessions");
        assert_eq!(res.sessions.len(), 1);
        assert_eq!(res.sessions[0].id, "wr-1");
        assert_eq!(
            fake.last_request().url,
            "http://127.0.0.1:8080/api/v1/war-room/sessions"
        );

        let fake_dec = FakeTransport::ok_json(r#"{"decisions":[]}"#);
        let _ = block_on_ready(api_war_room_list_decisions(
            test_config(),
            fake_dec.clone(),
            Some("open".to_string()),
        ))
        .expect("list decisions");
        assert_eq!(
            fake_dec.last_request().url,
            "http://127.0.0.1:8080/api/v1/war-room/decisions?status=open"
        );

        let fake_all = FakeTransport::ok_json(r#"{"decisions":[]}"#);
        let _ = block_on_ready(api_war_room_list_decisions(
            test_config(),
            fake_all.clone(),
            Some("all".to_string()),
        ))
        .expect("list all decisions");
        assert_eq!(
            fake_all.last_request().url,
            "http://127.0.0.1:8080/api/v1/war-room/decisions"
        );
    }

    #[test]
    fn war_room_run_and_delete_session() {
        let fake = FakeTransport::ok_json(r#"{"session":{"id":"wr-1","title":"T"}}"#);
        let detail = block_on_ready(api_war_room_run_session(
            test_config(),
            fake.clone(),
            "wr/1".to_string(),
            Some("red_team".to_string()),
        ))
        .expect("run session");
        assert_eq!(detail.session.id, "wr-1");
        let req = fake.last_request();
        assert_eq!(req.method, "POST");
        assert_eq!(
            req.url,
            "http://127.0.0.1:8080/api/v1/war-room/sessions/wr%2F1/run"
        );
        let body: serde_json::Value =
            serde_json::from_slice(&req.body.expect("body")).expect("json");
        assert_eq!(body["phase"], "red_team");

        let fake_del = FakeTransport::no_content();
        block_on_ready(api_war_room_delete_session(
            test_config(),
            fake_del.clone(),
            "wr-1".to_string(),
        ))
        .expect("delete session");
        assert_eq!(fake_del.last_request().method, "DELETE");
    }

    #[test]
    fn evals_execute_run_and_compare_runs() {
        let fake = FakeTransport::ok_json(
            r#"{"run":{"id":"run-1","suite_id":"s-1","harness":"codex"},"case_results":[]}"#,
        );
        let detail = block_on_ready(api_evals_execute_run(
            test_config(),
            fake.clone(),
            "s-1".to_string(),
            ApiExecuteEvalRunBody {
                label: "nightly".to_string(),
                harness: "codex".to_string(),
                model: "gpt-5".to_string(),
                effort: "high".to_string(),
                persona_id: Some("p-1".to_string()),
                code_mode: Some(true),
            },
            300.0,
        ))
        .expect("execute run");
        assert_eq!(detail.run.id, "run-1");
        let req = fake.last_request();
        assert_eq!(req.method, "POST");
        assert_eq!(req.timeout_secs, 300.0);
        assert_eq!(
            req.url,
            "http://127.0.0.1:8080/api/v1/evals/suites/s-1/runs"
        );
        let body: serde_json::Value =
            serde_json::from_slice(&req.body.expect("body")).expect("json");
        assert_eq!(body["persona_id"], "p-1");
        assert_eq!(body["code_mode"], true);

        let fake_cmp = FakeTransport::ok_json(
            r#"{"baseline_run":{"id":"r1"},"candidate_run":{"id":"r2"},"pass_rate_delta":0.1}"#,
        );
        let cmp = block_on_ready(api_evals_compare_runs(
            test_config(),
            fake_cmp.clone(),
            "r1".to_string(),
            "r2".to_string(),
        ))
        .expect("compare runs");
        assert_eq!(cmp.baseline_run.id, "r1");
        assert_eq!(
            fake_cmp.last_request().url,
            "http://127.0.0.1:8080/api/v1/evals/compare?baseline=r1&candidate=r2"
        );
    }

    #[test]
    fn local_models_status_probe_and_privacy_toggle() {
        let fake_status = FakeTransport::ok_json(
            r#"{"providers":[],"models":[],"auto_fallback":true,"background_tasks_local":false,"has_healthy_provider":true}"#,
        );
        let status = block_on_ready(api_local_models_get_status(
            test_config(),
            fake_status.clone(),
        ))
        .expect("get status");
        assert!(status.auto_fallback);
        assert!(status.has_healthy_provider);

        let fake_probe = FakeTransport::ok_json(r#"{"provider":{"id":"prov-1","name":"Ollama"}}"#);
        let probed = block_on_ready(api_local_models_probe_provider(
            test_config(),
            fake_probe.clone(),
            "prov-1".to_string(),
        ))
        .expect("probe provider");
        assert_eq!(probed.provider.id, "prov-1");
        assert_eq!(fake_probe.last_request().method, "POST");
        assert_eq!(
            fake_probe.last_request().url,
            "http://127.0.0.1:8080/api/v1/local-models/providers/prov-1/probe"
        );

        let fake_toggle = FakeTransport::ok_json(r#"{"id":"sp-1","local_only":true}"#);
        let toggled = block_on_ready(api_local_models_set_space_local_only(
            test_config(),
            fake_toggle.clone(),
            "sp-1".to_string(),
            true,
        ))
        .expect("set space local only");
        assert!(toggled.local_only);
        assert_eq!(fake_toggle.last_request().method, "PUT");
        assert_eq!(
            fake_toggle.last_request().url,
            "http://127.0.0.1:8080/api/v1/spaces/sp-1/local-only"
        );
    }
}
