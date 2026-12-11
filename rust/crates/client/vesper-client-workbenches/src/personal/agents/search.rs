//! Semantic Search & Related Context grouping, formatting, pin/mute override, and API path helpers (`SemanticSearchAPI.swift`).

use serde::{Deserialize, Serialize};

use super::util::{capitalize_words, percent_encode_path_segment};

const ORDERED_SECTION_KINDS: &[(&str, &str, &str)] = &[
    ("page", "Knowledge Pages", "doc.text"),
    ("recording", "Meeting Recordings", "waveform"),
    ("mail", "Mail Threads", "envelope"),
    ("calendar", "Calendar Events", "calendar"),
    ("annotation", "Reader Highlights", "highlighter"),
    ("sheet", "Native Sheets", "tablecells"),
    ("memory", "Memories", "bookmark"),
    ("chat", "Related Chats", "bubble.left"),
    ("library", "Library Files", "doc.richtext"),
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SectionGroup {
    pub id: String,
    pub title: String,
    pub icon: String,
    pub indices: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PrefOverride {
    Pinned {
        #[serde(rename = "chatScoped")]
        chat_scoped: bool,
    },
    Muted {
        #[serde(rename = "chatScoped")]
        chat_scoped: bool,
    },
    Cleared,
}

pub fn group_sections(kinds: &[String]) -> Vec<SectionGroup> {
    let mut out = Vec::new();
    for &(kind, title, icon) in ORDERED_SECTION_KINDS {
        let indices: Vec<usize> = kinds
            .iter()
            .enumerate()
            .filter_map(|(i, k)| if k == kind { Some(i) } else { None })
            .collect();
        if !indices.is_empty() {
            out.push(SectionGroup {
                id: kind.to_string(),
                title: title.to_string(),
                icon: icon.to_string(),
                indices,
            });
        }
    }
    out
}

pub fn kind_display_name(kind: &str) -> String {
    match kind {
        "page" => "Knowledge".to_string(),
        "memory" => "Memory".to_string(),
        "chat" => "Chat".to_string(),
        "library" => "Library".to_string(),
        "recording" => "Recording".to_string(),
        "mail" => "Mail".to_string(),
        "calendar" => "Calendar".to_string(),
        "annotation" => "Highlight".to_string(),
        "sheet" => "Sheet".to_string(),
        "space" => "Space".to_string(),
        other => capitalize_words(other),
    }
}

pub fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "page" => "doc.text",
        "memory" => "bookmark",
        "chat" => "bubble.left",
        "library" => "doc.richtext",
        "recording" => "waveform",
        "mail" => "envelope",
        "calendar" => "calendar",
        "annotation" => "highlighter",
        "sheet" => "tablecells",
        "space" => "square.grid.2x2",
        _ => "sparkles",
    }
}

pub fn similarity_badge(score: f64) -> String {
    if !score.is_finite() {
        return "0%".to_string();
    }
    let clamped = score.clamp(0.0, 1.0);
    format!("{}%", (clamped * 100.0).round() as i64)
}

pub fn model_display_name(model: &str) -> String {
    match model {
        "bge-small-en-v1.5" => "BGE Small v1.5 (On-Device)".to_string(),
        "snowflake-arctic-embed-xs" => "Arctic Embed XS (On-Device)".to_string(),
        "apple-nl-en-v1" => "Apple On-Device NL".to_string(),
        "local-concept-v1" => "Local Private Vectors".to_string(),
        "" => "Local Index".to_string(),
        other => other.to_string(),
    }
}

pub fn is_pinned(item_pinned: bool, pref_override: Option<&PrefOverride>) -> bool {
    match pref_override {
        Some(PrefOverride::Pinned { .. }) => true,
        Some(PrefOverride::Muted { .. } | PrefOverride::Cleared) => false,
        None => item_pinned,
    }
}

pub fn is_muted(pref_override: Option<&PrefOverride>) -> bool {
    matches!(pref_override, Some(PrefOverride::Muted { .. }))
}

pub fn pin_scope_label(
    item_pinned: bool,
    item_pin_scope: Option<&str>,
    pref_override: Option<&PrefOverride>,
) -> Option<&'static str> {
    match pref_override {
        Some(PrefOverride::Pinned { chat_scoped }) => Some(if *chat_scoped {
            "This chat"
        } else {
            "All chats"
        }),
        Some(PrefOverride::Muted { .. } | PrefOverride::Cleared) => None,
        None => {
            if !item_pinned {
                return None;
            }
            match item_pin_scope {
                Some("chat") => Some("This chat"),
                Some("global") => Some("All chats"),
                _ => None,
            }
        }
    }
}

