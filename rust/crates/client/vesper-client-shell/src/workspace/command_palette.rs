//! Command Palette query parsing, filtering, fuzzy/word matching, snippet highlighting,
//! ranking, scope resolution, recents, and panel geometry (`CommandPaletteLogic.swift`).

use regex::Regex;

pub const DEFAULT_WIDTH: f64 = 920.0;
pub const DEFAULT_HEIGHT: f64 = 520.0;
pub const MIN_WIDTH: f64 = 540.0;
pub const MIN_HEIGHT: f64 = 360.0;
pub const SCREEN_MARGIN: f64 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShWsCpRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsCpFilters {
    pub text: String,
    pub types: Vec<String>,
    pub status: Option<String>,
    pub tokens: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsCpKnowledgeQuery {
    pub text: String,
    pub tag: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsCpTextPart {
    pub text: String,
    pub is_match: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShWsCpScopeTarget {
    Knowledge,
    TypeTarget { target_type: String, label: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShWsCpPageContext {
    Artifact { id: String },
    Knowledge { id: String },
    Wiki { path: String },
    CustomApp { slug: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShWsCpShortcutAction {
    CommandPalette { scope: String },
    KnowledgeQuickSwitcher,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsCpLink {
    pub id: String,
    pub title: String,
    pub meta: Option<String>,
    pub href: String,
    pub kind: String,
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsCpLinkTargetInput {
    pub id: Option<String>,
    pub kind: String,
    pub artifact_type: Option<String>,
    pub title: String,
    pub path: Option<String>,
    pub display_id: Option<String>,
    pub href: Option<String>,
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShWsCpSearchHitInput {
    pub target_id: Option<String>,
    pub target_kind: String,
    pub target_title: String,
    pub target_href: Option<String>,
    pub target_anchor: Option<String>,
    pub score: f64,
    pub snippet: String,
    pub detail: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsCpMessageMatch {
    pub id: String,
    pub href: String,
    pub snippet: String,
    pub author: String,
    pub at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShWsCpChatMatch {
    pub id: String,
    pub title: String,
    pub href: String,
    pub persona: Option<String>,
    pub at: Option<String>,
    pub score: f64,
    pub titled: bool,
    pub messages: Vec<ShWsCpMessageMatch>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsCpFacet {
    pub value: String,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShWsCpGroupScoreInput {
    pub index: i64,
    pub best_score: f64,
}

fn filter_type_alias(value: &str) -> Option<&'static str> {
    match value {
        "page" | "pages" | "note" => Some("page"),
        "chat" | "chats" | "message" => Some("chat"),
        "people" | "person" | "persona" | "agent" => Some("people"),
        "memory" | "memories" => Some("memory"),
        "canvas" | "canvases" => Some("canvas"),
        "course" | "courses" | "learn" => Some("course"),
        "space" | "spaces" | "project" => Some("space"),
        "workflow" | "workflows" => Some("workflow"),
        "library" => Some("library"),
        "scheduled" | "schedule" => Some("scheduled"),
        "artifact" | "artifacts" => Some("artifact"),
        "app" | "apps" => Some("app"),
        _ => None,
    }
}

#[uniffi::export]
pub fn sh_ws_cp_panel_frame(
    preferred_width: f64,
    preferred_height: f64,
    window: Option<ShWsCpRect>,
    visible_screen: ShWsCpRect,
) -> ShWsCpRect {
    let max_w = MIN_WIDTH.max(visible_screen.width - 48.0);
    let max_h = MIN_HEIGHT.max(visible_screen.height - 80.0);
    let width = preferred_width.min(max_w);
    let height = preferred_height.min(max_h);

    let anchor = window.unwrap_or(visible_screen);
    let anchor_mid_x = anchor.x + anchor.width / 2.0;
    let anchor_max_y = anchor.y + anchor.height;

    let raw_x = anchor_mid_x - width / 2.0;
    let top_offset = (anchor.height * 0.12).min(104.0);
    let raw_y = anchor_max_y - top_offset - height;

    let min_x = visible_screen.x + SCREEN_MARGIN;
    let max_x = min_x.max(visible_screen.x + visible_screen.width - width - SCREEN_MARGIN);
    let min_y = visible_screen.y + SCREEN_MARGIN;
    let max_y = min_y.max(visible_screen.y + visible_screen.height - height - SCREEN_MARGIN);

    let x = raw_x.clamp(min_x, max_x);
    let y = raw_y.clamp(min_y, max_y);
    ShWsCpRect {
        x: x.floor(),
        y: y.floor(),
        width: width.floor(),
        height: height.floor(),
    }
}

#[uniffi::export]
pub fn sh_ws_cp_parse_filters(query: String) -> ShWsCpFilters {
    let mut types: Vec<String> = Vec::new();
    let mut status: Option<String> = None;
    let mut tokens: Vec<String> = Vec::new();
    let mut words: Vec<String> = Vec::new();

    let mut rest = query.trim();
    if let Some(after_at) = rest.strip_prefix('@') {
        types.push("people".to_string());
        rest = after_at.trim_start();
    }

    for word in rest.split_whitespace() {
        let lower = word.to_lowercase();
        if let Some(val) = lower
            .strip_prefix("is:")
            .or_else(|| lower.strip_prefix("in:"))
        {
            if let Some(t) = filter_type_alias(val) {
                let ts = t.to_string();
                if !types.contains(&ts) {
                    types.push(ts);
                }
                tokens.push(word.to_string());
                continue;
            }
        } else if let Some(val) = lower.strip_prefix("status:")
            && !val.is_empty()
        {
            status = Some(val.to_string());
            tokens.push(word.to_string());
            continue;
        }
        words.push(word.to_string());
    }

    ShWsCpFilters {
        text: words.join(" "),
        types,
        status,
        tokens,
    }
}

#[uniffi::export]
pub fn sh_ws_cp_is_knowledge_route(route: String) -> bool {
    route == "/knowledge"
        || route.starts_with("/knowledge/")
        || route.starts_with("/knowledge?")
        || route.starts_with("/wiki/")
}

#[uniffi::export]
pub fn sh_ws_cp_plain_excerpt(md: String, max_length: i64) -> String {
    let mut text = md;
    let rules: &[(&str, &str)] = &[
        (r"(?s)```.*?(?:```|$)", " "),
        (r"!\[[^\]]*\]\([^)]*\)|!\[\[[^\]]*\]\]", " "),
        (r"\[\[(?:[^\]|]*\|)?([^\]]*)\]\]", "$1"),
        (r"\[([^\]]*)\]\([^)]*\)", "$1"),
        (r"(?s)^---\n.*?\n---\n", " "),
        (r"(?m)^\s{0,3}(#{1,6}|>|[-*+]|\d+\.)\s+", ""),
        (r"[*_`~]+", ""),
        (r"\s+", " "),
    ];
    for &(pat, rep) in rules {
        if let Ok(re) = Regex::new(pat) {
            text = re.replace_all(&text, rep).into_owned();
        }
    }
    let trimmed = text.trim();
    let max_len = max_length.max(0) as usize;
    if max_len <= 1 || trimmed.chars().count() <= max_len {
        return trimmed.to_string();
    }
    let prefix: String = trimmed.chars().take(max_len - 1).collect();
    format!("{}\u{2026}", prefix.trim_end())
}

#[uniffi::export]
pub fn sh_ws_cp_starts_words(text: String, query: String) -> bool {
    let hay_lower = text.to_lowercase();
    let hay: Vec<&str> = hay_lower.split_whitespace().collect();
    let q_lower = query.to_lowercase();
    let want: Vec<&str> = q_lower.split_whitespace().collect();
    !want.is_empty() && want.iter().all(|w| hay.iter().any(|h| h.starts_with(w)))
}

#[uniffi::export]
pub fn sh_ws_cp_type_of(kind: String, artifact_type: Option<String>) -> String {
    match kind.as_str() {
        "chat" => "chat",
        "memory" => "memory",
        "canvas" => "canvas",
        "course" => "course",
        "space" => "space",
        "workflow" => "workflow",
        "library" => "library",
        "scheduled" => "scheduled",
        "agent" | "persona" => "people",
        _ => {
            if artifact_type.as_deref() == Some("note") {
                "page"
            } else {
                "artifact"
            }
        }
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_filters_and_tokens() {
        let people = sh_ws_cp_parse_filters("@meow".into());
        assert_eq!(people.types, vec!["people"]);
        assert_eq!(people.text, "meow");

        let status = sh_ws_cp_parse_filters("is:chat status:in_progress palette".into());
        assert_eq!(status.types, vec!["chat"]);
        assert_eq!(status.status.as_deref(), Some("in_progress"));
        assert_eq!(status.text, "palette");
        assert_eq!(status.tokens, vec!["is:chat", "status:in_progress"]);
    }

    #[test]
    fn snippets_matches_and_plain_excerpt() {
        let excerpt = sh_ws_cp_plain_excerpt(
            "# Heading\n\nCheck **bold** [[Foo|Bar]] and `code`.".into(),
            30,
        );
        assert_eq!(excerpt, "Heading Check bold Bar and co\u{2026}");
    }

    #[test]
    fn panel_frame_and_contrast() {
        let screen = ShWsCpRect {
            x: 0.0,
            y: 0.0,
            width: 1728.0,
            height: 1080.0,
        };
        let window = ShWsCpRect {
            x: 100.0,
            y: 80.0,
            width: 1440.0,
            height: 900.0,
        };
        let frame = sh_ws_cp_panel_frame(DEFAULT_WIDTH, DEFAULT_HEIGHT, Some(window), screen);
        assert_eq!(frame.width, 920.0);
        assert_eq!(frame.height, 520.0);
        assert!(((frame.x + frame.width / 2.0) - 820.0).abs() <= 1.0);
    }
}
