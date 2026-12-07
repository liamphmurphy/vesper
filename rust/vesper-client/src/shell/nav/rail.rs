//! Right-rail model building, GitHub review filtering, and action routing (`RailLogic.swift`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

const DOCK_TAB_PREFIX: &str = "dock.tab:";
const PR_ITEM_ID: &str = "pr";
const PR_SETUP_ID: &str = "pr.setup";
const PR_OPEN_PREFIX: &str = "pr:";
const PR_DISMISS_PREFIX: &str = "pr.dismiss:";
const PR_CLEAR_ID: &str = "pr.clear";
const PR_RESTORE_ID: &str = "pr.restore";
const PR_REFRESH_ID: &str = "pr.refresh";
const PR_DIRECT_ID: &str = "pr.direct";
const PR_TEAM_ID: &str = "pr.team";
const NEEDS_YOU_ITEM_ID: &str = "needsYou";
const CUSTOMIZATION_ITEM_ID: &str = "customization";
const SETTINGS_ITEM_ID: &str = "settings";
const MAX_LISTED_PRS: usize = 15;

fn default_true() -> bool {
    true
}

/// Filter preferences for GitHub review requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ShNavReviewFilterPrefs {
    #[serde(default = "default_true")]
    pub direct: bool,
    #[serde(default = "default_true")]
    pub team: bool,
}

/// Counts of direct vs team review requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ShNavReviewCounts {
    pub direct: i64,
    pub team: i64,
}

/// Input projection of `API.GitHubReviewRequest`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavReviewItemInput {
    pub id: String,
    pub repository: String,
    pub number: i64,
    pub title: String,
    pub updated_at: String,
    pub direct: bool,
    pub team: bool,
}

/// Summary of filtered/active/dismissed review requests.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavReviewSummary {
    pub visible_indices: Vec<u32>,
    pub counts: ShNavReviewCounts,
    pub dismissed_count: i64,
}

/// Input projection of an inspector tab for building top rail dock items.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavRailDockTabInput {
    pub id: String,
    pub label: String,
    pub icon: Option<String>,
    pub busy: bool,
    pub unread: bool,
}

/// Output dock item for the right rail.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavRailDockItemOut {
    pub id: String,
    pub label: String,
    pub icon: Option<String>,
    pub has_unread_badge: bool,
    pub is_busy_accent: bool,
    pub active: bool,
}

/// Child menu item under a rail menu submenu.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavRailMenuChild {
    pub id: String,
    pub label: String,
    pub icon: Option<String>,
}

/// Menu item inside the PR review rail popover.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavRailMenuItem {
    pub id: String,
    pub label: String,
    pub icon: Option<String>,
    pub disabled: bool,
    pub separator: bool,
    pub checked: Option<bool>,
    pub children: Vec<ShNavRailMenuChild>,
}

/// Badge specification for a rail item.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavRailBadge {
    pub text: Option<String>,
    pub tone: String,
}

/// Presentation of the PR review rail item.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavRailReviewPresentation {
    pub label: String,
    pub badge: Option<ShNavRailBadge>,
    pub menu: Vec<ShNavRailMenuItem>,
}

/// Presentation of the Settings and Needs You rail items.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavRailChromePresentation {
    pub settings_label: String,
    pub settings_badge: Option<ShNavRailBadge>,
    pub settings_active: bool,
    pub needs_label: String,
    pub needs_badge: Option<ShNavRailBadge>,
}

/// Resolved action from clicking a right-rail item or menu entry.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavRailAction {
    DockTab { tab_id: String },
    OpenSettings { pane: Option<String> },
    OpenExternalUrl { url: String },
    RefreshReviews,
    ClearReviews,
    DismissReview { id: String },
    RestoreReviews,
    ToggleReviewPref { key: String },
    Navigate { path: String },
}

fn badge_count(n: i64) -> String {
    if n > 99 {
        "99+".to_string()
    } else {
        n.to_string()
    }
}

