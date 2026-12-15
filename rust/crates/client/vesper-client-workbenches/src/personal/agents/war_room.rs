//! Blind War Room & Calibrated Decision Ledger portable logic (`WarRoomLogic.swift`, `WarRoomAPI.swift`).

use serde::{Deserialize, Serialize};
use vesper_client_api::generated::domain_schemas::{
    DomainInt, WarRoomCalibrationStats, WarRoomDecisionAlternative, WarRoomPersonaPrescienceStat,
    WarRoomSession, WarRoomSynthesis,
};

fn sh_nav_parse_rfc3339(input: String) -> Option<f64> {
    vesper_client_foundation::parse_rfc3339(&input)
}

use super::util::{capitalize_words, non_empty_trimmed, percent_encode_path_segment};

pub const MIN_PERSONAS: i64 = 2;
pub const MAX_PERSONAS: i64 = 6;
pub const DEFAULT_REVIEW_INTERVAL_DAYS: i64 = 90;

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
pub struct DecisionFilterMeta {
    pub label: String,
    pub short_label: String,
    pub icon: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeMeta {
    pub label: String,
    pub score: f64,
    pub tone: String,
    pub pill_tone: String,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DecisionInput {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub outcome: String,
    #[serde(default)]
    pub review_due_at: String,
    #[serde(default)]
    pub due_epoch_secs: Option<f64>,
    #[serde(default)]
    pub reviewed_at: Option<String>,
    #[serde(default)]
    pub reviewed_timeline: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub chosen_option: String,
    #[serde(default)]
    pub decision_summary: String,
    #[serde(default)]
    pub kill_criteria: String,
    #[serde(default)]
    pub dissent_summary: String,
    #[serde(default)]
    pub knowledge_artifact_id: Option<String>,
    #[serde(default)]
    pub knowledge_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DecisionStatusInfo {
    pub is_due: bool,
    pub label: String,
    pub tone: String,
    pub pill_tone: String,
    pub countdown_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationStatsInput {
    #[serde(default)]
    pub reviewed_count: i64,
    #[serde(default)]
    pub avg_confidence_pct: f64,
    #[serde(default)]
    pub avg_outcome_rate: f64,
    #[serde(default)]
    pub brier_score: Option<f64>,
    #[serde(default)]
    pub calibration_grade: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationDisplayInfo {
    pub brier_text: String,
    pub grade: String,
    pub tone: String,
    pub pill_tone: String,
    pub sidebar_trailing: Option<String>,
    pub headline: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PrescienceSortItem {
    pub index: usize,
    pub prescience_rate: f64,
    pub prescient_count: i64,
    pub persona_name: String,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TradeoffInput {
    #[serde(default)]
    pub option: String,
    #[serde(default)]
    pub downside: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DissentInput {
    #[serde(default)]
    pub persona_name: String,
    #[serde(default)]
    pub objection: String,
    #[serde(default)]
    pub key_risk: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SynthesisDraftInput {
    #[serde(default)]
    pub recommended_bet: String,
    #[serde(default)]
    pub recommended_confidence_pct: i64,
    #[serde(default)]
    pub tradeoff_matrix: Vec<TradeoffInput>,
    #[serde(default)]
    pub dissent_register: Vec<DissentInput>,
    #[serde(default)]
    pub suggested_kill_criteria: Vec<String>,
    #[serde(default)]
    pub summary_markdown: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AlternativeOut {
    pub option: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CommitDraftOut {
    pub title: String,
    pub decision_summary: String,
    pub chosen_option: String,
    pub confidence_pct: i64,
    pub kill_criteria: String,
    pub dissent_summary: String,
    pub review_interval_days: i64,
    pub alternatives: Vec<AlternativeOut>,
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
            "Synthesis & Commit",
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

pub fn decision_filter_meta(filter: &str) -> DecisionFilterMeta {
    match filter {
        "due" => DecisionFilterMeta {
            label: "Due for Review".to_string(),
            short_label: "Due".to_string(),
            icon: "clock".to_string(),
        },
        "open" => DecisionFilterMeta {
            label: "Open".to_string(),
            short_label: "Open".to_string(),
            icon: "target".to_string(),
        },
        "reviewed" => DecisionFilterMeta {
            label: "Reviewed".to_string(),
            short_label: "Reviewed".to_string(),
            icon: "check".to_string(),
        },
        _ => DecisionFilterMeta {
            label: "All".to_string(),
            short_label: "All".to_string(),
            icon: "checklist".to_string(),
        },
    }
}

pub fn outcome_meta(outcome: &str) -> Option<OutcomeMeta> {
    match outcome {
        "succeeded" => Some(OutcomeMeta {
            label: "Succeeded".to_string(),
            score: 1.0,
            tone: "done".to_string(),
            pill_tone: "done".to_string(),
        }),
        "mixed" => Some(OutcomeMeta {
            label: "Mixed".to_string(),
            score: 0.5,
            tone: "human".to_string(),
            pill_tone: "human".to_string(),
        }),
        "failed" => Some(OutcomeMeta {
            label: "Failed".to_string(),
            score: 0.0,
            tone: "danger".to_string(),
            pill_tone: "blocked".to_string(),
        }),
        _ => None,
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
        "decided" => "Decided".to_string(),
        "failed" => "Failed".to_string(),
        "" => "Draft".to_string(),
        other => capitalize_words(&other.replace('_', " ")),
    };
    let tone = match status {
        "decided" => "done",
        "ready" => "accent",
        "queued" | "blind_running" | "red_team_running" | "synthesizing" => "blocked",
        "failed" => "danger",
        _ => "neutral",
    };
    let pill_tone = match status {
        "decided" => "done",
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

fn resolve_due_epoch(decision: &DecisionInput) -> Option<f64> {
    if let Some(epoch) = decision.due_epoch_secs
        && epoch.is_finite()
    {
        return Some(epoch);
    }
    if decision.review_due_at.is_empty() {
        return None;
    }
    sh_nav_parse_rfc3339(decision.review_due_at.clone())
}

pub fn is_decision_due(decision: &DecisionInput, now_epoch_secs: f64) -> bool {
    if decision.status == "due" {
        return true;
    }
    if decision.status == "reviewed" || decision.status == "superseded" {
        return false;
    }
    let Some(due) = resolve_due_epoch(decision) else {
        return false;
    };
    due <= now_epoch_secs
}

pub fn decision_status_info(decision: &DecisionInput, now_epoch_secs: f64) -> DecisionStatusInfo {
    let is_due = is_decision_due(decision, now_epoch_secs);
    let (label, tone, pill_tone) = if decision.status == "reviewed" {
        if let Some(meta) = outcome_meta(&decision.outcome) {
            (meta.label, meta.tone, meta.pill_tone)
        } else {
            (
                "Reviewed".to_string(),
                "done".to_string(),
                "done".to_string(),
            )
        }
    } else if decision.status == "superseded" {
        (
            "Superseded".to_string(),
            "neutral".to_string(),
            "neutral".to_string(),
        )
    } else if is_due {
        (
            "Due".to_string(),
            "blocked".to_string(),
            "blocked".to_string(),
        )
    } else {
        (
            "Open".to_string(),
            "accent".to_string(),
            "review".to_string(),
        )
    };

    let countdown_text = if decision.status == "reviewed" {
        let has_reviewed_at = decision
            .reviewed_at
            .as_deref()
            .is_some_and(|s| !s.is_empty());
        if has_reviewed_at {
            match decision.reviewed_timeline.as_deref() {
                Some(formatted) if !formatted.is_empty() => format!("Reviewed {formatted}"),
                _ => "Reviewed".to_string(),
            }
        } else {
            "Reviewed".to_string()
        }
    } else if decision.status == "superseded" {
        "Superseded".to_string()
    } else if let Some(due) = resolve_due_epoch(decision) {
        let delta_seconds = due - now_epoch_secs;
        let days = (delta_seconds / 86_400.0).round() as i64;
        if delta_seconds < 0.0 {
            let overdue_days = ((-delta_seconds / 86_400.0).ceil() as i64).max(1);
            format!("Overdue by {overdue_days}d")
        } else if days == 0 {
            "Due today".to_string()
        } else {
            format!("Due in {days}d")
        }
    } else if decision.status == "due" {
        "Review due".to_string()
    } else {
        "Review scheduled".to_string()
    };

    DecisionStatusInfo {
        is_due,
        label,
        tone,
        pill_tone,
        countdown_text,
    }
}

pub fn brier_score_text(score: Option<f64>) -> String {
    match score {
        Some(v) if v.is_finite() => format!("{v:.2}"),
        _ => "\u{2014}".to_string(),
    }
}

pub fn percent_text(value: f64) -> String {
    if !value.is_finite() {
        return "0%".to_string();
    }
    format!("{}%", value.round() as i64)
}

pub fn brier_grade(score: Option<f64>, reviewed_count: i64) -> &'static str {
    let Some(s) = score.filter(|v| v.is_finite()) else {
        return "Uncalibrated";
    };
    if reviewed_count <= 0 {
        return "Uncalibrated";
    }
    if s <= 0.10 {
        "Superforecaster"
    } else if s <= 0.18 {
        "Well-Calibrated"
    } else if s <= 0.25 {
        "Fair"
    } else {
        "Overconfident"
    }
}

pub fn calibration_grade_tone(score: Option<f64>, reviewed_count: i64) -> &'static str {
    let Some(s) = score.filter(|v| v.is_finite()) else {
        return "neutral";
    };
    if reviewed_count <= 0 {
        return "neutral";
    }
    if s <= 0.10 {
        "done"
    } else if s <= 0.18 {
        "accent"
    } else if s <= 0.25 {
        "human"
    } else {
        "blocked"
    }
}

pub fn calibration_grade_pill_tone(score: Option<f64>, reviewed_count: i64) -> &'static str {
    let Some(s) = score.filter(|v| v.is_finite()) else {
        return "neutral";
    };
    if reviewed_count <= 0 {
        return "neutral";
    }
    if s <= 0.10 {
        "done"
    } else if s <= 0.18 {
        "review"
    } else if s <= 0.25 {
        "human"
    } else {
        "blocked"
    }
}

pub fn calibration_display(stats: &CalibrationStatsInput) -> CalibrationDisplayInfo {
    let brier_text = brier_score_text(stats.brier_score);
    let trimmed_grade = stats.calibration_grade.trim();
    let grade = if !trimmed_grade.is_empty() {
        trimmed_grade.to_string()
    } else {
        brier_grade(stats.brier_score, stats.reviewed_count).to_string()
    };
    let tone = calibration_grade_tone(stats.brier_score, stats.reviewed_count).to_string();
    let pill_tone =
        calibration_grade_pill_tone(stats.brier_score, stats.reviewed_count).to_string();
    let sidebar_trailing = if let Some(score) = stats.brier_score.filter(|v| v.is_finite()) {
        Some(brier_score_text(Some(score)))
    } else if !trimmed_grade.is_empty() {
        Some(trimmed_grade.to_string())
    } else {
        None
    };

    let headline = if stats.reviewed_count > 0
        && let Some(score) = stats.brier_score.filter(|v| v.is_finite())
    {
        let gap = stats.avg_confidence_pct - stats.avg_outcome_rate;
        let direction = if gap.abs() < 5.0 {
            "closely tracks actual outcomes".to_string()
        } else if gap > 0.0 {
            format!(
                "runs {} pts higher than actual outcomes (slight overconfidence)",
                gap.round() as i64
            )
        } else {
            format!(
                "runs {} pts lower than actual outcomes (underconfidence)",
                (-gap).round() as i64
            )
        };
        let plural = if stats.reviewed_count == 1 { "" } else { "s" };
        format!(
            "Across {} reviewed decision{plural} (Brier {}), stated confidence {direction}.",
            stats.reviewed_count,
            brier_score_text(Some(score))
        )
    } else {
        "Record outcomes on due decisions to plot your empirical calibration curve.".to_string()
    };

    CalibrationDisplayInfo {
        brier_text,
        grade,
        tone,
        pill_tone,
        sidebar_trailing,
        headline,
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

pub fn sort_prescience_indices(mut items: Vec<PrescienceSortItem>) -> Vec<usize> {
    items.sort_by(|lhs, rhs| {
        rhs.prescience_rate
            .total_cmp(&lhs.prescience_rate)
            .then_with(|| rhs.prescient_count.cmp(&lhs.prescient_count))
            .then_with(|| {
                lhs.persona_name
                    .to_lowercase()
                    .cmp(&rhs.persona_name.to_lowercase())
            })
            .then_with(|| lhs.persona_name.cmp(&rhs.persona_name))
    });
    items.into_iter().map(|it| it.index).collect()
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

pub fn filter_decision_indices(
    decisions: &[DecisionInput],
    filter: &str,
    query: &str,
    now_epoch_secs: f64,
) -> Vec<usize> {
    let needle = query.trim().to_lowercase();
    decisions
        .iter()
        .enumerate()
        .filter(|(_, d)| {
            let matches_filter = match filter {
                "due" => is_decision_due(d, now_epoch_secs),
                "open" => d.status == "open" && !is_decision_due(d, now_epoch_secs),
                "reviewed" => d.status == "reviewed",
                _ => true,
            };
            if !matches_filter {
                return false;
            }
            if needle.is_empty() {
                return true;
            }
            d.title.to_lowercase().contains(&needle)
                || d.chosen_option.to_lowercase().contains(&needle)
                || d.decision_summary.to_lowercase().contains(&needle)
                || d.kill_criteria.to_lowercase().contains(&needle)
                || d.dissent_summary.to_lowercase().contains(&needle)
        })
        .map(|(i, _)| i)
        .collect()
}

pub fn knowledge_route_from_path(knowledge_path: &str) -> Option<String> {
    let trimmed = knowledge_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("/knowledge/") {
        return Some(trimmed.to_string());
    }
    let stripped = trimmed.strip_prefix('/').unwrap_or(trimmed);
    Some(format!("/knowledge/{stripped}"))
}

pub fn knowledge_route_for_decision(
    artifact_id: Option<&str>,
    knowledge_path: &str,
) -> Option<String> {
    if let Some(id) = non_empty_trimmed(artifact_id) {
        return Some(format!("/knowledge/{}", percent_encode_path_segment(&id)));
    }
    knowledge_route_from_path(knowledge_path)
}

pub fn default_commit_draft(
    title: &str,
    prompt: &str,
    synthesis: Option<&SynthesisDraftInput>,
) -> CommitDraftOut {
    let chosen = synthesis
        .map(|s| s.recommended_bet.clone())
        .unwrap_or_default();
    let confidence = synthesis
        .map(|s| s.recommended_confidence_pct)
        .unwrap_or(70);
    let kill_criteria = synthesis
        .map(|s| s.suggested_kill_criteria.join("\n"))
        .unwrap_or_default();
    let dissent_summary = synthesis
        .map(|s| {
            s.dissent_register
                .iter()
                .map(|item| {
                    let detail = if item.key_risk.is_empty() {
                        item.objection.clone()
                    } else {
                        format!("{} (Risk: {})", item.objection, item.key_risk)
                    };
                    format!("{}: {detail}", item.persona_name)
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();

    let decision_summary = if let Some(md) = synthesis.map(|s| s.summary_markdown.as_str())
        && !md.trim().is_empty()
    {
        md.to_string()
    } else if !chosen.is_empty() {
        format!("Committed from War Room \"{title}\": {chosen}")
    } else {
        prompt.to_string()
    };

    let chosen_lower = chosen.to_lowercase();
    let alternatives = synthesis
        .map(|s| {
            s.tradeoff_matrix
                .iter()
                .filter(|row| !row.option.is_empty() && row.option.to_lowercase() != chosen_lower)
                .map(|row| AlternativeOut {
                    option: row.option.clone(),
                    reason: row.downside.clone(),
                })
                .collect()
        })
        .unwrap_or_default();

    CommitDraftOut {
        title: title.to_string(),
        decision_summary,
        chosen_option: chosen,
        confidence_pct: confidence.clamp(1, 99),
        kill_criteria,
        dissent_summary,
        review_interval_days: DEFAULT_REVIEW_INTERVAL_DAYS,
        alternatives,
    }
}

pub fn api_route_path(route: &str, id: Option<&str>) -> Result<String, String> {
    let escaped = percent_encode_path_segment(id.unwrap_or_default());
    match route {
        "sessions" => Ok("/war-room/sessions".to_string()),
        "session" => Ok(format!("/war-room/sessions/{escaped}")),
        "run_session" => Ok(format!("/war-room/sessions/{escaped}/run")),
        "commit_decision" => Ok(format!("/war-room/sessions/{escaped}/commit")),
        "decisions" => Ok("/war-room/decisions".to_string()),
        "due_decisions" => Ok("/war-room/decisions/due".to_string()),
        "record_outcome" => Ok(format!("/war-room/decisions/{escaped}/outcome")),
        "calibration" => Ok("/war-room/calibration".to_string()),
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
struct DecisionStatusReq {
    decision: DecisionInput,
    now_epoch_secs: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrierReq {
    score: Option<f64>,
    #[serde(default)]
    reviewed_count: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NumberReq {
    value: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfidenceAdjustReq {
    blind_confidence: Option<i64>,
    red_team_confidence: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SortPrescienceReq {
    items: Vec<PrescienceSortItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilterSessionsReq {
    sessions: Vec<SessionSearchItem>,
    query: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilterDecisionsReq {
    decisions: Vec<DecisionInput>,
    filter: String,
    query: String,
    now_epoch_secs: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KnowledgeRouteReq {
    artifact_id: Option<String>,
    #[serde(default)]
    knowledge_path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommitDraftReq {
    title: String,
    prompt: String,
    synthesis: Option<SynthesisDraftInput>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PeWrDecisionFilter {
    All,
    Due,
    Open,
    Reviewed,
}

impl PeWrDecisionFilter {
    const ALL: [Self; 4] = [Self::All, Self::Due, Self::Open, Self::Reviewed];

    fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Due => "due",
            Self::Open => "open",
            Self::Reviewed => "reviewed",
        }
    }
}

#[uniffi::export]
impl PeWrDecisionFilter {
    /// The filter as the ledger's nav item IDs and `?status=` query spell it.
    pub fn wire_name(&self) -> String {
        self.as_str().to_string()
    }
}

#[uniffi::export]
pub fn pe_wr_decision_filter_from_wire(raw: String) -> Option<PeWrDecisionFilter> {
    PeWrDecisionFilter::ALL
        .into_iter()
        .find(|f| f.as_str() == raw)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PeWrOutcome {
    Succeeded,
    Mixed,
    Failed,
}

impl PeWrOutcome {
    const ALL: [Self; 3] = [Self::Succeeded, Self::Mixed, Self::Failed];

    fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Mixed => "mixed",
            Self::Failed => "failed",
        }
    }
}

#[uniffi::export]
impl PeWrOutcome {
    /// The outcome as `POST /war-room/decisions/{id}/outcome` and stored entries spell it.
    pub fn wire_name(&self) -> String {
        self.as_str().to_string()
    }
}

#[uniffi::export]
pub fn pe_wr_outcome_from_wire(raw: String) -> Option<PeWrOutcome> {
    PeWrOutcome::ALL.into_iter().find(|o| o.as_str() == raw)
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeWrPhaseMeta {
    pub step_number: i64,
    pub short_label: String,
    pub numbered_label: String,
    pub subtitle: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeWrDecisionFilterMeta {
    pub label: String,
    pub short_label: String,
    pub icon: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PeWrOutcomeMeta {
    pub label: String,
    pub score: f64,
    pub tone: String,
    pub pill_tone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeWrStatusInfo {
    pub is_running: bool,
    pub label: String,
    pub tone: String,
    pub pill_tone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeWrParsedModelSpec {
    pub harness: String,
    pub model: String,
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

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PeWrDecisionInput {
    pub status: String,
    pub outcome: String,
    pub review_due_at: String,
    pub due_epoch_secs: Option<f64>,
    pub reviewed_at: Option<String>,
    pub reviewed_timeline: Option<String>,
    pub title: String,
    pub chosen_option: String,
    pub decision_summary: String,
    pub kill_criteria: String,
    pub dissent_summary: String,
    pub knowledge_artifact_id: Option<String>,
    pub knowledge_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeWrDecisionStatusInfo {
    pub is_due: bool,
    pub label: String,
    pub tone: String,
    pub pill_tone: String,
    pub countdown_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeWrBrierGradeInfo {
    pub grade: String,
    pub tone: String,
    pub pill_tone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeWrCalibrationDisplayInfo {
    pub brier_text: String,
    pub grade: String,
    pub tone: String,
    pub pill_tone: String,
    pub sidebar_trailing: Option<String>,
    pub headline: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PeWrCommitDraft {
    pub title: String,
    pub decision_summary: String,
    pub chosen_option: String,
    pub confidence_pct: DomainInt,
    pub kill_criteria: String,
    pub dissent_summary: String,
    #[uniffi(default = 90)]
    pub review_interval_days: DomainInt,
    #[uniffi(default)]
    pub alternatives: Vec<WarRoomDecisionAlternative>,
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

impl From<PeWrDecisionInput> for DecisionInput {
    fn from(d: PeWrDecisionInput) -> Self {
        Self {
            status: d.status,
            outcome: d.outcome,
            review_due_at: d.review_due_at,
            due_epoch_secs: d.due_epoch_secs,
            reviewed_at: d.reviewed_at,
            reviewed_timeline: d.reviewed_timeline,
            title: d.title,
            chosen_option: d.chosen_option,
            decision_summary: d.decision_summary,
            kill_criteria: d.kill_criteria,
            dissent_summary: d.dissent_summary,
            knowledge_artifact_id: d.knowledge_artifact_id,
            knowledge_path: d.knowledge_path,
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
pub fn pe_wr_decision_filter_meta(filter: PeWrDecisionFilter) -> PeWrDecisionFilterMeta {
    let m = decision_filter_meta(filter.as_str());
    PeWrDecisionFilterMeta {
        label: m.label,
        short_label: m.short_label,
        icon: m.icon,
    }
}

#[uniffi::export]
pub fn pe_wr_outcome_meta(outcome: PeWrOutcome) -> PeWrOutcomeMeta {
    match outcome {
        PeWrOutcome::Succeeded => PeWrOutcomeMeta {
            label: "Succeeded".to_string(),
            score: 1.0,
            tone: "done".to_string(),
            pill_tone: "done".to_string(),
        },
        PeWrOutcome::Mixed => PeWrOutcomeMeta {
            label: "Mixed".to_string(),
            score: 0.5,
            tone: "human".to_string(),
            pill_tone: "human".to_string(),
        },
        PeWrOutcome::Failed => PeWrOutcomeMeta {
            label: "Failed".to_string(),
            score: 0.0,
            tone: "danger".to_string(),
            pill_tone: "blocked".to_string(),
        },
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
pub fn pe_wr_format_model_spec(harness: String, model: String) -> String {
    format_model_spec(&harness, &model)
}

#[uniffi::export]
pub fn pe_wr_parse_model_spec(spec: String) -> Option<PeWrParsedModelSpec> {
    parse_model_spec(&spec).map(|p| PeWrParsedModelSpec {
        harness: p.harness,
        model: p.model,
    })
}

#[uniffi::export]
pub fn pe_wr_default_model_spec(groups: Vec<PeWrChatHarnessGroup>) -> Option<String> {
    let gs: Vec<ChatHarnessGroup> = groups.into_iter().map(Into::into).collect();
    default_model_spec(&gs)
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

#[uniffi::export]
pub fn pe_wr_default_phase(has_synthesis: bool, has_red_team: bool) -> PeWrPhase {
    if has_synthesis {
        PeWrPhase::Synthesis
    } else if has_red_team {
        PeWrPhase::RedTeam
    } else {
        PeWrPhase::Blind
    }
}

#[uniffi::export]
pub fn pe_wr_decision_status_info(
    decision: PeWrDecisionInput,
    now_epoch_secs: f64,
) -> PeWrDecisionStatusInfo {
    let d: DecisionInput = decision.into();
    let safe_now = if now_epoch_secs.is_finite() {
        now_epoch_secs
    } else {
        0.0
    };
    let info = decision_status_info(&d, safe_now);
    PeWrDecisionStatusInfo {
        is_due: info.is_due,
        label: info.label,
        tone: info.tone,
        pill_tone: info.pill_tone,
        countdown_text: info.countdown_text,
    }
}

#[uniffi::export]
pub fn pe_wr_brier_score_text(score: Option<f64>) -> String {
    brier_score_text(score)
}

#[uniffi::export]
pub fn pe_wr_percent_text(value: f64) -> String {
    percent_text(value)
}

#[uniffi::export]
pub fn pe_wr_brier_grade_info(score: Option<f64>, reviewed_count: i64) -> PeWrBrierGradeInfo {
    PeWrBrierGradeInfo {
        grade: brier_grade(score, reviewed_count).to_string(),
        tone: calibration_grade_tone(score, reviewed_count).to_string(),
        pill_tone: calibration_grade_pill_tone(score, reviewed_count).to_string(),
    }
}

#[uniffi::export]
pub fn pe_wr_calibration_display(stats: WarRoomCalibrationStats) -> PeWrCalibrationDisplayInfo {
    let input = CalibrationStatsInput {
        reviewed_count: stats.reviewed_count.0,
        avg_confidence_pct: if stats.avg_confidence_pct.is_finite() {
            stats.avg_confidence_pct
        } else {
            0.0
        },
        avg_outcome_rate: if stats.avg_outcome_rate.is_finite() {
            stats.avg_outcome_rate
        } else {
            0.0
        },
        brier_score: stats.brier_score.filter(|v| v.is_finite()),
        calibration_grade: stats.calibration_grade,
    };
    let d = calibration_display(&input);
    PeWrCalibrationDisplayInfo {
        brier_text: d.brier_text,
        grade: d.grade,
        tone: d.tone,
        pill_tone: d.pill_tone,
        sidebar_trailing: d.sidebar_trailing,
        headline: d.headline,
    }
}

#[uniffi::export]
pub fn pe_wr_confidence_adjustment_text(
    blind_confidence: Option<i64>,
    red_team_confidence: i64,
) -> Option<String> {
    confidence_adjustment_text(blind_confidence, red_team_confidence)
}

/// Orders the leaderboard by prescience rate, then hit count, then name.
#[uniffi::export]
pub fn pe_wr_sort_prescience(
    stats: Vec<WarRoomPersonaPrescienceStat>,
) -> Vec<WarRoomPersonaPrescienceStat> {
    let items: Vec<PrescienceSortItem> = stats
        .iter()
        .enumerate()
        .map(|(index, it)| PrescienceSortItem {
            index,
            prescience_rate: if it.prescience_rate.is_finite() {
                it.prescience_rate
            } else {
                0.0
            },
            prescient_count: it.prescient_count.0,
            persona_name: it.persona_name.clone(),
        })
        .collect();
    pick_indices(stats, sort_prescience_indices(items))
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
pub fn pe_wr_filter_decision_indices(
    decisions: Vec<PeWrDecisionInput>,
    filter: PeWrDecisionFilter,
    query: String,
    now_epoch_secs: f64,
) -> Vec<u32> {
    let mapped: Vec<DecisionInput> = decisions.into_iter().map(Into::into).collect();
    let safe_now = if now_epoch_secs.is_finite() {
        now_epoch_secs
    } else {
        0.0
    };
    filter_decision_indices(&mapped, filter.as_str(), &query, safe_now)
        .into_iter()
        .filter_map(|i| u32::try_from(i).ok())
        .collect()
}

#[uniffi::export]
pub fn pe_wr_knowledge_route(
    artifact_id: Option<String>,
    knowledge_path: String,
) -> Option<String> {
    knowledge_route_for_decision(artifact_id.as_deref(), &knowledge_path)
}

#[uniffi::export]
pub fn pe_wr_default_commit_draft(
    title: String,
    prompt: String,
    synthesis: Option<WarRoomSynthesis>,
) -> PeWrCommitDraft {
    let syn = synthesis.map(|s| SynthesisDraftInput {
        recommended_bet: s.recommended_bet,
        recommended_confidence_pct: s.recommended_confidence_pct.0,
        tradeoff_matrix: s
            .tradeoff_matrix
            .into_iter()
            .map(|t| TradeoffInput {
                option: t.option,
                downside: t.downside,
            })
            .collect(),
        dissent_register: s
            .dissent_register
            .into_iter()
            .map(|d| DissentInput {
                persona_name: d.persona_name,
                objection: d.objection,
                key_risk: d.key_risk,
            })
            .collect(),
        suggested_kill_criteria: s.suggested_kill_criteria,
        summary_markdown: s.summary_markdown,
    });
    let out = default_commit_draft(&title, &prompt, syn.as_ref());
    PeWrCommitDraft {
        title: out.title,
        decision_summary: out.decision_summary,
        chosen_option: out.chosen_option,
        confidence_pct: DomainInt(out.confidence_pct),
        kill_criteria: out.kill_criteria,
        dissent_summary: out.dissent_summary,
        review_interval_days: DomainInt(out.review_interval_days),
        alternatives: out
            .alternatives
            .into_iter()
            .map(|a| WarRoomDecisionAlternative {
                option: a.option,
                reason: a.reason,
            })
            .collect(),
    }
}

#[uniffi::export]
pub fn pe_wr_api_route_path(route: String, id: Option<String>) -> Option<String> {
    api_route_path(&route, id.as_deref()).ok()
}

#[uniffi::export]
pub fn pe_wr_api_normalize_status_query(status: Option<String>) -> Option<String> {
    non_empty_trimmed(status.as_deref())
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "war_room.phase_meta" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&phase_meta(&req.value)).map_err(|e| e.to_string())
        }
        "war_room.decision_filter_meta" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&decision_filter_meta(&req.value)).map_err(|e| e.to_string())
        }
        "war_room.outcome_meta" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({ "meta": outcome_meta(&req.value) }))
                .map_err(|e| e.to_string())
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
        "war_room.decision_status" => {
            let req: DecisionStatusReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&decision_status_info(&req.decision, req.now_epoch_secs))
                .map_err(|e| e.to_string())
        }
        "war_room.brier_score_text" => {
            let req: BrierReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "text": brier_score_text(req.score)
            }))
            .map_err(|e| e.to_string())
        }
        "war_room.percent_text" => {
            let req: NumberReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "text": percent_text(req.value)
            }))
            .map_err(|e| e.to_string())
        }
        "war_room.brier_grade_info" => {
            let req: BrierReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "grade": brier_grade(req.score, req.reviewed_count),
                "tone": calibration_grade_tone(req.score, req.reviewed_count),
                "pillTone": calibration_grade_pill_tone(req.score, req.reviewed_count),
            }))
            .map_err(|e| e.to_string())
        }
        "war_room.calibration_display" => {
            let req: CalibrationStatsInput =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&calibration_display(&req)).map_err(|e| e.to_string())
        }
        "war_room.confidence_adjustment" => {
            let req: ConfidenceAdjustReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "text": confidence_adjustment_text(req.blind_confidence, req.red_team_confidence)
            }))
            .map_err(|e| e.to_string())
        }
        "war_room.sort_prescience" => {
            let req: SortPrescienceReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "indices": sort_prescience_indices(req.items)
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
        "war_room.filter_decisions" => {
            let req: FilterDecisionsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "indices": filter_decision_indices(&req.decisions, &req.filter, &req.query, req.now_epoch_secs)
            }))
            .map_err(|e| e.to_string())
        }
        "war_room.knowledge_route" => {
            let req: KnowledgeRouteReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "route": knowledge_route_for_decision(req.artifact_id.as_deref(), &req.knowledge_path)
            }))
            .map_err(|e| e.to_string())
        }
        "war_room.default_commit_draft" => {
            let req: CommitDraftReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&default_commit_draft(
                &req.title,
                &req.prompt,
                req.synthesis.as_ref(),
            ))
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
    fn brier_grades_countdowns_routes_and_drafts() {
        assert_eq!(brier_score_text(Some(0.084)), "0.08");
        assert_eq!(brier_score_text(None), "\u{2014}");
        assert_eq!(brier_grade(Some(0.08), 4), "Superforecaster");
        assert_eq!(brier_grade(Some(0.15), 4), "Well-Calibrated");
        assert_eq!(brier_grade(Some(0.22), 4), "Fair");
        assert_eq!(brier_grade(Some(0.31), 4), "Overconfident");
        assert_eq!(brier_grade(Some(0.05), 0), "Uncalibrated");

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

        assert_eq!(
            knowledge_route_for_decision(None, "decisions/pg.md").as_deref(),
            Some("/knowledge/decisions/pg.md")
        );
        assert_eq!(
            knowledge_route_for_decision(None, "/knowledge/decisions/pg.md").as_deref(),
            Some("/knowledge/decisions/pg.md")
        );
        assert!(knowledge_route_for_decision(None, "   ").is_none());
        assert_eq!(
            knowledge_route_for_decision(Some("art-123"), "Decisions/test").as_deref(),
            Some("/knowledge/art-123")
        );

        let fixed_now = 1_764_500_000.0; // 2025-11-30T10:53:20Z
        let due_dec = DecisionInput {
            status: "due".to_string(),
            review_due_at: "2025-11-28T10:00:00Z".to_string(),
            due_epoch_secs: None,
            outcome: String::new(),
            reviewed_at: None,
            reviewed_timeline: None,
            title: String::new(),
            chosen_option: String::new(),
            decision_summary: String::new(),
            kill_criteria: String::new(),
            dissent_summary: String::new(),
            knowledge_artifact_id: None,
            knowledge_path: String::new(),
        };
        let info = decision_status_info(&due_dec, fixed_now);
        assert!(info.is_due);
        assert_eq!(info.countdown_text, "Overdue by 3d");

        let open_dec = DecisionInput {
            status: "open".to_string(),
            review_due_at: "2025-12-20T10:00:00Z".to_string(),
            ..due_dec
        };
        let open_info = decision_status_info(&open_dec, fixed_now);
        assert!(!open_info.is_due);
        assert_eq!(open_info.countdown_text, "Due in 20d");

        let syn = SynthesisDraftInput {
            recommended_bet: "Keep Postgres with SKIP LOCKED".to_string(),
            recommended_confidence_pct: 78,
            tradeoff_matrix: vec![
                TradeoffInput {
                    option: "Keep Postgres with SKIP LOCKED".to_string(),
                    downside: "Throughput ceiling".to_string(),
                },
                TradeoffInput {
                    option: "Adopt NATS".to_string(),
                    downside: "Extra infra".to_string(),
                },
            ],
            dissent_register: vec![DissentInput {
                persona_name: "Skeptic".to_string(),
                objection: "Write contention under bursts".to_string(),
                key_risk: "Lock storms".to_string(),
            }],
            suggested_kill_criteria: vec!["p99 enqueue > 150ms for 3 consecutive days".to_string()],
            summary_markdown: String::new(),
        };
        let draft = default_commit_draft("Queue Architecture", "Postgres vs NATS", Some(&syn));
        assert_eq!(draft.confidence_pct, 78);
        assert_eq!(draft.alternatives.len(), 1);
        assert_eq!(draft.alternatives[0].option, "Adopt NATS");
        assert!(draft.dissent_summary.contains("Skeptic:"));
    }

    #[test]
    fn wire_names_round_trip_every_case() {
        for phase in PeWrPhase::ALL {
            assert_eq!(pe_wr_phase_from_wire(phase.wire_name()), Some(phase));
        }
        for filter in PeWrDecisionFilter::ALL {
            assert_eq!(
                pe_wr_decision_filter_from_wire(filter.wire_name()),
                Some(filter)
            );
        }
        for outcome in PeWrOutcome::ALL {
            assert_eq!(pe_wr_outcome_from_wire(outcome.wire_name()), Some(outcome));
        }
        assert_eq!(PeWrPhase::RedTeam.wire_name(), "red_team");
        assert_eq!(pe_wr_phase_from_wire("redTeam".to_string()), None);
        assert_eq!(pe_wr_decision_filter_from_wire("".to_string()), None);
        assert_eq!(pe_wr_outcome_from_wire("SUCCEEDED".to_string()), None);
    }

    #[test]
    fn domain_record_exports_sort_filter_and_draft() {
        let stat = |name: &str, rate: f64, count: i64| WarRoomPersonaPrescienceStat {
            persona_name: name.to_string(),
            prescience_rate: rate,
            prescient_count: DomainInt(count),
            ..Default::default()
        };
        let sorted = pe_wr_sort_prescience(vec![
            stat("bea", 0.5, 1),
            stat("Al", 0.5, 1),
            stat("Cy", 0.9, 2),
            stat("Di", 0.5, 3),
        ]);
        let names: Vec<_> = sorted.iter().map(|s| s.persona_name.as_str()).collect();
        assert_eq!(names, ["Cy", "Di", "Al", "bea"]);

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

        let draft = pe_wr_default_commit_draft(
            "Queue".to_string(),
            "Postgres vs NATS".to_string(),
            Some(WarRoomSynthesis {
                recommended_bet: "Postgres".to_string(),
                recommended_confidence_pct: DomainInt(120),
                tradeoff_matrix: vec![
                    vesper_client_api::generated::domain_schemas::WarRoomTradeoffRow {
                        option: "NATS".to_string(),
                        downside: "Extra infra".to_string(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
        );
        assert_eq!(draft.confidence_pct, DomainInt(99));
        assert_eq!(draft.review_interval_days, DomainInt(90));
        assert_eq!(draft.alternatives[0].option, "NATS");
        assert_eq!(draft.alternatives[0].reason, "Extra infra");

        let display = pe_wr_calibration_display(WarRoomCalibrationStats {
            reviewed_count: DomainInt(2),
            avg_confidence_pct: 80.0,
            avg_outcome_rate: 60.0,
            brier_score: Some(0.08),
            ..Default::default()
        });
        assert_eq!(display.sidebar_trailing.as_deref(), Some("0.08"));
        assert!(display.headline.starts_with("Across 2 reviewed decisions"));
    }
}
