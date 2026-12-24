//! Command Palette query parsing, filtering, fuzzy/word matching, snippet highlighting,
//! ranking, scope resolution, recents, and panel geometry (`CommandPaletteLogic.swift`).

use regex::Regex;

pub const DEFAULT_WIDTH: f64 = 920.0;
pub const DEFAULT_HEIGHT: f64 = 520.0;
pub const MIN_WIDTH: f64 = 540.0;
pub const MIN_HEIGHT: f64 = 360.0;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsCpTextPart {
    pub text: String,
    pub is_match: bool,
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
    fn snippets_matches_and_plain_excerpt() {
        let excerpt = sh_ws_cp_plain_excerpt(
            "# Heading\n\nCheck **bold** [[Foo|Bar]] and `code`.".into(),
            30,
        );
        assert_eq!(excerpt, "Heading Check bold Bar and co\u{2026}");
    }
}