fn shorten(s: &str, max_chars: usize) -> String {
    if max_chars <= 1 || s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

fn is_path_active(pathname: &str, href: &str) -> bool {
    let clean = pathname.split('?').next().unwrap_or(pathname);
    clean == href || clean.starts_with(&format!("{href}/"))
}

/// Builds the top rail dock items from inspector tabs.
#[uniffi::export]
pub fn sh_nav_rail_dock_items(
    tabs: Vec<ShNavRailDockTabInput>,
    open: bool,
    popped_out: bool,
    active_tab_id: Option<String>,
) -> Vec<ShNavRailDockItemOut> {
    if tabs.is_empty() {
        return Vec::new();
    }
    let expanded = open || popped_out;
    tabs.into_iter()
        .map(|tab| {
            let label = if tab.busy {
                format!("{} (working)", tab.label)
            } else if tab.unread {
                format!("{} (unread)", tab.label)
            } else {
                tab.label
            };
            let active = expanded && active_tab_id.as_deref() == Some(tab.id.as_str());
            ShNavRailDockItemOut {
                id: format!("{DOCK_TAB_PREFIX}{}", tab.id),
                label,
                icon: tab.icon,
                has_unread_badge: tab.unread,
                is_busy_accent: tab.busy,
                active,
            }
        })
        .collect()
}

/// Dismiss marker for a GitHub review request.
#[uniffi::export]
pub fn sh_nav_rail_dismiss_marker(updated_at: String) -> String {
    if updated_at.is_empty() {
        "dismissed".to_string()
    } else {
        updated_at
    }
}

/// Parses `ReviewFilterPrefs` JSON, defaulting both flags to `true`.
#[uniffi::export]
pub fn sh_nav_rail_parse_review_filter_prefs(raw: Option<String>) -> ShNavReviewFilterPrefs {
    raw.and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(ShNavReviewFilterPrefs {
            direct: true,
            team: true,
        })
}

/// Encodes `ReviewFilterPrefs` as JSON.
#[uniffi::export]
pub fn sh_nav_rail_encode_review_filter_prefs(prefs: ShNavReviewFilterPrefs) -> Option<String> {
    serde_json::to_string(&prefs).ok()
}

/// Parses the dismissed-reviews map JSON, dropping empty keys/values.
#[uniffi::export]
pub fn sh_nav_rail_parse_dismissed_reviews(raw: Option<String>) -> HashMap<String, String> {
    let parsed: HashMap<String, String> = raw
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    parsed
        .into_iter()
        .filter(|(k, v)| !k.is_empty() && !v.is_empty())
        .collect()
}

/// Encodes the dismissed-reviews map as JSON.
#[uniffi::export]
pub fn sh_nav_rail_encode_dismissed_reviews(dismissed: HashMap<String, String>) -> Option<String> {
    serde_json::to_string(&dismissed).ok()
}

/// Returns whether a review request is currently dismissed.
#[uniffi::export]
pub fn sh_nav_rail_is_dismissed(
    id: String,
    updated_at: String,
    dismissed: HashMap<String, String>,
) -> bool {
    dismissed
        .get(&id)
        .is_some_and(|marker| *marker == sh_nav_rail_dismiss_marker(updated_at))
}

/// Filters active/visible review requests and computes direct/team/dismissed counts.
#[uniffi::export]
pub fn sh_nav_rail_summarize_reviews(
    items: Vec<ShNavReviewItemInput>,
    dismissed: HashMap<String, String>,
    prefs: ShNavReviewFilterPrefs,
) -> ShNavReviewSummary {
    let mut visible_indices = Vec::new();
    let mut direct = 0i64;
    let mut team = 0i64;
    let mut dismissed_count = 0i64;

    for (idx, item) in items.iter().enumerate() {
        let is_dism = dismissed
            .get(&item.id)
            .is_some_and(|m| *m == sh_nav_rail_dismiss_marker(item.updated_at.clone()));
        let matches_pref = (prefs.direct && item.direct) || (prefs.team && item.team);
        if is_dism {
            if matches_pref {
                dismissed_count += 1;
            }
        } else {
            if item.direct {
                direct += 1;
            }
            if item.team {
                team += 1;
            }
            if matches_pref {
                visible_indices.push(idx as u32);
            }
        }
    }

    ShNavReviewSummary {
        visible_indices,
        counts: ShNavReviewCounts { direct, team },
        dismissed_count,
    }
}

/// Builds the PR review rail item label, badge, and menu.
#[uniffi::export]
pub fn sh_nav_rail_build_review_presentation(
    configured: bool,
    visible: Vec<ShNavReviewItemInput>,
    counts: ShNavReviewCounts,
    prefs: ShNavReviewFilterPrefs,
    dismissed_count: i64,
    approved: i64,
) -> ShNavRailReviewPresentation {
    let n = visible.len();
    let waiting = if configured { n as i64 } else { 0 };
    let mut parts = vec!["GitHub review requests".to_string()];
    if waiting > 0 {
        parts.push(format!("{waiting} waiting"));
    }
    if approved > 0 {
        parts.push(format!("{approved} of yours approved"));
    }

    let mut menu = Vec::new();
    if !configured {
        menu.push(ShNavRailMenuItem {
            id: PR_SETUP_ID.to_string(),
            label: "Add a GitHub token in Settings…".to_string(),
            icon: Some("gear".to_string()),
            disabled: false,
            separator: false,
            checked: None,
            children: Vec::new(),
        });
    } else {
        if n == 0 {
            menu.push(ShNavRailMenuItem {
                id: "pr.none".to_string(),
                label: "No review requests".to_string(),
                icon: None,
                disabled: true,
                separator: false,
                checked: None,
                children: Vec::new(),
            });
        }
        for pr in visible.iter().take(MAX_LISTED_PRS) {
            menu.push(ShNavRailMenuItem {
                id: format!("{PR_OPEN_PREFIX}{}", pr.id),
                label: shorten(
                    &format!("{} #{}  {}", pr.repository, pr.number, pr.title),
                    64,
                ),
                icon: Some("pr".to_string()),
                disabled: false,
                separator: false,
                checked: None,
                children: Vec::new(),
            });
        }
        if n > MAX_LISTED_PRS {
            menu.push(ShNavRailMenuItem {
                id: "pr.more".to_string(),
                label: format!("{} more on GitHub", n - MAX_LISTED_PRS),
                icon: None,
                disabled: true,
                separator: false,
                checked: None,
                children: Vec::new(),
            });
        }
        menu.push(ShNavRailMenuItem {
            id: "pr.sep".to_string(),
            label: String::new(),
            icon: None,
            disabled: false,
            separator: true,
            checked: None,
            children: Vec::new(),
        });
        menu.push(ShNavRailMenuItem {
            id: PR_DIRECT_ID.to_string(),
            label: format!("Directly requested ({})", counts.direct),
            icon: None,
            disabled: false,
            separator: false,
            checked: Some(prefs.direct),
            children: Vec::new(),
        });
        menu.push(ShNavRailMenuItem {
            id: PR_TEAM_ID.to_string(),
            label: format!("Requested of a team ({})", counts.team),
            icon: None,
            disabled: false,
            separator: false,
            checked: Some(prefs.team),
            children: Vec::new(),
        });
        menu.push(ShNavRailMenuItem {
            id: "pr.sep2".to_string(),
            label: String::new(),
            icon: None,
            disabled: false,
            separator: true,
            checked: None,
            children: Vec::new(),
        });
        menu.push(ShNavRailMenuItem {
            id: PR_REFRESH_ID.to_string(),
            label: "Refresh".to_string(),
            icon: Some("refresh".to_string()),
            disabled: false,
            separator: false,
            checked: None,
            children: Vec::new(),
        });
        if n > 0 {
            menu.push(ShNavRailMenuItem {
                id: PR_CLEAR_ID.to_string(),
                label: "Clear all".to_string(),
                icon: Some("x".to_string()),
                disabled: false,
                separator: false,
                checked: None,
                children: Vec::new(),
            });
            menu.push(ShNavRailMenuItem {
                id: "pr.sep3".to_string(),
                label: String::new(),
                icon: None,
                disabled: false,
                separator: true,
                checked: None,
                children: Vec::new(),
            });
            let children = visible
                .iter()
                .take(MAX_LISTED_PRS)
                .map(|pr| ShNavRailMenuChild {
                    id: format!("{PR_DISMISS_PREFIX}{}", pr.id),
                    label: shorten(
                        &format!("{} #{}  {}", pr.repository, pr.number, pr.title),
                        56,
                    ),
                    icon: Some("x".to_string()),
                })
                .collect();
            menu.push(ShNavRailMenuItem {
                id: "pr.dismiss".to_string(),
                label: "Dismiss".to_string(),
                icon: None,
                disabled: false,
                separator: false,
                checked: None,
                children,
            });
        } else if dismissed_count > 0 {
            menu.push(ShNavRailMenuItem {
                id: PR_RESTORE_ID.to_string(),
                label: format!("Restore dismissed ({dismissed_count})"),
                icon: Some("history".to_string()),
                disabled: false,
                separator: false,
                checked: None,
                children: Vec::new(),
            });
        }
    }

    let badge = if waiting > 0 {
        Some(ShNavRailBadge {
            text: Some(badge_count(waiting)),
            tone: "accent".to_string(),
        })
    } else if approved > 0 {
        Some(ShNavRailBadge {
            text: Some(badge_count(approved)),
            tone: "done".to_string(),
        })
    } else {
        None
    };

    ShNavRailReviewPresentation {
        label: parts.join(", "),
        badge,
        menu,
    }
}

/// Builds the Settings and Needs You rail presentations.
#[uniffi::export]
pub fn sh_nav_rail_build_chrome(
    pathname: String,
    needs_you: i64,
    unread_updates: i64,
    settings_need_you: bool,
) -> ShNavRailChromePresentation {
    let settings_label = if settings_need_you {
        "Settings: a setting runs need is missing".to_string()
    } else {
        "Settings".to_string()
    };
    let settings_badge = if settings_need_you {
        Some(ShNavRailBadge {
            text: None,
            tone: "human".to_string(),
        })
    } else {
        None
    };
    let settings_active = is_path_active(&pathname, "/settings");

    let (needs_label, needs_badge) = if needs_you > 0 {
        (
            format!("Needs you, {needs_you} waiting"),
            Some(ShNavRailBadge {
                text: Some(badge_count(needs_you)),
                tone: "human".to_string(),
            }),
        )
    } else if unread_updates > 0 {
        (
            format!("Updates, {unread_updates} unread"),
            Some(ShNavRailBadge {
                text: None,
                tone: "accent".to_string(),
            }),
        )
    } else {
        ("Needs you".to_string(), None)
    };

    ShNavRailChromePresentation {
        settings_label,
        settings_badge,
        settings_active,
        needs_label,
        needs_badge,
    }
}

/// Routes a right-rail item or menu click to a typed action.
#[uniffi::export]
pub fn sh_nav_rail_resolve_action(
    item_id: String,
    menu_item_id: Option<String>,
    resolved_review_url: Option<String>,
) -> Option<ShNavRailAction> {
    if menu_item_id.is_none()
        && let Some(tab_id) = item_id.strip_prefix(DOCK_TAB_PREFIX)
        && !tab_id.is_empty()
    {
        return Some(ShNavRailAction::DockTab {
            tab_id: tab_id.to_string(),
        });
    }

    match item_id.as_str() {
        SETTINGS_ITEM_ID if menu_item_id.is_none() => {
            Some(ShNavRailAction::OpenSettings { pane: None })
        }
        CUSTOMIZATION_ITEM_ID if menu_item_id.is_none() => Some(ShNavRailAction::OpenSettings {
            pane: Some("memory".to_string()),
        }),
        NEEDS_YOU_ITEM_ID if menu_item_id.is_none() => Some(ShNavRailAction::Navigate {
            path: "/inbox".to_string(),
        }),
        PR_ITEM_ID => {
            let mid = menu_item_id?;
            match mid.as_str() {
                PR_SETUP_ID => Some(ShNavRailAction::OpenSettings {
                    pane: Some("secrets".to_string()),
                }),
                PR_REFRESH_ID => Some(ShNavRailAction::RefreshReviews),
                PR_CLEAR_ID => Some(ShNavRailAction::ClearReviews),
                PR_RESTORE_ID => Some(ShNavRailAction::RestoreReviews),
                PR_DIRECT_ID => Some(ShNavRailAction::ToggleReviewPref {
                    key: "direct".to_string(),
                }),
                PR_TEAM_ID => Some(ShNavRailAction::ToggleReviewPref {
                    key: "team".to_string(),
                }),
                other => {
                    if let Some(id) = other.strip_prefix(PR_DISMISS_PREFIX) {
                        return if id.is_empty() {
                            None
                        } else {
                            Some(ShNavRailAction::DismissReview { id: id.to_string() })
                        };
                    }
                    if let Some(id) = other.strip_prefix(PR_OPEN_PREFIX) {
                        if id.is_empty() {
                            return None;
                        }
                        let url = resolved_review_url?;
                        let lower = url.to_ascii_lowercase();
                        if lower.starts_with("https://") || lower.starts_with("http://") {
                            return Some(ShNavRailAction::OpenExternalUrl { url });
                        }
                    }
                    None
                }
            }
        }
        _ => None,
    }
}

/// Returns the keyboard shortcut hint for a right-rail item tooltip.
#[uniffi::export]
pub fn sh_nav_rail_tooltip_hint(
    item_id: String,
    active: bool,
    outline_tab_id: String,
    default_companion_tab_id: String,
) -> Option<String> {
    if item_id == SETTINGS_ITEM_ID {
        return Some("⌘,".to_string());
    }
    if item_id == format!("{DOCK_TAB_PREFIX}{outline_tab_id}") {
        return Some("⌘⇧O".to_string());
    }
    if item_id.starts_with(DOCK_TAB_PREFIX)
        && (active || item_id == format!("{DOCK_TAB_PREFIX}{default_companion_tab_id}"))
    {
        return Some("⌘\\".to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_summary_and_actions() {
        let items = vec![
            ShNavReviewItemInput {
                id: "1".into(),
                repository: "org/repo".into(),
                number: 42,
                title: "Fix bug".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
                direct: true,
                team: false,
            },
            ShNavReviewItemInput {
                id: "2".into(),
                repository: "org/repo".into(),
                number: 43,
                title: "Team PR".into(),
                updated_at: "2026-01-02T00:00:00Z".into(),
                direct: false,
                team: true,
            },
        ];
        let mut dismissed = HashMap::new();
        dismissed.insert("2".into(), "2026-01-02T00:00:00Z".into());
        let prefs = ShNavReviewFilterPrefs {
            direct: true,
            team: true,
        };
        let summary = sh_nav_rail_summarize_reviews(items, dismissed, prefs);
        assert_eq!(summary.visible_indices, vec![0]);
        assert_eq!(summary.counts, ShNavReviewCounts { direct: 1, team: 0 });
        assert_eq!(summary.dismissed_count, 1);

        assert_eq!(
            sh_nav_rail_resolve_action("settings".into(), None, None),
            Some(ShNavRailAction::OpenSettings { pane: None })
        );
        assert_eq!(
            sh_nav_rail_resolve_action(
                "pr".into(),
                Some("pr:1".into()),
                Some("https://github.com/org/repo/pull/42".into())
            ),
            Some(ShNavRailAction::OpenExternalUrl {
                url: "https://github.com/org/repo/pull/42".into()
            })
        );
    }

    #[test]
    fn chrome_and_tooltip_hints() {
        let chrome = sh_nav_rail_build_chrome("/settings/secrets".into(), 120, 0, true);
        assert!(chrome.settings_active);
        assert_eq!(chrome.needs_label, "Needs you, 120 waiting");
        assert_eq!(
            chrome.needs_badge.and_then(|b| b.text).as_deref(),
            Some("99+")
        );
        assert_eq!(
            sh_nav_rail_tooltip_hint(
                "settings".into(),
                false,
                "outline".into(),
                "companion".into()
            ),
            Some("⌘,".into())
        );
    }
}
