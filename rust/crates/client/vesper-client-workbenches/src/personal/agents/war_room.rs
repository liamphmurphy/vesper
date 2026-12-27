//! Blind War Room portable logic (`WarRoomLogic.swift`, `WarRoomAPI.swift`).

use serde::{Deserialize, Serialize};
use vesper_client_api::generated::domain_schemas::WarRoomSession;

use super::util::{capitalize_words, non_empty_trimmed, percent_encode_path_segment};

pub const MIN_PERSONAS: i64 = 2;
pub const MAX_PERSONAS: i64 = 6;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PhaseMeta {
    pub step_number: i64,
    pub short_label: String,
    pub numbered_label: String,
    pub subtitle: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StatusInfo {
    pub is_running: bool,
    pub label: String,
    pub tone: String,
    pub pill_tone: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ParsedModelSpec {
    pub harness: String,
    pub model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChatModelItem {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChatHarnessGroup {
    pub harness: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub models: Vec<ChatModelItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SessionSearchItem {
    pub index: usize,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub persona_names: Vec<String>,
}

pub fn phase_meta(phase: &str) -> PhaseMeta {
    let (step, short, subtitle) = match phase {
        "red_team" => (
            2,
            "Red-Team Cross-Exam",
            "Adversarial pre-mortem attacking each sibling's weakest assumptions.",
        ),
        "synthesis" => (
            3,
            "Synthesis",
            "Recommended bet, trade-off matrix, dissent register, and kill criteria.",
        ),
        _ => (
            1,
            "Blind Position Papers",
            "Isolated papers written with zero sibling context to prevent groupthink.",
        ),
    };
    PhaseMeta {
        step_number: step,
        short_label: short.to_string(),
        numbered_label: format!("{step}. {short}"),
        subtitle: subtitle.to_string(),
    }
}

pub fn status_info(status: &str) -> StatusInfo {
    let is_running = matches!(
        status,
        "queued" | "blind_running" | "red_team_running" | "synthesizing"
    );
    let label = match status {
        "draft" => "Draft".to_string(),
        "queued" => "Queued".to_string(),
        "blind_running" => "Running Blind".to_string(),
        "red_team_running" => "Red-Teaming".to_string(),
        "synthesizing" => "Synthesizing".to_string(),
        "ready" => "Ready".to_string(),
        "failed" => "Failed".to_string(),
        "" => "Draft".to_string(),
        other => capitalize_words(&other.replace('_', " ")),
    };
    let tone = match status {
        "ready" => "accent",
        "queued" | "blind_running" | "red_team_running" | "synthesizing" => "blocked",
        "failed" => "danger",
        _ => "neutral",
    };
    let pill_tone = match status {
        "ready" => "review",
        "queued" | "blind_running" | "red_team_running" | "synthesizing" => "human",
        "failed" => "blocked",
        _ => "neutral",
    };
    StatusInfo {
        is_running,
        label,
        tone: tone.to_string(),
        pill_tone: pill_tone.to_string(),
    }
}

pub fn format_model_spec(harness: &str, model: &str) -> String {
    let h = harness.trim().to_lowercase();
    let m = model.trim();
    if h.is_empty() || m.is_empty() {
        return String::new();
    }
    let prefix = format!("{h}:");
    if m.to_lowercase().starts_with(&prefix) {
        return m.to_string();
    }
    format!("{h}:{m}")
}

pub fn parse_model_spec(spec: &str) -> Option<ParsedModelSpec> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (h, m) = trimmed.split_once(':')?;
    let harness = h.to_lowercase();
    let model = m.trim().to_string();
    if harness.is_empty() || model.is_empty() {
        return None;
    }
    Some(ParsedModelSpec { harness, model })
}

pub fn default_model_spec(groups: &[ChatHarnessGroup]) -> Option<String> {
    for group in groups {
        if !group.available || group.models.is_empty() {
            continue;
        }
        if let Some(def) = group.models.iter().find(|m| m.is_default) {
            return Some(format_model_spec(&group.harness, &def.id));
        }
        if let Some(first) = group.models.first() {
            return Some(format_model_spec(&group.harness, &first.id));
        }
    }
    None
}

pub fn model_display_label(spec: &str, groups: &[ChatHarnessGroup], default_label: &str) -> String {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return default_label.to_string();
    }
    let Some(parsed) = parse_model_spec(trimmed) else {
        return trimmed.to_string();
    };
    if let Some(group) = groups.iter().find(|g| g.harness == parsed.harness) {
        let model_name = group
            .models
            .iter()
            .find(|m| m.id == parsed.model)
            .map(|m| m.label.as_str())
            .unwrap_or(parsed.model.as_str());
        return format!("{} \u{00B7} {model_name}", group.label);
    }
    format!("{} \u{00B7} {}", parsed.harness, parsed.model)
}

pub fn default_phase(has_synthesis: bool, has_red_team: bool) -> &'static str {
    if has_synthesis {
        "synthesis"
    } else if has_red_team {
        "red_team"
    } else {
        "blind"
    }
}

pub fn confidence_adjustment_text(
    blind_confidence: Option<i64>,
    red_team_confidence: i64,
) -> Option<String> {
    let blind = blind_confidence?;
    let delta = red_team_confidence - blind;
    if delta == 0 {
        Some("0% shift".to_string())
    } else if delta > 0 {
        Some(format!("+{delta}% shift"))
    } else {
        Some(format!("{delta}% shift"))
    }
}

pub fn filter_session_indices(sessions: &[SessionSearchItem], query: &str) -> Vec<usize> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return sessions.iter().map(|s| s.index).collect();
    }
    sessions
        .iter()
        .filter(|s| {
            s.title.to_lowercase().contains(&needle)
                || s.prompt.to_lowercase().contains(&needle)
                || s.status.to_lowercase().contains(&needle)
                || s.persona_names
                    .iter()
                    .any(|n| n.to_lowercase().contains(&needle))
        })
        .map(|s| s.index)
        .collect()
}

