//! Settings URL route resolution and sidebar keyword filtering (`SettingsRouteResolver.swift`).

use std::collections::HashMap;

/// Resolved settings destination pane and contextual parameters.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetSettingsDestination {
    pub pane: String,
    pub persona_id: Option<String>,
    pub memory_focus_id: Option<String>,
    pub secrets_tab: String,
    pub secret_id: Option<String>,
    pub space_id: Option<String>,
    pub anchor: Option<String>,
    pub runner_run_id: Option<String>,
}

impl ShSetSettingsDestination {
    fn pane(pane: &str) -> Self {
        Self {
            pane: pane.to_string(),
            persona_id: None,
            memory_focus_id: None,
            secrets_tab: "provider".to_string(),
            secret_id: None,
            space_id: None,
            anchor: None,
            runner_run_id: None,
        }
    }
}

fn simple_web_section(s: &str) -> Option<&'static str> {
    match s {
        "you" => Some("you"),
        "appearance" => Some("appearance"),
        "prompt-templates" | "templates" => Some("prompt-templates"),
        "connectors" => Some("connectors"),
        "mail" => Some("mail"),
        "calendar" | "reminders" => Some("calendar"),
        "messaging-bridge" => Some("messaging-bridge"),
        "local-models" => Some("local-models"),
        "repositories" => Some("repositories"),
        "runners" => Some("runners"),
        "sign-in" => Some("sign-in"),
        "backup" | "backups" => Some("backups"),
        _ => None,
    }
}

fn mac_section(s: &str) -> Option<&'static str> {
    match s {
        "general" => Some("general"),
        "notifications" => Some("notifications"),
        "shortcuts" => Some("shortcuts"),
        "files" => Some("files"),
        "workspaces" => Some("workspaces"),
        "power" => Some("power"),
        "backups" => Some("backups"),
        "security" => Some("security"),
        "companion" => Some("companion"),
        "updates" => Some("updates"),
        _ => None,
    }
}

fn filter_keywords_for(pane: &str) -> Option<&'static str> {
    match pane {
        "you" => Some("profile account name email avatar bio about"),
        "appearance" => {
            Some("theme dark light mode font text size palette colors harness activity")
        }
        "memory" => Some(
            "memories recall sources local only cloud privacy excluded folders mailboxes facts import export forget everything",
        ),
        "prompt-templates" => {
            Some("prompt templates slash commands macros snippets clipboard variables")
        }
        "personas" => Some(
            "personas models roles permissions capabilities reasoning effort code mode svg image engine chat switcher follow-up prompts",
        ),
        "secrets" => Some(
            "provider credentials api secrets keys tokens oauth anthropic openai google github ssh pat",
        ),
        "connectors" => Some("mcp servers tools policies allow ask off oauth integration"),
        "calendar" => Some(
            "calendar reminders caldav eventkit apple sync icloud fastmail nextcloud events schedule",
        ),
        "messaging-bridge" => {
            Some("messaging bridge imessage signal sms triage allowlist quiet hours alerts mobile")
        }
        "repositories" => Some("repos github owners organizations presets discovery"),
        "companion" => Some("iphone ios mobile companion tailscale lan qr pair remote"),
        "workspace" => Some(
            "setup checklist encryption secrets_key image engine generation codex antigravity media providers music video omni tts voice speech lyria gemini compaction compact auto-compact rollover context window token cap threshold",
        ),
        "local-models" => Some(
            "local offline ollama mlx lmstudio apple intelligence foundation models privacy lock deep default fast fallback background",
        ),
        "runners" => Some(
            "automatic subagent model tier routing deep standard fast claude code codex antigravity parent effort runner backends microvm docker fake concurrency slots host folders environment test",
        ),
        "spaces" => Some("space memory isolation instructions"),
        "sign-in" => Some("password authentication login browser session"),
        "backups" => Some(
            "export archive zip migrate move restore instance encrypt encryption password time machine",
        ),
        "general" => Some("menu bar dock login launch layout tabs"),
        "notifications" => Some("alerts sound quiet hours approvals"),
        "shortcuts" => Some("hotkey keyboard quick capture screenshot show hide"),
        "files" => Some("dock drop deep links universal links"),
        "workspaces" => Some("workspaces terminal editor ghostty iterm vscode zed external apps"),
        "power" => Some("sleep battery thermal quit stack postgres runner slots"),
        "security" => Some("touch id biometric sign-in"),
        "updates" => Some("auto check feed version update install notarized"),
        _ => None,
    }
}

