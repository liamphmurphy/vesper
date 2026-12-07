//! Chat right-rail inspector logic: workbench mode mapping, steer location/sorting,
//! model/effort/repo labels, prompt preview stripping, turn summary, and tab/active resolution
//! (`ChatInspectorLogic.swift`).

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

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