pub fn api_route_path(route: &str, id: Option<&str>) -> Result<String, String> {
    let escaped = percent_encode_path_segment(id.unwrap_or_default());
    match route {
        "sessions" => Ok("/war-room/sessions".to_string()),
        "session" => Ok(format!("/war-room/sessions/{escaped}")),
        "run_session" => Ok(format!("/war-room/sessions/{escaped}/run")),
        "suggest_panel" => Ok("/war-room/suggest-panel".to_string()),
        other => Err(format!("unknown war_room route: {other}")),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ValueReq {
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FormatModelSpecReq {
    harness: String,
    model: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DefaultModelSpecReq {
    groups: Vec<ChatHarnessGroup>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelDisplayLabelReq {
    spec: String,
    groups: Vec<ChatHarnessGroup>,
    default_label: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DefaultPhaseReq {
    has_synthesis: bool,
    has_red_team: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfidenceAdjustReq {
    blind_confidence: Option<i64>,
    red_team_confidence: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilterSessionsReq {
    sessions: Vec<SessionSearchItem>,
    query: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RouteReq {
    route: String,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NormalizeStatusReq {
    status: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PeWrPhase {
    Blind,
    RedTeam,
    Synthesis,
}

impl PeWrPhase {
    const ALL: [Self; 3] = [Self::Blind, Self::RedTeam, Self::Synthesis];

    fn as_str(self) -> &'static str {
        match self {
            Self::Blind => "blind",
            Self::RedTeam => "red_team",
            Self::Synthesis => "synthesis",
        }
    }
}

#[uniffi::export]
impl PeWrPhase {
    /// The phase as the War Room API and the stepper's nav IDs spell it.
    pub fn wire_name(&self) -> String {
        self.as_str().to_string()
    }
}

#[uniffi::export]
pub fn pe_wr_phase_from_wire(raw: String) -> Option<PeWrPhase> {
    PeWrPhase::ALL.into_iter().find(|p| p.as_str() == raw)
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeWrPhaseMeta {
    pub step_number: i64,
    pub short_label: String,
    pub numbered_label: String,
    pub subtitle: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeWrStatusInfo {
    pub is_running: bool,
    pub label: String,
    pub tone: String,
    pub pill_tone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeWrChatModelItem {
    pub id: String,
    pub label: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeWrChatHarnessGroup {
    pub harness: String,
    pub label: String,
    pub available: bool,
    pub models: Vec<PeWrChatModelItem>,
}

impl From<PeWrChatHarnessGroup> for ChatHarnessGroup {
    fn from(g: PeWrChatHarnessGroup) -> Self {
        Self {
            harness: g.harness,
            label: g.label,
            available: g.available,
            models: g
                .models
                .into_iter()
                .map(|m| ChatModelItem {
                    id: m.id,
                    label: m.label,
                    is_default: m.is_default,
                })
                .collect(),
        }
    }
}

#[uniffi::export]
pub fn pe_wr_phase_meta(phase: PeWrPhase) -> PeWrPhaseMeta {
    let m = phase_meta(phase.as_str());
    PeWrPhaseMeta {
        step_number: m.step_number,
        short_label: m.short_label,
        numbered_label: m.numbered_label,
        subtitle: m.subtitle,
    }
}

#[uniffi::export]
pub fn pe_wr_status_info(status: String) -> PeWrStatusInfo {
    let s = status_info(&status);
    PeWrStatusInfo {
        is_running: s.is_running,
        label: s.label,
        tone: s.tone,
        pill_tone: s.pill_tone,
    }
}

#[uniffi::export]
pub fn pe_wr_model_display_label(
    spec: String,
    groups: Vec<PeWrChatHarnessGroup>,
    default_label: String,
) -> String {
    let gs: Vec<ChatHarnessGroup> = groups.into_iter().map(Into::into).collect();
    model_display_label(&spec, &gs, &default_label)
}

/// Sessions whose title, prompt, status or persona names contain `query`.
#[uniffi::export]
pub fn pe_wr_filter_sessions(sessions: Vec<WarRoomSession>, query: String) -> Vec<WarRoomSession> {
    let items: Vec<SessionSearchItem> = sessions
        .iter()
        .enumerate()
        .map(|(index, s)| SessionSearchItem {
            index,
            title: s.title.clone(),
            prompt: s.prompt.clone(),
            status: s.status.clone(),
            persona_names: s.personas.iter().map(|p| p.name.clone()).collect(),
        })
        .collect();
    let keep = filter_session_indices(&items, &query);
    pick_indices(sessions, keep)
}

/// Moves the records at `indices` out of `records`, in `indices` order.
fn pick_indices<T>(records: Vec<T>, indices: Vec<usize>) -> Vec<T> {
    let mut slots: Vec<Option<T>> = records.into_iter().map(Some).collect();
    indices
        .into_iter()
        .filter_map(|i| slots.get_mut(i).and_then(Option::take))
        .collect()
}

#[uniffi::export]
pub fn pe_wr_api_route_path(route: String, id: Option<String>) -> Option<String> {
    api_route_path(&route, id.as_deref()).ok()
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "war_room.phase_meta" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&phase_meta(&req.value)).map_err(|e| e.to_string())
        }
        "war_room.status_info" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&status_info(&req.value)).map_err(|e| e.to_string())
        }
        "war_room.format_model_spec" => {
            let req: FormatModelSpecReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "spec": format_model_spec(&req.harness, &req.model)
            }))
            .map_err(|e| e.to_string())
        }
        "war_room.parse_model_spec" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "parsed": parse_model_spec(&req.value)
            }))
            .map_err(|e| e.to_string())
        }
        "war_room.default_model_spec" => {
            let req: DefaultModelSpecReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "spec": default_model_spec(&req.groups)
            }))
            .map_err(|e| e.to_string())
        }
        "war_room.model_display_label" => {
            let req: ModelDisplayLabelReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "label": model_display_label(&req.spec, &req.groups, &req.default_label)
            }))
            .map_err(|e| e.to_string())
        }
        "war_room.default_phase" => {
            let req: DefaultPhaseReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "phase": default_phase(req.has_synthesis, req.has_red_team)
            }))
            .map_err(|e| e.to_string())
        }
        "war_room.confidence_adjustment" => {
            let req: ConfidenceAdjustReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "text": confidence_adjustment_text(req.blind_confidence, req.red_team_confidence)
            }))
            .map_err(|e| e.to_string())
        }
        "war_room.filter_sessions" => {
            let req: FilterSessionsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "indices": filter_session_indices(&req.sessions, &req.query)
            }))
            .map_err(|e| e.to_string())
        }
        "war_room.route_path" => {
            let req: RouteReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let path = api_route_path(&req.route, req.id.as_deref())?;
            serde_json::to_string(&serde_json::json!({ "path": path })).map_err(|e| e.to_string())
        }
        "war_room.normalize_status_query" => {
            let req: NormalizeStatusReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "status": non_empty_trimmed(req.status.as_deref())
            }))
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown war_room op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_and_model_specs_match_swift_behavior() {
        let q = status_info("queued");
        assert!(q.is_running);
        assert_eq!(q.label, "Queued");
        assert_eq!(q.tone, "blocked");
        assert_eq!(q.pill_tone, "human");
        assert_eq!(status_info("custom_phase").label, "Custom Phase");
        assert_eq!(status_info("").label, "Draft");

        assert_eq!(
            format_model_spec("claude_code", "claude-sonnet-4-6"),
            "claude_code:claude-sonnet-4-6"
        );
        assert_eq!(format_model_spec("local", "local:qwen"), "local:qwen");
        assert_eq!(format_model_spec("", "gpt-5.4"), "");

        let parsed = parse_model_spec("codex:gpt-5.4").unwrap();
        assert_eq!(parsed.harness, "codex");
        assert_eq!(parsed.model, "gpt-5.4");
        assert!(parse_model_spec("").is_none());
        assert!(parse_model_spec("no-colon").is_none());

        let groups = vec![
            ChatHarnessGroup {
                harness: "claude_code".to_string(),
                label: "Claude Code".to_string(),
                available: false,
                models: vec![ChatModelItem {
                    id: "claude-sonnet-4-6".to_string(),
                    label: "Sonnet 4.6".to_string(),
                    is_default: true,
                }],
            },
            ChatHarnessGroup {
                harness: "codex".to_string(),
                label: "Codex".to_string(),
                available: true,
                models: vec![
                    ChatModelItem {
                        id: "gpt-5.4-mini".to_string(),
                        label: "GPT-5.4 Mini".to_string(),
                        is_default: false,
                    },
                    ChatModelItem {
                        id: "gpt-5.4".to_string(),
                        label: "GPT-5.4".to_string(),
                        is_default: true,
                    },
                ],
            },
        ];
        assert_eq!(
            default_model_spec(&groups).as_deref(),
            Some("codex:gpt-5.4")
        );
        assert_eq!(
            model_display_label("codex:gpt-5.4", &groups, "Default"),
            "Codex \u{00B7} GPT-5.4"
        );
        assert_eq!(model_display_label("", &groups, "Default"), "Default");
    }

    #[test]
    fn confidence_shift_text() {
        assert_eq!(
            confidence_adjustment_text(Some(80), 68).as_deref(),
            Some("-12% shift")
        );
        assert_eq!(
            confidence_adjustment_text(Some(70), 75).as_deref(),
            Some("+5% shift")
        );
        assert_eq!(
            confidence_adjustment_text(Some(70), 70).as_deref(),
            Some("0% shift")
        );
        assert!(confidence_adjustment_text(None, 70).is_none());
    }

    #[test]
    fn wire_names_round_trip_every_case() {
        for phase in PeWrPhase::ALL {
            assert_eq!(pe_wr_phase_from_wire(phase.wire_name()), Some(phase));
        }
        assert_eq!(PeWrPhase::RedTeam.wire_name(), "red_team");
        assert_eq!(pe_wr_phase_from_wire("redTeam".to_string()), None);
    }

    #[test]
    fn domain_record_exports_filter_sessions() {
        let session = |title: &str, persona: &str| WarRoomSession {
            title: title.to_string(),
            personas: vec![
                vesper_client_api::generated::domain_schemas::WarRoomPersonaProfile {
                    name: persona.to_string(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let sessions = vec![session("Queue", "Skeptic"), session("Pricing", "Optimist")];
        let hits = pe_wr_filter_sessions(sessions.clone(), " skeptic ".to_string());
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Queue");
        assert_eq!(pe_wr_filter_sessions(sessions, String::new()).len(), 2);
    }
}