const ALL_PANES: &[&str] = &[
    "you",
    "appearance",
    "memory",
    "prompt-templates",
    "personas",
    "secrets",
    "connectors",
    "mail",
    "calendar",
    "messaging-bridge",
    "repositories",
    "workspace",
    "local-models",
    "runners",
    "spaces",
    "sign-in",
    "general",
    "notifications",
    "shortcuts",
    "files",
    "workspaces",
    "power",
    "backups",
    "security",
    "companion",
    "updates",
];

#[uniffi::export]
pub fn sh_set_route_filter_keywords() -> HashMap<String, String> {
    let mut map = HashMap::new();
    for &p in ALL_PANES {
        if let Some(kw) = filter_keywords_for(p) {
            map.insert(p.to_string(), kw.to_string());
        }
    }
    map
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

type ParsedUrlParts = (String, Vec<(String, String)>, String);

fn parse_url_parts(raw: &str) -> Option<ParsedUrlParts> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (before_hash, hash) = match trimmed.split_once('#') {
        Some((a, b)) => (a, b.to_string()),
        None => (trimmed, String::new()),
    };
    let (before_query, query_str) = match before_hash.split_once('?') {
        Some((a, b)) => (a, Some(b)),
        None => (before_hash, None),
    };
    let path_raw = if let Some(sep) = before_query.find("://") {
        let after_scheme = &before_query[sep + 3..];
        match after_scheme.find('/') {
            Some(slash) => &after_scheme[slash..],
            None => "/",
        }
    } else if before_query.starts_with('/') {
        before_query
    } else {
        return None;
    };

    let mut path = percent_decode(path_raw);
    if path.len() > 1 {
        while path.len() > 1 && path.ends_with('/') {
            path.pop();
        }
    }

    let mut items = Vec::new();
    if let Some(qs) = query_str {
        for pair in qs.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (k, v) = match pair.split_once('=') {
                Some((k, v)) => (percent_decode(k), percent_decode(v)),
                None => (percent_decode(pair), String::new()),
            };
            items.push((k, v));
        }
    }
    Some((path, items, hash))
}

fn query_value<'a>(name: &str, items: &'a [(String, String)]) -> Option<&'a str> {
    items
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

fn non_empty(s: Option<&str>) -> Option<String> {
    s.filter(|v| !v.is_empty()).map(String::from)
}

fn normalize_hash(hash: &str) -> String {
    let stripped = hash.strip_prefix('#').unwrap_or(hash);
    percent_decode(stripped).to_lowercase()
}

fn resolve_customization(items: &[(String, String)]) -> ShSetSettingsDestination {
    if let Some(space) = non_empty(query_value("space", items)) {
        let mut d = ShSetSettingsDestination::pane("spaces");
        d.space_id = Some(space);
        return d;
    }
    if let Some(who) = non_empty(query_value("who", items)) {
        return match who.as_str() {
            "person" => ShSetSettingsDestination::pane("you"),
            "personas" => ShSetSettingsDestination::pane("personas"),
            "connectors" => ShSetSettingsDestination::pane("connectors"),
            "secrets" => {
                let mut d = ShSetSettingsDestination::pane("secrets");
                d.secrets_tab = "api".into();
                d.secret_id = non_empty(query_value("secret", items));
                d
            }
            _ => {
                let mut d = ShSetSettingsDestination::pane("personas");
                d.persona_id = Some(who);
                d
            }
        };
    }
    let mut d = ShSetSettingsDestination::pane("memory");
    d.memory_focus_id = non_empty(query_value("id", items));
    d
}

