//! Command Palette query parsing, filtering, fuzzy/word matching, snippet highlighting,
//! ranking, scope resolution, recents, and panel geometry (`CommandPaletteLogic.swift`).

use crate::shell::workspace::apps_and_setup::sh_ws_apps_validate_slug;
use regex::Regex;
use std::collections::HashMap;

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

fn type_label(t: &str) -> &'static str {
    match t {
        "page" => "Pages",
        "chat" => "Chats",
        "people" => "People",
        "memory" => "Memories",
        "canvas" => "Canvases",
        "course" => "Courses",
        "space" => "Spaces",
        "workflow" => "Workflows",
        "library" => "Library",
        "scheduled" => "Scheduled",
        "artifact" => "Artifacts",
        "app" => "Apps",
        _ => "Artifacts",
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
pub fn sh_ws_cp_remove_token(query: String, token: String) -> String {
    query
        .split_whitespace()
        .filter(|&w| w != token)
        .collect::<Vec<_>>()
        .join(" ")
}

#[uniffi::export]
pub fn sh_ws_cp_strip_type_filters(query: String) -> String {
    let mut q = query.trim();
    if let Some(rest) = q.strip_prefix('@').or_else(|| q.strip_prefix('#')) {
        q = rest.trim_start();
    }
    q.split_whitespace()
        .filter(|w| {
            let lower = w.to_lowercase();
            if let Some(val) = lower
                .strip_prefix("is:")
                .or_else(|| lower.strip_prefix("in:"))
            {
                return filter_type_alias(val).is_none();
            }
            true
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[uniffi::export]
pub fn sh_ws_cp_ticket_key_from(query: String, project: Option<String>) -> Option<String> {
    let text = query.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(proj) = project
        && !proj.is_empty()
        && text.chars().all(|c| c.is_ascii_digit())
    {
        return Some(format!("{}-{text}", proj.to_uppercase()));
    }
    let parts: Vec<&str> = text.split('-').collect();
    if parts.len() != 2 {
        return None;
    }
    let (prefix, num) = (parts[0], parts[1]);
    let first_ok = prefix
        .chars()
        .next()
        .map(|c| c.is_alphabetic())
        .unwrap_or(false);
    if !first_ok
        || !prefix.chars().all(|c| c.is_alphanumeric())
        || num.is_empty()
        || !num.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some(format!("{}-{num}", prefix.to_uppercase()))
}

#[uniffi::export]
pub fn sh_ws_cp_parse_knowledge_query(raw: String) -> ShWsCpKnowledgeQuery {
    let trimmed = raw.trim();
    let Some(after_hash) = trimmed.strip_prefix('#') else {
        return ShWsCpKnowledgeQuery {
            text: trimmed.to_string(),
            tag: String::new(),
        };
    };
    let mut split = after_hash.splitn(2, char::is_whitespace);
    let tag = split.next().unwrap_or("").to_string();
    let text = split.next().unwrap_or("").trim().to_string();
    ShWsCpKnowledgeQuery { text, tag }
}

#[uniffi::export]
pub fn sh_ws_cp_knowledge_folder(path: String) -> String {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() <= 1 {
        "Top level".to_string()
    } else {
        parts[..parts.len() - 1].join(" / ")
    }
}

#[uniffi::export]
pub fn sh_ws_cp_step_chip(current: Option<String>, back: bool) -> Option<String> {
    let order: &[Option<&str>] = &[
        None,
        Some("page"),
        Some("chat"),
        Some("space"),
        Some("people"),
        Some("workflow"),
    ];
    let idx = order
        .iter()
        .position(|&o| o == current.as_deref())
        .unwrap_or(0);
    let next = if back {
        (idx + order.len() - 1) % order.len()
    } else {
        (idx + 1) % order.len()
    };
    order[next].map(|s| s.to_string())
}

#[uniffi::export]
pub fn sh_ws_cp_step_knowledge_kind(current: Option<String>, back: bool) -> Option<String> {
    let order: &[Option<&str>] = &[
        None,
        Some("document"),
        Some("sheet"),
        Some("deck"),
        Some("design"),
    ];
    let idx = order
        .iter()
        .position(|&o| o == current.as_deref())
        .unwrap_or(0);
    let next = if back {
        (idx + order.len() - 1) % order.len()
    } else {
        (idx + 1) % order.len()
    };
    order[next].map(|s| s.to_string())
}

fn matches_prefix(path: &str, prefix: &str) -> bool {
    path == prefix || (path.starts_with(prefix) && path.as_bytes().get(prefix.len()) == Some(&b'/'))
}

#[uniffi::export]
pub fn sh_ws_cp_is_knowledge_route(route: String) -> bool {
    route == "/knowledge"
        || route.starts_with("/knowledge/")
        || route.starts_with("/knowledge?")
        || route.starts_with("/wiki/")
}

#[uniffi::export]
pub fn sh_ws_cp_resolve_shortcut(shortcut: String, route: Option<String>) -> ShWsCpShortcutAction {
    match shortcut.as_str() {
        "scopedCommandPalette" => ShWsCpShortcutAction::CommandPalette {
            scope: "page".into(),
        },
        "quickSwitcher" => {
            if let Some(r) = route
                && sh_ws_cp_is_knowledge_route(r)
            {
                return ShWsCpShortcutAction::KnowledgeQuickSwitcher;
            }
            ShWsCpShortcutAction::CommandPalette {
                scope: "knowledge".into(),
            }
        }
        _ => ShWsCpShortcutAction::CommandPalette {
            scope: "all".into(),
        },
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex_str, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

fn parse_query_items(raw: &str) -> HashMap<String, String> {
    let stripped = raw.strip_prefix('?').unwrap_or(raw);
    let mut out = HashMap::new();
    if stripped.is_empty() {
        return out;
    }
    for pair in stripped.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        out.insert(percent_decode(k), percent_decode(v));
    }
    out
}

#[uniffi::export]
pub fn sh_ws_cp_page_scope(raw_path: String, search: Option<String>) -> Option<ShWsCpScopeTarget> {
    let (path, inline_q) = match raw_path.split_once('?') {
        Some((p, q)) => (p, q),
        None => (raw_path.as_str(), ""),
    };
    let q = search.as_deref().unwrap_or(inline_q);
    let query_items = parse_query_items(q);

    let knowledge_prefixes = [
        "/knowledge",
        "/wiki",
        "/sheets",
        "/apps/docs",
        "/apps/slides",
        "/apps/designs",
        "/apps/sheets",
    ];
    if knowledge_prefixes.iter().any(|p| matches_prefix(path, p)) {
        return Some(ShWsCpScopeTarget::Knowledge);
    }

    if matches_prefix(path, "/settings") {
        let section = query_items.get("section").map(String::as_str);
        if matches!(section, Some("personas") | Some("persona"))
            || query_items.contains_key("persona")
        {
            return Some(ShWsCpScopeTarget::TypeTarget {
                target_type: "people".into(),
                label: "People".into(),
            });
        }
    }

    let type_prefixes = [
        ("/chat", "chat"),
        ("/personas", "people"),
        ("/workflows", "workflow"),
        ("/library", "library"),
        ("/scheduled", "scheduled"),
        ("/learn", "course"),
        ("/spaces", "space"),
        ("/artifacts", "artifact"),
        ("/apps", "app"),
    ];
    for (prefix, t) in type_prefixes {
        if matches_prefix(path, prefix) {
            return Some(ShWsCpScopeTarget::TypeTarget {
                target_type: t.into(),
                label: type_label(t).into(),
            });
        }
    }
    None
}

fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &ch) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

#[uniffi::export]
pub fn sh_ws_cp_page_context(raw_path: String) -> Option<ShWsCpPageContext> {
    let path = raw_path.split('?').next().unwrap_or(&raw_path);
    if let Some(id) = path.strip_prefix("/artifacts/")
        && is_uuid(id)
    {
        return Some(ShWsCpPageContext::Artifact { id: id.to_string() });
    }
    if let Some(rest) = path.strip_prefix("/knowledge/") {
        let first_seg = rest.split('/').next().unwrap_or("");
        if is_uuid(first_seg) {
            return Some(ShWsCpPageContext::Knowledge {
                id: first_seg.to_string(),
            });
        }
    }
    if let Some(rest) = path.strip_prefix("/wiki/")
        && !rest.is_empty()
    {
        let decoded: Vec<String> = rest
            .split('/')
            .filter(|s| !s.is_empty())
            .map(percent_decode)
            .collect();
        return Some(ShWsCpPageContext::Wiki {
            path: decoded.join("/"),
        });
    }
    if let Some(rest) = path.strip_prefix("/apps/") {
        let trimmed = rest.strip_suffix('/').unwrap_or(rest);
        if !trimmed.contains('/') {
            let slug = percent_decode(trimmed);
            if sh_ws_apps_validate_slug(slug.clone()).is_none() {
                return Some(ShWsCpPageContext::CustomApp { slug });
            }
        }
    }
    None
}

#[uniffi::export]
pub fn sh_ws_cp_project_of_key(key: String) -> String {
    match key.rfind('-') {
        Some(idx) => key[..idx].to_string(),
        None => key,
    }
}

#[uniffi::export]
pub fn sh_ws_cp_project_from_route(path: String, search: Option<String>) -> Option<String> {
    let inline_q = path.split_once('?').map(|(_, q)| q).unwrap_or("");
    let q = search.as_deref().unwrap_or(inline_q);
    let items = parse_query_items(q);
    items.get("project").filter(|s| !s.is_empty()).cloned()
}

fn encode_query_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b':') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

#[uniffi::export]
pub fn sh_ws_cp_attach_query(
    project: Option<String>,
    kind: String,
    id_or_key: String,
    title: Option<String>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(proj) = project
        && !proj.is_empty()
    {
        parts.push(format!("project={}", encode_query_component(&proj)));
    }
    parts.push(format!(
        "attach={}",
        encode_query_component(&format!("{kind}:{id_or_key}"))
    ));
    if let Some(t) = title
        && !t.is_empty()
    {
        parts.push(format!("attach_title={}", encode_query_component(&t)));
    }
    parts.join("&")
}

#[uniffi::export]
pub fn sh_ws_cp_snippet_parts(snippet: String) -> Vec<ShWsCpTextPart> {
    let mut cleaned = snippet;
    if let Ok(re) = Regex::new(r"\[\[(?:[^\]|]*\|)?([^\]]*)\]\]") {
        cleaned = re.replace_all(&cleaned, "$1").into_owned();
    }
    cleaned = cleaned.replace("[[", "").replace("]]", "");

    let mut out: Vec<ShWsCpTextPart> = Vec::new();
    let mut rest = cleaned.as_str();
    while !rest.is_empty() {
        let Some(open_pos) = rest.find('\u{00AB}') else {
            out.push(ShWsCpTextPart {
                text: rest.to_string(),
                is_match: false,
            });
            break;
        };
        if open_pos > 0 {
            out.push(ShWsCpTextPart {
                text: rest[..open_pos].to_string(),
                is_match: false,
            });
        }
        let after_open = &rest[open_pos + '\u{00AB}'.len_utf8()..];
        let Some(close_pos) = after_open.find('\u{00BB}') else {
            out.push(ShWsCpTextPart {
                text: rest[open_pos..].to_string(),
                is_match: false,
            });
            break;
        };
        let hit = &after_open[..close_pos];
        if !hit.is_empty() {
            out.push(ShWsCpTextPart {
                text: hit.to_string(),
                is_match: true,
            });
        }
        rest = &after_open[close_pos + '\u{00BB}'.len_utf8()..];
    }
    out
}

#[uniffi::export]
pub fn sh_ws_cp_match_parts(text: String, query: String) -> Vec<ShWsCpTextPart> {
    let mut words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() || text.is_empty() {
        return if text.is_empty() {
            vec![]
        } else {
            vec![ShWsCpTextPart {
                text,
                is_match: false,
            }]
        };
    }
    words.sort_by_key(|a| std::cmp::Reverse(a.chars().count()));
    let escaped: Vec<String> = words.into_iter().map(regex::escape).collect();
    let pattern = format!("(?i)({})", escaped.join("|"));
    let Ok(re) = Regex::new(&pattern) else {
        return vec![ShWsCpTextPart {
            text,
            is_match: false,
        }];
    };

    let mut out = Vec::new();
    let mut cursor = 0;
    for m in re.find_iter(&text) {
        if m.start() > cursor {
            out.push(ShWsCpTextPart {
                text: text[cursor..m.start()].to_string(),
                is_match: false,
            });
        }
        if m.end() > m.start() {
            out.push(ShWsCpTextPart {
                text: text[m.start()..m.end()].to_string(),
                is_match: true,
            });
        }
        cursor = m.end();
    }
    if cursor < text.len() {
        out.push(ShWsCpTextPart {
            text: text[cursor..].to_string(),
            is_match: false,
        });
    }
    out
}

#[uniffi::export]
pub fn sh_ws_cp_found_in_body(snippet: String, title: String) -> bool {
    let matches: Vec<ShWsCpTextPart> = sh_ws_cp_snippet_parts(snippet)
        .into_iter()
        .filter(|p| p.is_match)
        .collect();
    if matches.is_empty() {
        return false;
    }
    let lower_title = title.to_lowercase();
    !matches
        .iter()
        .any(|p| lower_title.contains(&p.text.to_lowercase()))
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
pub fn sh_ws_cp_matches_words(text: String, query: String) -> bool {
    let hay = text.to_lowercase();
    let q = query.to_lowercase();
    q.split_whitespace().all(|term| hay.contains(term))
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
pub fn sh_ws_cp_rank_persona_indices(names: Vec<String>, query: String) -> Vec<i64> {
    let q_owned = query.trim().to_lowercase();
    let mut q = q_owned.as_str();
    for prefix in ["chat with ", "talk to ", "chat "] {
        if let Some(rest) = q.strip_prefix(prefix) {
            q = rest.trim_start();
            break;
        }
    }
    if q.is_empty() {
        return vec![];
    }
    let mut ranked: Vec<(i32, usize)> = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let n = name.to_lowercase();
        let rank = if n == q {
            0
        } else if n.starts_with(q) {
            1
        } else if sh_ws_cp_starts_words(n, q.to_string()) {
            2
        } else {
            continue;
        };
        ranked.push((rank, i));
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    ranked.into_iter().map(|(_, i)| i as i64).collect()
}

#[uniffi::export]
pub fn sh_ws_cp_filter_app_indices(searchables: Vec<String>, query: String) -> Vec<i64> {
    let q_owned = query.trim().to_lowercase();
    let mut q = q_owned.as_str();
    for prefix in ["open ", "go to "] {
        if let Some(rest) = q.strip_prefix(prefix) {
            q = rest.trim_start();
            break;
        }
    }
    if q.is_empty() {
        return vec![];
    }
    searchables
        .iter()
        .enumerate()
        .filter(|(_, s)| sh_ws_cp_starts_words(format!("{s} apps"), q.to_string()))
        .map(|(i, _)| i as i64)
        .collect()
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

#[uniffi::export]
pub fn sh_ws_cp_type_counts(counts: HashMap<String, i64>) -> HashMap<String, i64> {
    let specs: &[(&str, &[&str])] = &[
        ("page", &["page"]),
        ("chat", &["chat"]),
        ("space", &["space"]),
        ("people", &["persona", "agent"]),
        ("workflow", &["workflow"]),
        ("memory", &["memory"]),
        ("canvas", &["canvas"]),
        ("course", &["course"]),
        ("library", &["library"]),
        ("scheduled", &["scheduled"]),
        ("artifact", &["artifact"]),
    ];
    let mut out = HashMap::new();
    for &(t, kinds) in specs {
        let n: i64 = kinds.iter().map(|&k| *counts.get(k).unwrap_or(&0)).sum();
        if n > 0 {
            out.insert(t.to_string(), n);
        }
    }
    out
}

#[uniffi::export]
pub fn sh_ws_cp_link_from_target(target: ShWsCpLinkTargetInput) -> Option<ShWsCpLink> {
    let href = target.href.filter(|s| !s.is_empty())?;
    let t = sh_ws_cp_type_of(target.kind.clone(), target.artifact_type.clone());
    let is_page = t == "page";
    let label = type_label(&t);
    let title = if is_page {
        target
            .path
            .filter(|p| !p.is_empty())
            .unwrap_or(target.title)
    } else {
        target.title
    };
    let meta = if is_page {
        "page".to_string()
    } else if let Some(did) = target.display_id.filter(|s| !s.is_empty()) {
        did
    } else if let Some(at) = target.artifact_type {
        at
    } else if target.kind == "agent" || target.kind == "persona" {
        "persona".to_string()
    } else {
        label.to_lowercase()
    };
    Some(ShWsCpLink {
        id: target.id.unwrap_or_else(|| href.clone()),
        title,
        meta: Some(meta),
        href,
        kind: label.to_string(),
        status: target.status,
    })
}

#[uniffi::export]
pub fn sh_ws_cp_group_chats(hits: Vec<ShWsCpSearchHitInput>) -> Vec<ShWsCpChatMatch> {
    let mut order: Vec<String> = Vec::new();
    let mut by_id: HashMap<String, ShWsCpChatMatch> = HashMap::new();

    for hit in hits {
        if hit.target_kind != "chat" {
            continue;
        }
        let Some(id) = hit.target_id.filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(href) = hit.target_href.filter(|s| !s.is_empty()) else {
            continue;
        };
        if !by_id.contains_key(&id) {
            order.push(id.clone());
        }
        let entry = by_id.entry(id.clone()).or_insert_with(|| ShWsCpChatMatch {
            id: id.clone(),
            title: if hit.target_title.is_empty() {
                "Untitled chat".to_string()
            } else {
                hit.target_title.clone()
            },
            href: format!("/chat/{id}"),
            persona: None,
            at: None,
            score: hit.score,
            titled: false,
            messages: vec![],
        });
        if hit.score > entry.score {
            entry.score = hit.score;
        }
        if let Some(anchor) = hit.target_anchor.filter(|s| !s.is_empty()) {
            let author = hit.detail.clone().unwrap_or_default();
            entry.messages.push(ShWsCpMessageMatch {
                id: anchor,
                href,
                snippet: hit.snippet,
                author,
                at: hit.updated_at.clone(),
            });
            if entry.persona.is_none()
                && let Some(ref d) = hit.detail
                && !d.is_empty()
                && d != "You"
            {
                entry.persona = Some(d.clone());
            }
        } else {
            entry.titled = true;
            entry.href = href;
            if let Some(ref d) = hit.detail
                && !d.is_empty()
            {
                entry.persona = Some(d.clone());
            }
            if let Some(ref at) = hit.updated_at {
                entry.at = Some(at.clone());
            }
        }
        if entry.at.is_none()
            && let Some(at) = hit.updated_at
        {
            entry.at = Some(at);
        }
    }

    order
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .collect()
}

#[uniffi::export]
pub fn sh_ws_cp_rank_group_order(mut groups: Vec<ShWsCpGroupScoreInput>) -> Vec<i64> {
    groups.sort_by(|a, b| {
        if a.best_score != b.best_score {
            b.best_score.total_cmp(&a.best_score)
        } else {
            a.index.cmp(&b.index)
        }
    });
    groups.into_iter().map(|g| g.index).collect()
}

#[uniffi::export]
pub fn sh_ws_cp_facets(values: Vec<Option<String>>) -> Vec<ShWsCpFacet> {
    let mut counts: HashMap<String, i64> = HashMap::new();
    for v in values.into_iter().flatten() {
        if !v.is_empty() {
            *counts.entry(v).or_insert(0) += 1;
        }
    }
    let mut out: Vec<ShWsCpFacet> = counts
        .into_iter()
        .map(|(value, count)| ShWsCpFacet { value, count })
        .collect();
    out.sort_by(|a, b| {
        if a.count != b.count {
            b.count.cmp(&a.count)
        } else {
            a.value.to_lowercase().cmp(&b.value.to_lowercase())
        }
    });
    out
}

#[uniffi::export]
pub fn sh_ws_cp_push_recent(
    list: Vec<ShWsCpLink>,
    item: ShWsCpLink,
    max_count: i64,
) -> Vec<ShWsCpLink> {
    let cap = max_count.max(0) as usize;
    let mut out = Vec::with_capacity(cap.min(list.len() + 1));
    let href = item.href.clone();
    out.push(item);
    for existing in list {
        if existing.href != href {
            out.push(existing);
        }
    }
    out.truncate(cap);
    out
}

#[uniffi::export]
pub fn sh_ws_cp_prefers_light_text(hex: String) -> bool {
    let s = hex.trim();
    if !s.starts_with('#') || (s.len() != 7 && s.len() != 9) {
        return true;
    }
    let hex_part = &s[1..7];
    let (Ok(r), Ok(g), Ok(b)) = (
        u8::from_str_radix(&hex_part[0..2], 16),
        u8::from_str_radix(&hex_part[2..4], 16),
        u8::from_str_radix(&hex_part[4..6], 16),
    ) else {
        return true;
    };
    let lin = |c: u8| -> f64 {
        let v = (c as f64) / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let lum = 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
    lum < 0.45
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

        assert_eq!(
            sh_ws_cp_strip_type_filters("@ is:people status:open alice".into()),
            "status:open alice"
        );
    }

    #[test]
    fn snippets_matches_and_plain_excerpt() {
        let parts = sh_ws_cp_match_parts("Native Swift screens".into(), "swift native".into());
        assert_eq!(parts.len(), 4);
        assert!(parts[0].is_match && !parts[1].is_match && parts[2].is_match);

        let snip = sh_ws_cp_snippet_parts(
            "See [[docs/Native|Native App]] for \u{00AB}SwiftUI\u{00BB} details".into(),
        );
        assert_eq!(snip[0].text, "See Native App for ");
        assert_eq!(snip[1].text, "SwiftUI");
        assert!(snip[1].is_match);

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

        assert!(sh_ws_cp_prefers_light_text("#0a84ff".into()));
        assert!(!sh_ws_cp_prefers_light_text("#fabd2f".into()));
    }
}