pub fn clear_chat_scopes(
    item_pin_scope: Option<&str>,
    pref_override: Option<&PrefOverride>,
    chat_id: &str,
) -> Vec<Option<String>> {
    match pref_override {
        Some(PrefOverride::Pinned { chat_scoped } | PrefOverride::Muted { chat_scoped }) => {
            vec![if *chat_scoped {
                Some(chat_id.to_string())
            } else {
                None
            }]
        }
        Some(PrefOverride::Cleared) => Vec::new(),
        None => match item_pin_scope {
            Some("chat") => vec![Some(chat_id.to_string())],
            Some("global") => vec![None],
            _ => vec![Some(chat_id.to_string()), None],
        },
    }
}

pub fn override_after_clearing(
    item_pinned: bool,
    item_pin_scope: Option<&str>,
    previous_override: Option<&PrefOverride>,
) -> Option<PrefOverride> {
    if let Some(PrefOverride::Muted { chat_scoped: true }) = previous_override
        && item_pinned
        && item_pin_scope == Some("global")
    {
        return None;
    }
    Some(PrefOverride::Cleared)
}

pub fn api_route_path(route: &str, id: Option<&str>) -> Result<String, String> {
    let escaped = percent_encode_path_segment(id.unwrap_or_default());
    match route {
        "related" => Ok("/search/related".to_string()),
        "status" => Ok("/search/status".to_string()),
        "power_state" => Ok("/search/power-state".to_string()),
        "context_preferences" => Ok("/search/context-preferences".to_string()),
        "memory_insights" => Ok("/memories/insights".to_string()),
        "run_memory_sleep_pass" => Ok("/memories/insights/run".to_string()),
        "resolve_memory_insight" => Ok(format!("/memories/insights/{escaped}/resolve")),
        "workspace_search" => Ok("/search/workspace".to_string()),
        "source_settings" => Ok("/search/source-settings".to_string()),
        "reindex" => Ok("/search/reindex".to_string()),
        other => Err(format!("unknown search route: {other}")),
    }
}

#[derive(Deserialize)]
struct KindsReq {
    kinds: Vec<String>,
}

#[derive(Deserialize)]
struct ValueReq {
    value: String,
}

