//! Custom Apps hub helpers, tool tiers, legacy route redirects, and `/` landing resolution
//! (`AppsAndSetupLogic.swift`).

use crate::shell::nav::api_date::sh_nav_parse_rfc3339;
use std::collections::BTreeSet;

const ICONS: &[&str] = &[
    "dashboard",
    "dollar",
    "board",
    "graph",
    "bolt",
    "compass",
    "briefcase",
    "server",
    "clock",
    "tickets",
    "gamepad",
    "dice",
];

const RESERVED_SLUGS: &[&str] = &["new", "api", "slides", "designs", "docs", "sheets"];

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsToolEntry {
    pub href: String,
    pub label: String,
    pub icon: String,
    pub tier: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsLandingPersonaInput {
    pub id: String,
    pub chat_count: i64,
    pub last_used_at: Option<String>,
}

#[uniffi::export]
pub fn sh_ws_apps_resolve_icon(icon: Option<String>) -> String {
    if let Some(ref ic) = icon
        && ICONS.contains(&ic.as_str())
    {
        return ic.clone();
    }
    "dashboard".to_string()
}

#[uniffi::export]
pub fn sh_ws_apps_slugify(name: String) -> String {
    let lower = name.trim().to_ascii_lowercase();
    let mut out = String::with_capacity(lower.len());
    let mut in_dash = false;
    for ch in lower.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            in_dash = false;
        } else if !in_dash {
            out.push('-');
            in_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    let capped: String = trimmed.chars().take(48).collect();
    capped.trim_matches('-').to_string()
}

#[uniffi::export]
pub fn sh_ws_apps_validate_slug(slug: String) -> Option<String> {
    let s = slug.trim();
    let bytes = s.as_bytes();
    let valid_len = !bytes.is_empty() && bytes.len() <= 48;
    let valid_first = bytes
        .first()
        .map(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        .unwrap_or(false);
    let valid_rest = bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-');
    if !(valid_len && valid_first && valid_rest) {
        return Some(
            "Use 1\u{2013}48 lowercase letters, digits, or hyphens starting with a letter or digit."
                .to_string(),
        );
    }
    if RESERVED_SLUGS.contains(&s) {
        return Some(format!("\"{s}\" is a reserved Vesper route."));
    }
    None
}

#[uniffi::export]
pub fn sh_ws_apps_legacy_redirect_path(path: String) -> Option<String> {
    match path.as_str() {
        "/apps" => Some("/home".to_string()),
        "/apps/docs" => Some("/knowledge?kind=document".to_string()),
        "/apps/slides" => Some("/knowledge?kind=deck".to_string()),
        "/apps/designs" => Some("/knowledge?kind=design".to_string()),
        "/sheets" | "/apps/sheets" => Some("/knowledge?kind=sheet".to_string()),
        _ => None,
    }
}

#[uniffi::export]
pub fn sh_ws_apps_tool_entries(
    dev_workspace_enabled: bool,
    include_secondary: bool,
) -> Vec<ShWsToolEntry> {
    let mut tools = vec![
        ShWsToolEntry {
            href: "/mission".into(),
            label: "Mission Control".into(),
            icon: "dashboard".into(),
            tier: "core".into(),
        },
        ShWsToolEntry {
            href: "/war-room".into(),
            label: "War Room".into(),
            icon: "scale".into(),
            tier: "secondary".into(),
        },
        ShWsToolEntry {
            href: "/prs".into(),
            label: "PR Review Workbench".into(),
            icon: "git".into(),
            tier: "secondary".into(),
        },
        ShWsToolEntry {
            href: "/codegraph".into(),
            label: "CodeGraph".into(),
            icon: "graph".into(),
            tier: "secondary".into(),
        },
        ShWsToolEntry {
            href: "/db-studio".into(),
            label: "Database Studio".into(),
            icon: "database".into(),
            tier: "secondary".into(),
        },
        ShWsToolEntry {
            href: "/calendar".into(),
            label: "Calendar & Reminders".into(),
            icon: "calendar".into(),
            tier: "core".into(),
        },
        ShWsToolEntry {
            href: "/recorder".into(),
            label: "Meeting Recorder".into(),
            icon: "mic".into(),
            tier: "secondary".into(),
        },
        ShWsToolEntry {
            href: "/mail".into(),
            label: "Mail & Drafts".into(),
            icon: "mail".into(),
            tier: "core".into(),
        },
        ShWsToolEntry {
            href: "/workflows".into(),
            label: "Workflows".into(),
            icon: "graph".into(),
            tier: "core".into(),
        },
        ShWsToolEntry {
            href: "/scheduled".into(),
            label: "Scheduled".into(),
            icon: "clock".into(),
            tier: "secondary".into(),
        },
        ShWsToolEntry {
            href: "/learn".into(),
            label: "Learn".into(),
            icon: "learn".into(),
            tier: "secondary".into(),
        },
        ShWsToolEntry {
            href: "/evals".into(),
            label: "Eval Lab".into(),
            icon: "compare".into(),
            tier: "secondary".into(),
        },
        ShWsToolEntry {
            href: "/reports".into(),
            label: "Reports".into(),
            icon: "dollar".into(),
            tier: "secondary".into(),
        },
        ShWsToolEntry {
            href: "/http".into(),
            label: "HTTP Client".into(),
            icon: "plug".into(),
            tier: "secondary".into(),
        },
    ];
    if dev_workspace_enabled {
        tools.push(ShWsToolEntry {
            href: "/dev".into(),
            label: "Dev workspace".into(),
            icon: "terminal".into(),
            tier: "secondary".into(),
        });
    }
    if include_secondary {
        tools
    } else {
        tools.into_iter().filter(|t| t.tier == "core").collect()
    }
}

#[uniffi::export]
pub fn sh_ws_apps_visible_secondary_tools(
    dev_workspace_enabled: bool,
    show_all_secondary: bool,
    opted_in_hrefs: Vec<String>,
) -> Vec<ShWsToolEntry> {
    let secondary: Vec<ShWsToolEntry> = sh_ws_apps_tool_entries(dev_workspace_enabled, true)
        .into_iter()
        .filter(|t| t.tier == "secondary")
        .collect();
    if show_all_secondary {
        return secondary;
    }
    if opted_in_hrefs.is_empty() {
        return vec![];
    }
    secondary
        .into_iter()
        .filter(|t| opted_in_hrefs.contains(&t.href))
        .collect()
}

#[uniffi::export]
pub fn sh_ws_apps_decode_pinned_tool_hrefs(raw: String) -> Vec<String> {
    let set: BTreeSet<String> = raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    set.into_iter().collect()
}

#[uniffi::export]
pub fn sh_ws_apps_encode_pinned_tool_hrefs(hrefs: Vec<String>) -> String {
    let set: BTreeSet<String> = hrefs
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    set.into_iter().collect::<Vec<_>>().join(",")
}

#[uniffi::export]
pub fn sh_ws_landing_needs_profile_setup(name: String, email: String) -> bool {
    let lower_email = email.trim().to_ascii_lowercase();
    name.trim() == "Local user"
        || lower_email == "me@localhost"
        || lower_email == "me@localhost.com"
}

#[uniffi::export]
pub fn sh_ws_landing_most_used_persona(
    personas: Vec<ShWsLandingPersonaInput>,
    fallback: Option<String>,
) -> Option<String> {
    let mut best: Option<(String, i64, f64)> = None;
    for p in personas {
        if p.chat_count < 1 {
            continue;
        }
        let used = p
            .last_used_at
            .and_then(sh_nav_parse_rfc3339)
            .unwrap_or(f64::NEG_INFINITY);
        let replace = match &best {
            None => true,
            Some((_, best_count, best_used)) => {
                p.chat_count > *best_count || (p.chat_count == *best_count && used > *best_used)
            }
        };
        if replace {
            best = Some((p.id, p.chat_count, used));
        }
    }
    best.map(|(id, _, _)| id).or(fallback)
}

fn percent_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'.'
                    | b'_'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b':'
                    | b'@'
                    | b'/'
                    | b'?'
            )
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

#[uniffi::export]
pub fn sh_ws_landing_path(
    needs_wizard: bool,
    personas: Vec<ShWsLandingPersonaInput>,
    default_persona_id: Option<String>,
    prefer_chat: bool,
) -> String {
    if needs_wizard {
        return "/chat?new".to_string();
    }
    if !prefer_chat {
        return "/home".to_string();
    }
    if let Some(persona) = sh_ws_landing_most_used_persona(personas, default_persona_id) {
        return format!("/chat?new&persona={}", percent_encode_query(&persona));
    }
    "/chat?new".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugify_and_validate() {
        assert_eq!(
            sh_ws_apps_slugify("  My Finance App! ".into()),
            "my-finance-app"
        );
        assert_eq!(sh_ws_apps_validate_slug("finance-2026".into()), None);
        assert!(sh_ws_apps_validate_slug("".into()).is_some());
        assert!(sh_ws_apps_validate_slug("-bad".into()).is_some());
        assert!(sh_ws_apps_validate_slug("UpperCase".into()).is_some());
        assert_eq!(
            sh_ws_apps_validate_slug("slides".into()).as_deref(),
            Some("\"slides\" is a reserved Vesper route.")
        );
        assert_eq!(sh_ws_apps_resolve_icon(Some("bolt".into())), "bolt");
        assert_eq!(sh_ws_apps_resolve_icon(Some("unknown".into())), "dashboard");
    }

    #[test]
    fn redirects_and_tools() {
        assert_eq!(
            sh_ws_apps_legacy_redirect_path("/apps/docs".into()).as_deref(),
            Some("/knowledge?kind=document")
        );
        assert_eq!(
            sh_ws_apps_legacy_redirect_path("/apps".into()).as_deref(),
            Some("/home")
        );
        assert_eq!(
            sh_ws_apps_legacy_redirect_path("/apps/finance".into()),
            None
        );

        let core = sh_ws_apps_tool_entries(true, false);
        let hrefs: Vec<&str> = core.iter().map(|t| t.href.as_str()).collect();
        assert_eq!(hrefs, vec!["/mission", "/calendar", "/mail", "/workflows"]);

        let opted = sh_ws_apps_visible_secondary_tools(
            false,
            false,
            vec![
                "/prs".into(),
                "/http".into(),
                "/mission".into(),
                "/dev".into(),
            ],
        );
        let opted_hrefs: Vec<&str> = opted.iter().map(|t| t.href.as_str()).collect();
        assert_eq!(opted_hrefs, vec!["/prs", "/http"]);

        let enc = sh_ws_apps_encode_pinned_tool_hrefs(vec![
            "/prs".into(),
            " /war-room ".into(),
            "".into(),
        ]);
        assert_eq!(enc, "/prs,/war-room");
        assert_eq!(
            sh_ws_apps_decode_pinned_tool_hrefs(enc),
            vec!["/prs".to_string(), "/war-room".to_string()]
        );
    }

    #[test]
    fn landing_logic() {
        assert!(sh_ws_landing_needs_profile_setup(
            "Local user".into(),
            "me@example.com".into()
        ));
        assert!(sh_ws_landing_needs_profile_setup(
            "Liam".into(),
            "me@localhost".into()
        ));
        assert!(!sh_ws_landing_needs_profile_setup(
            "Liam".into(),
            "liam@example.com".into()
        ));
        assert_eq!(
            sh_ws_landing_path(false, vec![], Some("p-default".into()), false),
            "/home"
        );
        assert_eq!(
            sh_ws_landing_path(false, vec![], Some("p-default".into()), true),
            "/chat?new&persona=p-default"
        );
        assert_eq!(
            sh_ws_landing_path(true, vec![], Some("p-default".into()), false),
            "/chat?new"
        );
    }
}
