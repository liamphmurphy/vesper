//! Pure presentation, sidebar filtering/disclosure, intent decoding, and API path helpers
//! for Vesper's native Home Screen (`HomeLogic.swift`, `HomeAPI.swift`).

use crate::shell::workspace::apps_and_setup::{
    sh_ws_apps_resolve_icon, sh_ws_apps_tool_entries, sh_ws_apps_visible_secondary_tools,
};
use std::collections::HashSet;

pub const HOME_FEED_MARKER: &str = "\u{25CF}";
const ITEM_PREFIX: &str = "nav:";
const APP_HREF_PREFIX: &str = "/apps/";

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsHomeQueueGlance {
    pub title: String,
    pub detail: String,
    pub is_clear: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsHomeAppInput {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsHomeSpaceInput {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsHomeNavItem {
    pub id: String,
    pub title: String,
    pub icon: String,
    pub trailing: Option<String>,
    pub href: String,
    pub is_app: bool,
    pub is_tool: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsHomeNavSection {
    pub id: String,
    pub title: Option<String>,
    pub items: Vec<ShWsHomeNavItem>,
    pub badge_text: Option<String>,
    pub empty_text: Option<String>,
    pub collapsible: Option<bool>,
    pub collapsed: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsHomeNavModel {
    pub id: String,
    pub title: String,
    pub sections: Vec<ShWsHomeNavSection>,
    pub selected_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShWsHomeSidebarIntent {
    Navigate { path: String, new_tab: bool },
    NewApp,
    OpenStandalone { slug: String },
    DeleteApp { slug: String },
    Search { value: String },
}

#[uniffi::export]
pub fn sh_ws_home_lens_label(lens: String) -> String {
    match lens.as_str() {
        "personal" => "Personal",
        "engineering" => "Engineering",
        _ => "All",
    }
    .to_string()
}

#[uniffi::export]
pub fn sh_ws_home_shows_engineering_hero(
    lens: String,
    has_active_runs: bool,
    has_pending_pushes: bool,
) -> bool {
    match lens.as_str() {
        "personal" => false,
        "engineering" => true,
        _ => has_active_runs || has_pending_pushes,
    }
}

#[uniffi::export]
pub fn sh_ws_home_queue_glance(
    approvals: i64,
    knowledge_reviews: i64,
    mail_followups: i64,
) -> ShWsHomeQueueGlance {
    let need_you = approvals + knowledge_reviews + mail_followups;
    if need_you <= 0 {
        return ShWsHomeQueueGlance {
            title: "All clear".to_string(),
            detail: "Nothing in Mission Control needs you.".to_string(),
            is_clear: true,
        };
    }
    let mut parts: Vec<String> = Vec::new();
    if approvals > 0 {
        parts.push(format!(
            "{approvals} {}",
            if approvals == 1 {
                "approval"
            } else {
                "approvals"
            }
        ));
    }
    if knowledge_reviews > 0 {
        parts.push(format!(
            "{knowledge_reviews} {}",
            if knowledge_reviews == 1 {
                "review"
            } else {
                "reviews"
            }
        ));
    }
    if mail_followups > 0 {
        parts.push(format!(
            "{mail_followups} {}",
            if mail_followups == 1 {
                "follow-up"
            } else {
                "follow-ups"
            }
        ));
    }
    ShWsHomeQueueGlance {
        title: format!(
            "{need_you} {} you",
            if need_you == 1 { "needs" } else { "need" }
        ),
        detail: parts.join(" \u{00B7} "),
        is_clear: false,
    }
}

#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn sh_ws_home_build_nav_model(
    lens: String,
    total_waiting: i64,
    today_events_count: i64,
    overdue_reminders: i64,
    today_reminders: i64,
    mail_followups: i64,
    home_feed_hrefs: Vec<String>,
    spaces: Vec<ShWsHomeSpaceInput>,
    apps: Vec<ShWsHomeAppInput>,
    apps_loading: bool,
    search: String,
    dev_workspace_enabled: bool,
    show_secondary_tools: bool,
    opted_in_tool_hrefs: Vec<String>,
) -> ShWsHomeNavModel {
    let waiting_badge = if total_waiting > 0 {
        Some(total_waiting.to_string())
    } else {
        None
    };
    let events_badge = if today_events_count > 0 {
        Some(today_events_count.to_string())
    } else {
        None
    };
    let rem_total = overdue_reminders + today_reminders;
    let rem_badge = if rem_total > 0 {
        Some(rem_total.to_string())
    } else {
        None
    };
    let mail_badge = if mail_followups > 0 {
        Some(mail_followups.to_string())
    } else {
        None
    };

    let needle = search.trim().to_lowercase();
    let searching = !needle.is_empty();
    let matches = |fields: &[&str]| -> bool {
        !searching || fields.iter().any(|f| f.to_lowercase().contains(&needle))
    };

    let primary_all = vec![
        ShWsHomeNavItem {
            id: "nav:/home".into(),
            title: "Home".into(),
            icon: "home".into(),
            trailing: None,
            href: "/home".into(),
            is_app: false,
            is_tool: false,
        },
        ShWsHomeNavItem {
            id: "nav:/mission".into(),
            title: "Mission Control".into(),
            icon: "inbox".into(),
            trailing: waiting_badge,
            href: "/mission".into(),
            is_app: false,
            is_tool: false,
        },
        ShWsHomeNavItem {
            id: "nav:/calendar".into(),
            title: "Calendar".into(),
            icon: "calendar".into(),
            trailing: events_badge,
            href: "/calendar".into(),
            is_app: false,
            is_tool: false,
        },
        ShWsHomeNavItem {
            id: "nav:/maps".into(),
            title: "Map & Places".into(),
            icon: "map".into(),
            trailing: None,
            href: "/maps".into(),
            is_app: false,
            is_tool: false,
        },
        ShWsHomeNavItem {
            id: "nav:/reminders".into(),
            title: "Reminders".into(),
            icon: "checklist".into(),
            trailing: rem_badge,
            href: "/calendar".into(),
            is_app: false,
            is_tool: false,
        },
        ShWsHomeNavItem {
            id: "nav:/mail".into(),
            title: "Mail Butler".into(),
            icon: "mail".into(),
            trailing: mail_badge,
            href: "/mail".into(),
            is_app: false,
            is_tool: false,
        },
        ShWsHomeNavItem {
            id: "nav:/workflows".into(),
            title: "Workflows".into(),
            icon: "bolt".into(),
            trailing: None,
            href: "/workflows".into(),
            is_app: false,
            is_tool: false,
        },
    ];
    let primary_items: Vec<ShWsHomeNavItem> = primary_all
        .into_iter()
        .filter(|it| matches(&[&it.title]))
        .collect();

    let mut sections: Vec<ShWsHomeNavSection> = Vec::new();
    if !primary_items.is_empty() {
        sections.push(ShWsHomeNavSection {
            id: "primary".into(),
            title: None,
            items: primary_items,
            badge_text: None,
            empty_text: None,
            collapsible: None,
            collapsed: None,
        });
    }

    let feed_set: HashSet<String> = home_feed_hrefs.into_iter().collect();
    let apps_empty = apps.is_empty();
    let app_items: Vec<ShWsHomeNavItem> = apps
        .into_iter()
        .filter(|a| matches(&[&a.name, &a.slug, &a.description]))
        .map(|a| {
            let href = format!("{APP_HREF_PREFIX}{}", a.slug);
            let on_feed = feed_set.contains(&href);
            ShWsHomeNavItem {
                id: format!("{ITEM_PREFIX}{href}"),
                title: a.name,
                icon: sh_ws_apps_resolve_icon(a.icon),
                trailing: if on_feed {
                    Some(HOME_FEED_MARKER.to_string())
                } else {
                    None
                },
                href,
                is_app: true,
                is_tool: false,
            }
        })
        .collect();

    let apps_empty_text = if apps_loading && apps_empty {
        "Loading\u{2026}".to_string()
    } else if searching {
        "No apps match.".to_string()
    } else {
        "No custom apps yet. Use New app or ask a persona to build one.".to_string()
    };
    let app_badge = if app_items.is_empty() {
        None
    } else {
        Some(app_items.len().to_string())
    };
    sections.push(ShWsHomeNavSection {
        id: "apps".into(),
        title: Some("Apps".into()),
        items: app_items,
        badge_text: app_badge,
        empty_text: Some(apps_empty_text),
        collapsible: None,
        collapsed: None,
    });

    let secondary_tools: Vec<_> = sh_ws_apps_tool_entries(dev_workspace_enabled, true)
        .into_iter()
        .filter(|t| t.tier == "secondary")
        .collect();
    let (shown_tools, tucked_tools) = if searching {
        let shown: Vec<_> = secondary_tools
            .into_iter()
            .filter(|t| matches(&[&t.label, &t.href]))
            .collect();
        (shown, vec![])
    } else {
        let shown = sh_ws_apps_visible_secondary_tools(
            dev_workspace_enabled,
            show_secondary_tools,
            opted_in_tool_hrefs,
        );
        let shown_hrefs: HashSet<&str> = shown.iter().map(|t| t.href.as_str()).collect();
        let tucked: Vec<_> = secondary_tools
            .into_iter()
            .filter(|t| !shown_hrefs.contains(t.href.as_str()))
            .collect();
        (shown, tucked)
    };

    let map_tool = |t: crate::shell::workspace::apps_and_setup::ShWsToolEntry| ShWsHomeNavItem {
        id: format!("{ITEM_PREFIX}{}", t.href),
        title: t.label,
        icon: t.icon,
        trailing: None,
        href: t.href,
        is_app: false,
        is_tool: true,
    };

    if !shown_tools.is_empty() {
        sections.push(ShWsHomeNavSection {
            id: "tools".into(),
            title: Some("Tools".into()),
            items: shown_tools.into_iter().map(map_tool).collect(),
            badge_text: None,
            empty_text: None,
            collapsible: Some(true),
            collapsed: Some(false),
        });
    }
    if !tucked_tools.is_empty() {
        let count = tucked_tools.len().to_string();
        sections.push(ShWsHomeNavSection {
            id: "more-tools".into(),
            title: Some("More tools".into()),
            items: tucked_tools.into_iter().map(map_tool).collect(),
            badge_text: Some(count),
            empty_text: None,
            collapsible: Some(true),
            collapsed: Some(true),
        });
    }

    if !spaces.is_empty() && !searching {
        sections.push(ShWsHomeNavSection {
            id: "spaces".into(),
            title: Some("Spaces".into()),
            items: spaces
                .into_iter()
                .take(6)
                .map(|sp| ShWsHomeNavItem {
                    id: format!("nav:/spaces/{}", sp.id),
                    title: sp.name,
                    icon: "spaces".into(),
                    trailing: None,
                    href: format!("/spaces/{}", sp.id),
                    is_app: false,
                    is_tool: false,
                })
                .collect(),
            badge_text: None,
            empty_text: None,
            collapsible: None,
            collapsed: None,
        });
    }

    ShWsHomeNavModel {
        id: "home".into(),
        title: format!("Home \u{00B7} {}", sh_ws_home_lens_label(lens)),
        sections,
        selected_id: "nav:/home".into(),
    }
}

fn path_from_item_id(item_id: &str) -> Option<String> {
    if item_id == "nav:/reminders" {
        return Some("/calendar".to_string());
    }
    item_id.strip_prefix(ITEM_PREFIX).map(|s| s.to_string())
}

fn app_slug_from_item_id(item_id: &str) -> Option<String> {
    let p = path_from_item_id(item_id)?;
    let slug = p.strip_prefix(APP_HREF_PREFIX)?;
    if slug.is_empty() {
        None
    } else {
        Some(slug.to_string())
    }
}

#[uniffi::export]
pub fn sh_ws_home_sidebar_intent(
    command_kind: String,
    navigator_id: String,
    control_id: String,
    item_id: Option<String>,
    value: String,
    new_tab: bool,
) -> Option<ShWsHomeSidebarIntent> {
    if navigator_id != "home" {
        return None;
    }
    match command_kind.as_str() {
        "navAction" => match control_id.as_str() {
            "quick-capture" => Some(ShWsHomeSidebarIntent::Navigate {
                path: "/chat?new".into(),
                new_tab: false,
            }),
            "new-app" => Some(ShWsHomeSidebarIntent::NewApp),
            "open-standalone" => {
                let slug = app_slug_from_item_id(item_id.as_deref()?)?;
                Some(ShWsHomeSidebarIntent::OpenStandalone { slug })
            }
            "delete-app" => {
                let slug = app_slug_from_item_id(item_id.as_deref()?)?;
                Some(ShWsHomeSidebarIntent::DeleteApp { slug })
            }
            "open-new-tab" => {
                let path = path_from_item_id(item_id.as_deref()?)?;
                Some(ShWsHomeSidebarIntent::Navigate {
                    path,
                    new_tab: true,
                })
            }
            _ => None,
        },
        "navSearch" if control_id == "home-search" => Some(ShWsHomeSidebarIntent::Search { value }),
        "navActivate" => {
            let path = path_from_item_id(&control_id)?;
            Some(ShWsHomeSidebarIntent::Navigate { path, new_tab })
        }
        _ => None,
    }
}

#[uniffi::export]
pub fn sh_ws_home_dismiss_card_path(id: String) -> String {
    let mut encoded = String::with_capacity(id.len());
    for &b in id.as_bytes() {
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
            )
        {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{:02X}", b));
        }
    }
    format!("/api/v1/home/cards/{encoded}/dismiss")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hero_and_queue_glance() {
        assert!(!sh_ws_home_shows_engineering_hero(
            "all".into(),
            false,
            false
        ));
        assert!(sh_ws_home_shows_engineering_hero("all".into(), true, false));
        assert!(!sh_ws_home_shows_engineering_hero(
            "personal".into(),
            true,
            true
        ));
        assert!(sh_ws_home_shows_engineering_hero(
            "engineering".into(),
            false,
            false
        ));

        let g = sh_ws_home_queue_glance(3, 1, 2);
        assert_eq!(g.title, "6 need you");
        assert_eq!(
            g.detail,
            "3 approvals \u{00B7} 1 review \u{00B7} 2 follow-ups"
        );
        assert!(!g.is_clear);

        let clear = sh_ws_home_queue_glance(0, 0, 0);
        assert!(clear.is_clear);
        assert_eq!(clear.title, "All clear");
    }

    #[test]
    fn nav_model_and_intents() {
        let nav = sh_ws_home_build_nav_model(
            "all".into(),
            4,
            0,
            0,
            0,
            0,
            vec!["/apps/finance".into()],
            vec![],
            vec![
                ShWsHomeAppInput {
                    slug: "finance".into(),
                    name: "Finance".into(),
                    description: "Track expenses".into(),
                    icon: Some("dollar".into()),
                },
                ShWsHomeAppInput {
                    slug: "reading".into(),
                    name: "Reading List".into(),
                    description: "".into(),
                    icon: None,
                },
            ],
            false,
            "".into(),
            false,
            false,
            vec![],
        );
        assert_eq!(nav.sections[0].items[1].trailing.as_deref(), Some("4"));
        assert_eq!(
            nav.sections[1].items[0].trailing.as_deref(),
            Some(HOME_FEED_MARKER)
        );
        assert_eq!(nav.sections[2].id, "more-tools");

        assert_eq!(
            sh_ws_home_sidebar_intent(
                "navAction".into(),
                "home".into(),
                "delete-app".into(),
                Some("nav:/apps/budget".into()),
                "".into(),
                false
            ),
            Some(ShWsHomeSidebarIntent::DeleteApp {
                slug: "budget".into()
            })
        );
        assert_eq!(
            sh_ws_home_sidebar_intent(
                "navAction".into(),
                "home".into(),
                "delete-app".into(),
                Some("nav:/http".into()),
                "".into(),
                false
            ),
            None
        );
    }
}