fn resolve_settings_query(
    items: &[(String, String)],
    hash: &str,
    forced_section: Option<&str>,
) -> ShSetSettingsDestination {
    let norm_hash = normalize_hash(hash);
    let section = forced_section.or_else(|| query_value("section", items));

    if let Some(section) = section.filter(|s| !s.is_empty()) {
        if let Some(pane) = simple_web_section(section) {
            let mut d = ShSetSettingsDestination::pane(pane);
            if pane == "runners" {
                d.runner_run_id = non_empty(query_value("run_id", items));
            }
            return d;
        }
        if let Some(pane) = mac_section(section) {
            return ShSetSettingsDestination::pane(pane);
        }
        if section == "memory" {
            let mut d = ShSetSettingsDestination::pane("memory");
            d.memory_focus_id = non_empty(query_value("id", items))
                .or_else(|| non_empty(query_value("focus", items)));
            return d;
        }
        if section == "personas" {
            let mut d = ShSetSettingsDestination::pane("personas");
            d.persona_id = non_empty(query_value("persona", items));
            return d;
        }
        if section == "persona" {
            let mut d = ShSetSettingsDestination::pane("personas");
            d.persona_id = non_empty(query_value("persona", items))
                .or_else(|| non_empty(query_value("id", items)));
            return d;
        }
        if section == "secrets" {
            let secret_id = non_empty(query_value("secret", items));
            let tab = query_value("tab", items);
            let secrets_tab =
                if tab == Some("api") || (secret_id.is_some() && tab != Some("provider")) {
                    "api"
                } else {
                    "provider"
                };
            let mut d = ShSetSettingsDestination::pane("secrets");
            d.secrets_tab = secrets_tab.into();
            d.secret_id = secret_id;
            return d;
        }
        if section == "workspace" {
            let mut d = ShSetSettingsDestination::pane("workspace");
            if norm_hash == "images" || norm_hash == "media" {
                d.anchor = Some(norm_hash);
            }
            return d;
        }
        if section == "spaces" {
            let mut d = ShSetSettingsDestination::pane("spaces");
            d.space_id = non_empty(query_value("space", items));
            return d;
        }
    }

    if let Some(persona_id) = non_empty(query_value("persona", items)) {
        let mut d = ShSetSettingsDestination::pane("personas");
        d.persona_id = Some(persona_id);
        return d;
    }
    if let Some(focus_id) = non_empty(query_value("id", items)) {
        let mut d = ShSetSettingsDestination::pane("memory");
        d.memory_focus_id = Some(focus_id);
        return d;
    }
    if let Some(space_id) = non_empty(query_value("space", items)) {
        let mut d = ShSetSettingsDestination::pane("spaces");
        d.space_id = Some(space_id);
        return d;
    }
    if let Some(secret_id) = non_empty(query_value("secret", items)) {
        let mut d = ShSetSettingsDestination::pane("secrets");
        d.secrets_tab = "api".into();
        d.secret_id = Some(secret_id);
        return d;
    }

    match norm_hash.as_str() {
        "workspace" => ShSetSettingsDestination::pane("workspace"),
        "spaces" => ShSetSettingsDestination::pane("spaces"),
        "memory" => ShSetSettingsDestination::pane("memory"),
        "personas" => ShSetSettingsDestination::pane("personas"),
        "secrets" => ShSetSettingsDestination::pane("secrets"),
        "images" => {
            let mut d = ShSetSettingsDestination::pane("workspace");
            d.anchor = Some("images".into());
            d
        }
        "media" => {
            let mut d = ShSetSettingsDestination::pane("workspace");
            d.anchor = Some("media".into());
            d
        }
        other => {
            if let Some(pane) = simple_web_section(other).or_else(|| mac_section(other)) {
                ShSetSettingsDestination::pane(pane)
            } else {
                ShSetSettingsDestination::pane("you")
            }
        }
    }
}

