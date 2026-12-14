//! Chat right-rail inspector logic: workbench mode mapping, steer location/sorting,
//! model/effort/repo labels, prompt preview stripping, turn summary, and tab/active resolution
//! (`ChatInspectorLogic.swift`).

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;
use vesper_client_store::turn_activity::timing::reply_cost;
use vesper_client_store::turn_activity::{TaStepState, TaTurnStep};

const CONTEXT_MARKERS: &[&str] = &[
    "\n\n<!-- vesper:knowledge-context -->\n",
    "\n\n<!-- vesper:work-context -->\n",
    "\n\n<!-- vesper:custom-app-context -->\n",
    "\n\n<!-- vesper:maps-context -->\n",
    "\n\n(Vesper: this is a scheduled task and nobody is watching it run. Don't ask questions: do the work and end with the result, which goes to the person's Inbox.)",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatWorkbenchMode {
    Live,
    Branch,
    Visual,
    Trace,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatSteerInput {
    pub id: String,
    pub is_pending: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatModelCatalogEntry {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatHarnessModelsGroup {
    pub harness_raw: String,
    pub label: String,
    pub models: Vec<CcChatModelCatalogEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatModelLabels {
    pub harness: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatCodeChangeInput {
    pub path: String,
    pub status_raw: String,
    pub additions: i64,
    pub deletions: i64,
    pub patch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatCanvasSummaryInput {
    pub id: String,
    pub is_design: bool,
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatTurnPreviewKind {
    CustomApp,
    Design,
    Canvas,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatTurnFileItem {
    pub path: String,
    pub status: String,
    pub additions: i64,
    pub deletions: i64,
    pub patch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatTurnPreviewItem {
    pub id: String,
    pub kind: CcChatTurnPreviewKind,
    pub title: String,
    pub subtitle: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatTurnSummary {
    pub is_running: bool,
    pub files: Vec<CcChatTurnFileItem>,
    pub previews: Vec<CcChatTurnPreviewItem>,
    pub total_additions: i64,
    pub total_deletions: i64,
}

fn app_slug_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"/apps/([a-z0-9][a-z0-9-]{0,63})").expect("valid regex"))
}

#[uniffi::export]
pub fn cc_chat_inspector_workbench_mode(panel: String) -> Option<CcChatWorkbenchMode> {
    match panel.as_str() {
        "code" => Some(CcChatWorkbenchMode::Branch),
        "playground" => Some(CcChatWorkbenchMode::Visual),
        "activity" => Some(CcChatWorkbenchMode::Trace),
        "turn" => Some(CcChatWorkbenchMode::Live),
        _ => None,
    }
}

#[uniffi::export]
pub fn cc_chat_inspector_pending_steer_ids(steers: Vec<CcChatSteerInput>) -> Vec<String> {
    let mut pending: Vec<CcChatSteerInput> = steers.into_iter().filter(|s| s.is_pending).collect();
    pending.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    pending.into_iter().map(|s| s.id).collect()
}

#[uniffi::export]
pub fn cc_chat_inspector_steer_location_label(
    file_path: Option<String>,
    line_number: Option<i64>,
    end_line_number: Option<i64>,
) -> Option<String> {
    let raw = file_path.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    let base = raw.rsplit('/').next().unwrap_or(raw);
    let Some(line) = line_number.filter(|&n| n > 0) else {
        return Some(base.to_string());
    };
    if let Some(end) = end_line_number.filter(|&e| e > line) {
        return Some(format!("{base}:{line}-{end}"));
    }
    Some(format!("{base}:{line}"))
}

#[uniffi::export]
pub fn cc_chat_inspector_model_labels(
    harness_raw: Option<String>,
    model: Option<String>,
    catalog: Vec<CcChatHarnessModelsGroup>,
) -> CcChatModelLabels {
    let matched_group = harness_raw
        .as_deref()
        .and_then(|h| catalog.iter().find(|g| g.harness_raw == h));
    let harness_name = matched_group
        .map(|g| g.label.clone())
        .or_else(|| harness_raw.as_deref().map(capitalize_words))
        .unwrap_or_else(|| "Default".to_string());

    let matched_model = model.as_deref().and_then(|id| {
        matched_group
            .and_then(|g| {
                g.models
                    .iter()
                    .find(|m| m.id == id)
                    .map(|m| m.label.clone())
            })
            .or_else(|| {
                catalog
                    .iter()
                    .flat_map(|g| g.models.iter())
                    .find(|m| m.id == id)
                    .map(|m| m.label.clone())
            })
    });
    let model_name = matched_model
        .or_else(|| model.filter(|m| !m.is_empty()))
        .unwrap_or_else(|| "Default".to_string());

    CcChatModelLabels {
        harness: harness_name,
        model: model_name,
    }
}

fn capitalize_words(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut new_word = true;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            if new_word {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                new_word = false;
            } else {
                for lo in ch.to_lowercase() {
                    out.push(lo);
                }
            }
        } else {
            out.push(ch);
            new_word = true;
        }
    }
    out
}

#[uniffi::export]
pub fn cc_chat_inspector_effort_label(effort_raw: String) -> String {
    match effort_raw.to_ascii_lowercase().as_str() {
        "auto" => "Auto".into(),
        "low" => "Low".into(),
        "medium" => "Medium".into(),
        "high" => "High".into(),
        "xhigh" | "max" => "Max".into(),
        _ => capitalize_words(&effort_raw),
    }
}

#[uniffi::export]
pub fn cc_chat_inspector_short_repo_name(repo_url: String) -> String {
    let trimmed = repo_url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let clean = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let parts: Vec<&str> = clean.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() >= 2 {
        format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        clean.to_string()
    }
}

#[uniffi::export]
pub fn cc_chat_inspector_stripped_prompt_preview(body_md: String, limit: i64) -> String {
    let mut text = body_md.as_str();
    for marker in CONTEXT_MARKERS {
        if let Some(pos) = text.find(marker) {
            text = &text[..pos];
        }
    }
    let normalized = text.replace("\r\n", "\n");
    let collapsed = normalized
        .split('\n')
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if collapsed.is_empty() {
        return String::new();
    }
    let lim = limit.max(0) as usize;
    if collapsed.chars().count() <= lim {
        return collapsed.to_string();
    }
    let prefix: String = collapsed.chars().take(lim).collect();
    format!("{}\u{2026}", prefix.trim())
}

#[uniffi::export]
pub fn cc_chat_inspector_parse_design_review_toggle(payload_json: Option<String>) -> Option<bool> {
    let json = payload_json?;
    let val: Value = serde_json::from_str(&json).ok()?;
    val.get("on")?.as_bool()
}

#[uniffi::export]
pub fn cc_chat_inspector_live_note_summary(
    speaker_name: String,
    phrase: String,
    elapsed_ms: Option<i64>,
) -> String {
    let mut summary = format!("{speaker_name} is {phrase}\u{2026}");
    if let Some(ms) = elapsed_ms
        && ms >= 60_000
    {
        summary.push_str(&format!(" ({}m)", ms / 60_000));
    }
    summary
}

/// One row of the live turn checklist: its key, "title — detail", and an `InspectorStepState`
/// raw value (`done`, `current`, `pending`, `failed`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatInspectorLiveStep {
    pub id: String,
    pub text: String,
    pub state_raw: String,
}

/// The running turn's steps as the inspector's checklist.
#[uniffi::export]
pub fn cc_chat_inspector_live_steps(steps: Vec<TaTurnStep>) -> Vec<CcChatInspectorLiveStep> {
    steps
        .into_iter()
        .map(|step| {
            let state_raw = match step.state {
                TaStepState::Done => "done",
                TaStepState::Active => "current",
                TaStepState::Planned => "pending",
                TaStepState::Failed => "failed",
            };
            let text = match step.detail.as_deref().filter(|d| !d.is_empty()) {
                Some(detail) => format!("{} \u{2014} {detail}", step.title),
                None => step.title,
            };
            CcChatInspectorLiveStep {
                id: step.key,
                text,
                state_raw: state_raw.into(),
            }
        })
        .collect()
}

/// The Session section's Status fact: its value and a `Tone` raw value.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatInspectorSessionStatus {
    pub value: String,
    pub tone_raw: String,
}

#[uniffi::export]
pub fn cc_chat_inspector_session_status(state_raw: String) -> CcChatInspectorSessionStatus {
    let (value, tone) = match state_raw.as_str() {
        "running" => ("Running", "accent"),
        "failed" => ("Failed", "danger"),
        _ => ("Idle", "neutral"),
    };
    CcChatInspectorSessionStatus {
        value: value.into(),
        tone_raw: tone.into(),
    }
}

/// A chat message as the Turns list reads it.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcChatInspectorTurnMessage {
    pub id: String,
    pub role_raw: String,
    pub body_md: String,
    pub harness_raw: Option<String>,
    pub model: Option<String>,
    pub code_change_count: i64,
    pub cost_usd: Option<f64>,
}

/// One answered turn in the Turns list: the prompt that started it and the reply's meta line.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatInspectorTurnRow {
    pub id: String,
    pub title: String,
    pub subtitle: String,
}

/// Every assistant reply as a row titled by the user prompt before it, newest first. The meta
/// line names the harness and model (the message's own, else the session's), files changed and
/// the reply's cost.
#[uniffi::export]
pub fn cc_chat_inspector_turn_rows(
    messages: Vec<CcChatInspectorTurnMessage>,
    session_harness_raw: Option<String>,
    session_model: Option<String>,
    catalog: Vec<CcChatHarnessModelsGroup>,
) -> Vec<CcChatInspectorTurnRow> {
    let fallback = cc_chat_inspector_model_labels(
        session_harness_raw.clone(),
        session_model.clone(),
        catalog.clone(),
    );
    let mut rows = Vec::new();
    let mut last_prompt = String::new();
    for message in messages {
        match message.role_raw.as_str() {
            "user" => last_prompt = cc_chat_inspector_stripped_prompt_preview(message.body_md, 90),
            "assistant" => {
                let labels = if message.harness_raw.is_some() || message.model.is_some() {
                    cc_chat_inspector_model_labels(
                        message.harness_raw.or_else(|| session_harness_raw.clone()),
                        message.model.or_else(|| session_model.clone()),
                        catalog.clone(),
                    )
                } else {
                    fallback.clone()
                };
                let mut meta = vec![format!("{} \u{00B7} {}", labels.harness, labels.model)];
                if message.code_change_count > 0 {
                    let noun = if message.code_change_count == 1 {
                        "file"
                    } else {
                        "files"
                    };
                    meta.push(format!("{} {noun}", message.code_change_count));
                }
                if let Some(cost) = reply_cost(message.cost_usd) {
                    meta.push(cost);
                }
                rows.push(CcChatInspectorTurnRow {
                    id: message.id,
                    title: if last_prompt.is_empty() {
                        "Reply".into()
                    } else {
                        last_prompt.clone()
                    },
                    subtitle: meta.join(" \u{00B7} "),
                });
            }
            _ => {}
        }
    }
    rows.reverse();
    rows
}

#[uniffi::export]
pub fn cc_chat_inspector_build_turn_summary(
    is_running: bool,
    latest_message_changes: Vec<CcChatCodeChangeInput>,
    review_files: Vec<CcChatCodeChangeInput>,
    recent_message_bodies: Vec<String>,
    canvases: Vec<CcChatCanvasSummaryInput>,
) -> CcChatTurnSummary {
    let mut files_by_path: HashMap<String, CcChatTurnFileItem> = HashMap::new();
    let mut ordered_paths: Vec<String> = Vec::new();

    for change in latest_message_changes {
        if !files_by_path.contains_key(&change.path) {
            ordered_paths.push(change.path.clone());
        }
        files_by_path.insert(
            change.path.clone(),
            CcChatTurnFileItem {
                path: change.path,
                status: change.status_raw,
                additions: change.additions,
                deletions: change.deletions,
                patch: change.patch,
            },
        );
    }

    for file in review_files {
        if let Some(existing) = files_by_path.get_mut(&file.path) {
            if existing.patch.is_empty() && !file.patch.is_empty() {
                existing.additions = existing.additions.max(file.additions);
                existing.deletions = existing.deletions.max(file.deletions);
                existing.patch = file.patch;
            }
        } else {
            ordered_paths.push(file.path.clone());
            files_by_path.insert(
                file.path.clone(),
                CcChatTurnFileItem {
                    path: file.path,
                    status: file.status_raw,
                    additions: file.additions,
                    deletions: file.deletions,
                    patch: file.patch,
                },
            );
        }
    }

    let files: Vec<CcChatTurnFileItem> = ordered_paths
        .into_iter()
        .filter_map(|p| files_by_path.remove(&p))
        .collect();
    let total_additions = files.iter().map(|f| f.additions).sum();
    let total_deletions = files.iter().map(|f| f.deletions).sum();

    let mut previews: Vec<CcChatTurnPreviewItem> = Vec::new();
    let mut seen_apps: HashSet<String> = HashSet::new();
    for body in recent_message_bodies {
        for cap in app_slug_re().captures_iter(&body) {
            let slug = cap[1].to_string();
            if seen_apps.insert(slug.clone()) {
                previews.push(CcChatTurnPreviewItem {
                    id: format!("app:{slug}"),
                    kind: CcChatTurnPreviewKind::CustomApp,
                    title: slug.clone(),
                    subtitle: format!("/apps/{slug}"),
                    target: format!("/apps/{slug}"),
                });
            }
        }
    }
    for canvas in canvases {
        let kind = if canvas.is_design {
            CcChatTurnPreviewKind::Design
        } else {
            CcChatTurnPreviewKind::Canvas
        };
        let title = if canvas.title.is_empty() {
            if canvas.is_design {
                "Design Mockup".into()
            } else {
                "Canvas".into()
            }
        } else {
            canvas.title
        };
        let subtitle = if canvas.is_design {
            "Mockup preview".into()
        } else {
            "Canvas draft".into()
        };
        previews.push(CcChatTurnPreviewItem {
            id: format!("canvas:{}", canvas.id),
            kind,
            title,
            subtitle,
            target: canvas.id,
        });
    }

    CcChatTurnSummary {
        is_running,
        files,
        previews,
        total_additions,
        total_deletions,
    }
}

#[uniffi::export]
pub fn cc_chat_inspector_resolve_active_tab(
    requested_tab_id: String,
    available_tab_ids: Vec<String>,
    has_runs: bool,
) -> String {
    let default_tab_id = if has_runs { "runs" } else { "turn" };
    let mapped = if cc_chat_inspector_workbench_mode(requested_tab_id.clone()).is_some() {
        "turn"
    } else {
        requested_tab_id.as_str()
    };
    if available_tab_ids.iter().any(|id| id == mapped) {
        mapped.to_string()
    } else {
        default_tab_id.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn_message(id: &str, role: &str, body: &str) -> CcChatInspectorTurnMessage {
        CcChatInspectorTurnMessage {
            id: id.into(),
            role_raw: role.into(),
            body_md: body.into(),
            harness_raw: None,
            model: None,
            code_change_count: 0,
            cost_usd: None,
        }
    }

    #[test]
    fn live_steps_map_states_and_join_details() {
        let step = |key: &str, state, detail: Option<&str>| TaTurnStep {
            key: key.into(),
            title: "Read".into(),
            state,
            kind: None,
            added: false,
            detail: detail.map(Into::into),
            intent: None,
            tag: None,
            reasoning: false,
            started_at: None,
            ended_at: None,
            script_id: None,
        };
        let out = cc_chat_inspector_live_steps(vec![
            step("a", TaStepState::Active, Some("main.rs")),
            step("b", TaStepState::Planned, Some("")),
        ]);
        assert_eq!(out[0].text, "Read \u{2014} main.rs");
        assert_eq!(out[0].state_raw, "current");
        assert_eq!(out[1].text, "Read");
        assert_eq!(out[1].state_raw, "pending");
    }

    #[test]
    fn session_status_reads_running_failed_and_idle() {
        assert_eq!(
            cc_chat_inspector_session_status("running".into()).tone_raw,
            "accent"
        );
        assert_eq!(
            cc_chat_inspector_session_status("failed".into()).value,
            "Failed"
        );
        assert_eq!(
            cc_chat_inspector_session_status("idle".into()).value,
            "Idle"
        );
    }

    #[test]
    fn turn_rows_title_replies_by_their_prompt_newest_first() {
        let mut reply = turn_message("r1", "assistant", "Done.");
        reply.code_change_count = 2;
        reply.cost_usd = Some(0.0123);
        let mut second = turn_message("r2", "assistant", "Again.");
        second.model = Some("m2".into());
        let rows = cc_chat_inspector_turn_rows(
            vec![
                turn_message("u1", "user", "Fix the build\nplease"),
                reply,
                second,
            ],
            Some("claude".into()),
            Some("m1".into()),
            vec![CcChatHarnessModelsGroup {
                harness_raw: "claude".into(),
                label: "Claude Code".into(),
                models: vec![CcChatModelCatalogEntry {
                    id: "m1".into(),
                    label: "Model One".into(),
                }],
            }],
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "r2");
        assert_eq!(rows[0].subtitle, "Claude Code \u{00B7} m2");
        assert_eq!(rows[1].title, "Fix the build");
        assert_eq!(
            rows[1].subtitle,
            "Claude Code \u{00B7} Model One \u{00B7} 2 files \u{00B7} $0.012"
        );
        let untitled = cc_chat_inspector_turn_rows(
            vec![turn_message("r", "assistant", "")],
            None,
            None,
            vec![],
        );
        assert_eq!(untitled[0].title, "Reply");
        assert_eq!(untitled[0].subtitle, "Default \u{00B7} Default");
    }

    #[test]
    fn maps_legacy_panels_and_formats_repo_and_prompt() {
        assert_eq!(
            cc_chat_inspector_workbench_mode("code".into()),
            Some(CcChatWorkbenchMode::Branch)
        );
        assert_eq!(
            cc_chat_inspector_short_repo_name("https://github.com/liamphmurphy/Vesper.git".into()),
            "liamphmurphy/Vesper"
        );
        assert_eq!(
            cc_chat_inspector_stripped_prompt_preview(
                "Inspect the right rail\n\n<!-- vesper:work-context -->\nViewing ticket".into(),
                90
            ),
            "Inspect the right rail"
        );
        assert_eq!(
            cc_chat_inspector_live_note_summary("Meow".into(), "searching".into(), Some(61_000)),
            "Meow is searching\u{2026} (1m)"
        );
        assert_eq!(
            cc_chat_inspector_live_note_summary("Meow".into(), "searching".into(), Some(12_000)),
            "Meow is searching\u{2026}"
        );
    }

    #[test]
    fn builds_turn_summary_and_resolves_active_tab() {
        let summary = cc_chat_inspector_build_turn_summary(
            true,
            vec![],
            vec![CcChatCodeChangeInput {
                path: "foo.swift".into(),
                status_raw: "modified".into(),
                additions: 10,
                deletions: 2,
                patch: String::new(),
            }],
            vec!["Open /apps/budget-tracker".into()],
            vec![CcChatCanvasSummaryInput {
                id: "d1".into(),
                is_design: true,
                title: "Mockup".into(),
            }],
        );
        assert_eq!(summary.files.len(), 1);
        assert_eq!(summary.previews.len(), 2);
        assert_eq!(
            cc_chat_inspector_resolve_active_tab(
                "playground".into(),
                vec!["turn".into(), "outline".into()],
                false
            ),
            "turn"
        );
    }
}