#[derive(Deserialize)]
struct ScoreReq {
    score: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PinStateReq {
    item_pinned: bool,
    #[serde(default)]
    item_pin_scope: Option<String>,
    #[serde(default)]
    pref_override: Option<PrefOverride>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClearScopesReq {
    #[serde(default)]
    item_pin_scope: Option<String>,
    #[serde(default)]
    pref_override: Option<PrefOverride>,
    chat_id: String,
}

#[derive(Deserialize)]
struct RouteReq {
    route: String,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeSrchSectionGroup {
    pub id: String,
    pub title: String,
    pub icon: String,
    pub indices: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PeSrchPrefOverride {
    Pinned { chat_scoped: bool },
    Muted { chat_scoped: bool },
    Cleared,
}

impl From<PeSrchPrefOverride> for PrefOverride {
    fn from(value: PeSrchPrefOverride) -> Self {
        match value {
            PeSrchPrefOverride::Pinned { chat_scoped } => PrefOverride::Pinned { chat_scoped },
            PeSrchPrefOverride::Muted { chat_scoped } => PrefOverride::Muted { chat_scoped },
            PeSrchPrefOverride::Cleared => PrefOverride::Cleared,
        }
    }
}

impl From<PrefOverride> for PeSrchPrefOverride {
    fn from(value: PrefOverride) -> Self {
        match value {
            PrefOverride::Pinned { chat_scoped } => PeSrchPrefOverride::Pinned { chat_scoped },
            PrefOverride::Muted { chat_scoped } => PeSrchPrefOverride::Muted { chat_scoped },
            PrefOverride::Cleared => PeSrchPrefOverride::Cleared,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeSrchPinState {
    pub is_pinned: bool,
    pub is_muted: bool,
    pub pin_scope_label: Option<String>,
    pub override_after_clearing: Option<PeSrchPrefOverride>,
}

#[uniffi::export]
pub fn pe_srch_route_path(route: String, id: Option<String>) -> Option<String> {
    api_route_path(&route, id.as_deref()).ok()
}

#[uniffi::export]
pub fn pe_srch_group_sections(kinds: Vec<String>) -> Vec<PeSrchSectionGroup> {
    group_sections(&kinds)
        .into_iter()
        .map(|s| PeSrchSectionGroup {
            id: s.id,
            title: s.title,
            icon: s.icon,
            indices: s.indices.into_iter().map(|i| i as u32).collect(),
        })
        .collect()
}

#[uniffi::export]
pub fn pe_srch_kind_display_name(kind: String) -> String {
    kind_display_name(&kind)
}

#[uniffi::export]
pub fn pe_srch_kind_icon(kind: String) -> String {
    kind_icon(&kind).to_string()
}

#[uniffi::export]
pub fn pe_srch_similarity_badge(score: f64) -> String {
    similarity_badge(score)
}

#[uniffi::export]
pub fn pe_srch_model_display_name(model: String) -> String {
    model_display_name(&model)
}

#[uniffi::export]
pub fn pe_srch_pin_state(
    item_pinned: bool,
    item_pin_scope: Option<String>,
    pref_override: Option<PeSrchPrefOverride>,
) -> PeSrchPinState {
    let raw_override = pref_override.map(PrefOverride::from);
    PeSrchPinState {
        is_pinned: is_pinned(item_pinned, raw_override.as_ref()),
        is_muted: is_muted(raw_override.as_ref()),
        pin_scope_label: pin_scope_label(
            item_pinned,
            item_pin_scope.as_deref(),
            raw_override.as_ref(),
        )
        .map(str::to_string),
        override_after_clearing: override_after_clearing(
            item_pinned,
            item_pin_scope.as_deref(),
            raw_override.as_ref(),
        )
        .map(PeSrchPrefOverride::from),
    }
}

#[uniffi::export]
pub fn pe_srch_clear_chat_scopes(
    item_pin_scope: Option<String>,
    pref_override: Option<PeSrchPrefOverride>,
    chat_id: String,
) -> Vec<Option<String>> {
    let raw_override = pref_override.map(PrefOverride::from);
    clear_chat_scopes(item_pin_scope.as_deref(), raw_override.as_ref(), &chat_id)
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "search.sections" => {
            let req: KindsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({ "sections": group_sections(&req.kinds) }))
                .map_err(|e| e.to_string())
        }
        "search.kind_display_name" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "name": kind_display_name(&req.value)
            }))
            .map_err(|e| e.to_string())
        }
        "search.kind_icon" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({ "icon": kind_icon(&req.value) }))
                .map_err(|e| e.to_string())
        }
        "search.similarity_badge" => {
            let req: ScoreReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let badge = req
                .score
                .map(similarity_badge)
                .unwrap_or_else(|| "0%".to_string());
            serde_json::to_string(&serde_json::json!({ "badge": badge })).map_err(|e| e.to_string())
        }
        "search.model_display_name" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "name": model_display_name(&req.value)
            }))
            .map_err(|e| e.to_string())
        }
        "search.pin_state" => {
            let req: PinStateReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "isPinned": is_pinned(req.item_pinned, req.pref_override.as_ref()),
                "isMuted": is_muted(req.pref_override.as_ref()),
                "pinScopeLabel": pin_scope_label(req.item_pinned, req.item_pin_scope.as_deref(), req.pref_override.as_ref()),
                "overrideAfterClearing": override_after_clearing(req.item_pinned, req.item_pin_scope.as_deref(), req.pref_override.as_ref()),
            }))
            .map_err(|e| e.to_string())
        }
        "search.clear_chat_scopes" => {
            let req: ClearScopesReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "scopes": clear_chat_scopes(req.item_pin_scope.as_deref(), req.pref_override.as_ref(), &req.chat_id)
            }))
            .map_err(|e| e.to_string())
        }
        "search.route_path" => {
            let req: RouteReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let path = api_route_path(&req.route, req.id.as_deref())?;
            serde_json::to_string(&serde_json::json!({ "path": path })).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown search op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_sections_and_formats_badges() {
        let kinds = vec![
            "chat".to_string(),
            "page".to_string(),
            "library".to_string(),
            "recording".to_string(),
        ];
        let sections = group_sections(&kinds);
        let ids: Vec<&str> = sections.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["page", "recording", "chat", "library"]);
        assert_eq!(sections[0].indices, vec![1]);
        assert_eq!(similarity_badge(0.824), "82%");
        assert_eq!(similarity_badge(1.2), "100%");
        assert_eq!(similarity_badge(f64::NAN), "0%");
        assert_eq!(model_display_name("apple-nl-en-v1"), "Apple On-Device NL");
        assert_eq!(model_display_name(""), "Local Index");
        assert_eq!(kind_display_name("recording"), "Recording");
        assert_eq!(kind_icon("sheet"), "tablecells");
    }

    #[test]
    fn handles_pin_and_mute_overrides() {
        assert!(is_pinned(true, None));
        assert_eq!(
            pin_scope_label(true, Some("global"), None),
            Some("All chats")
        );
        assert_eq!(clear_chat_scopes(Some("global"), None, "c1"), vec![None]);
        assert_eq!(
            clear_chat_scopes(Some("chat"), None, "c1"),
            vec![Some("c1".to_string())]
        );
        assert_eq!(
            clear_chat_scopes(None, None, "c1"),
            vec![Some("c1".to_string()), None]
        );
        assert!(!is_pinned(true, Some(&PrefOverride::Cleared)));

        let chat_mute = PrefOverride::Muted { chat_scoped: true };
        assert!(is_muted(Some(&chat_mute)));
        assert_eq!(
            override_after_clearing(true, Some("global"), Some(&chat_mute)),
            None
        );
        let global_mute = PrefOverride::Muted { chat_scoped: false };
        assert_eq!(
            override_after_clearing(true, Some("global"), Some(&global_mute)),
            Some(PrefOverride::Cleared)
        );
    }
}