/// Resolves a URL or path string into a `ShSetSettingsDestination`, or `None` for non-settings paths.
#[uniffi::export]
pub fn sh_set_route_resolve(raw: String) -> Option<ShSetSettingsDestination> {
    let (path, items, hash) = parse_url_parts(&raw)?;
    if path == "/memory" {
        return Some(resolve_settings_query(&items, &hash, Some("memory")));
    }
    if path == "/personas" {
        return Some(resolve_settings_query(&items, &hash, Some("personas")));
    }
    if path == "/customization" || path.starts_with("/customization/") {
        return Some(resolve_customization(&items));
    }
    if path == "/settings/runner" {
        let mut d = ShSetSettingsDestination::pane("runners");
        d.runner_run_id = non_empty(query_value("run_id", &items));
        return Some(d);
    }
    if path == "/settings" {
        return Some(resolve_settings_query(&items, &hash, None));
    }
    if let Some(sub) = path.strip_prefix("/settings/") {
        if let Some(direct) = simple_web_section(sub).or_else(|| mac_section(sub)) {
            let forced = if direct == "backups" {
                "backup"
            } else {
                direct
            };
            return Some(resolve_settings_query(&items, &hash, Some(forced)));
        }
        if matches!(
            sub,
            "secrets" | "spaces" | "workspace" | "memory" | "personas"
        ) {
            return Some(resolve_settings_query(&items, &hash, Some(sub)));
        }
        return Some(resolve_settings_query(&items, &hash, None));
    }
    None
}

/// True when every whitespace-separated word in `query` matches `label` or `extra` (case-insensitive).
#[uniffi::export(default(extra = None))]
pub fn sh_set_route_matches_filter(query: String, label: String, extra: Option<String>) -> bool {
    let q = query.trim().to_lowercase();
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.is_empty() {
        return true;
    }
    let hay = format!("{} {}", label, extra.as_deref().unwrap_or("")).to_lowercase();
    words.iter().all(|w| hay.contains(w))
}

/// Returns whether every word in `query` matches the pane's title or indexed keywords.
#[uniffi::export]
pub fn sh_set_route_matches_pane(pane: String, title: String, query: String) -> bool {
    let extra = filter_keywords_for(&pane).map(String::from);
    sh_set_route_matches_filter(query, title, extra)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_canonical_legacy_and_customization_routes() {
        assert_eq!(
            sh_set_route_resolve("/settings".into()).unwrap().pane,
            "you"
        );
        assert_eq!(
            sh_set_route_resolve("/settings/".into()).unwrap().pane,
            "you"
        );
        assert_eq!(
            sh_set_route_resolve("/settings?section=memory&id=mem-1".into()).unwrap(),
            ShSetSettingsDestination {
                pane: "memory".into(),
                memory_focus_id: Some("mem-1".into()),
                ..ShSetSettingsDestination::pane("memory")
            }
        );
        let sec = sh_set_route_resolve("/settings?section=secrets&secret=sec-1".into()).unwrap();
        assert_eq!(sec.pane, "secrets");
        assert_eq!(sec.secrets_tab, "api");
        assert_eq!(sec.secret_id.as_deref(), Some("sec-1"));

        let sec_prov =
            sh_set_route_resolve("/settings?section=secrets&tab=provider&secret=sec-1".into())
                .unwrap();
        assert_eq!(sec_prov.secrets_tab, "provider");

        assert_eq!(
            sh_set_route_resolve("/settings#%61ppearance".into())
                .unwrap()
                .pane,
            "appearance"
        );
        assert_eq!(
            sh_set_route_resolve("/settings/runner?run_id=run-42".into())
                .unwrap()
                .runner_run_id
                .as_deref(),
            Some("run-42")
        );
        assert_eq!(
            sh_set_route_resolve("/customization?who=persona-42".into())
                .unwrap()
                .persona_id
                .as_deref(),
            Some("persona-42")
        );
        assert_eq!(
            sh_set_route_resolve("/settings?section=calendar".into())
                .unwrap()
                .pane,
            "calendar"
        );
        assert_eq!(
            sh_set_route_resolve("/settings/calendar".into())
                .unwrap()
                .pane,
            "calendar"
        );
        assert!(sh_set_route_resolve("/agents".into()).is_none());
        assert!(sh_set_route_resolve("/tickets/PAY-1".into()).is_none());
    }

    #[test]
    fn matches_filter_uses_all_words_case_insensitively() {
        assert!(sh_set_route_matches_pane(
            "appearance".into(),
            "Appearance".into(),
            "  dark   harness ".into()
        ));
        assert!(sh_set_route_matches_pane(
            "workspace".into(),
            "Workspace".into(),
            "lyria music".into()
        ));
        assert!(!sh_set_route_matches_pane(
            "you".into(),
            "You".into(),
            "runner slots".into()
        ));
    }
}
