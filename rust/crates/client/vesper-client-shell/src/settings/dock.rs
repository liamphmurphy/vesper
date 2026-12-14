//! Dock icon menu, new-chat persona links, download progress, and show/hide action (`DockModel.swift`).

use std::sync::OnceLock;

use regex::Regex;

use super::tray::{
    ShSetInboxItemInput, ShSetTrayAction, ShSetTrayMenuItem, clip_label_str,
    newest_needs_you_indices_ref,
};

/// Minimal persona summary for the Dock menu.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetPersonaSummary {
    pub id: String,
    pub name: String,
}

/// Input bundle for `sh_set_dock_build_menu`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetDockMenuInput {
    pub items: Vec<ShSetInboxItemInput>,
    pub personas: Vec<ShSetPersonaSummary>,
    pub screenshot: bool,
    pub max_items: i64,
    pub max_personas: i64,
}

pub(crate) fn is_uuid_str(s: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$")
            .unwrap()
    });
    re.is_match(s)
}

/// Returns `/chat?new` or `/chat?new&persona=<id>` when `persona_id` is a valid UUID.
#[uniffi::export(default(persona_id = None))]
pub fn sh_set_dock_new_chat_href(persona_id: Option<String>) -> String {
    if let Some(id) = persona_id
        && is_uuid_str(&id)
    {
        return format!("/chat?new&persona={id}");
    }
    "/chat?new".into()
}

/// Builds the Dock context menu items.
#[uniffi::export]
pub fn sh_set_dock_build_menu(input: ShSetDockMenuInput) -> Vec<ShSetTrayMenuItem> {
    let mut out = Vec::new();
    let max_items = input.max_items.max(0) as usize;
    let max_personas = input.max_personas.max(0) as usize;

    let needs_idx = newest_needs_you_indices_ref(&input.items);
    if !needs_idx.is_empty() {
        out.push(ShSetTrayMenuItem::Header {
            label: format!("Needs you ({})", needs_idx.len()),
        });
        for &idx in needs_idx.iter().take(max_items) {
            let item = &input.items[idx as usize];
            let href = if item.href.is_empty() {
                "/inbox".to_string()
            } else {
                item.href.clone()
            };
            out.push(ShSetTrayMenuItem::Item {
                label: clip_label_str(&item.title, 48),
                action: ShSetTrayAction::OpenHref { href },
                enabled: true,
                accelerator: None,
            });
        }
        if needs_idx.len() > max_items {
            out.push(ShSetTrayMenuItem::Item {
                label: format!("Show all {} in Inbox…", needs_idx.len()),
                action: ShSetTrayAction::OpenHref {
                    href: "/inbox".into(),
                },
                enabled: true,
                accelerator: None,
            });
        }
        out.push(ShSetTrayMenuItem::Separator);
    }

    out.push(ShSetTrayMenuItem::Item {
        label: "New Chat".into(),
        action: ShSetTrayAction::OpenHref {
            href: sh_set_dock_new_chat_href(None),
        },
        enabled: true,
        accelerator: None,
    });

    for p in input
        .personas
        .iter()
        .filter(|p| is_uuid_str(&p.id) && !p.name.trim().is_empty())
        .take(max_personas)
    {
        let name = p.name.trim();
        out.push(ShSetTrayMenuItem::Item {
            label: clip_label_str(&format!("New Chat with {name}"), 48),
            action: ShSetTrayAction::OpenHref {
                href: sh_set_dock_new_chat_href(Some(p.id.clone())),
            },
            enabled: true,
            accelerator: None,
        });
    }

    out.push(ShSetTrayMenuItem::Separator);
    out.push(ShSetTrayMenuItem::Item {
        label: "Quick Capture…".into(),
        action: ShSetTrayAction::QuickCapture,
        enabled: true,
        accelerator: None,
    });
    if input.screenshot {
        out.push(ShSetTrayMenuItem::Item {
            label: "Screenshot to Chat…".into(),
            action: ShSetTrayAction::Screenshot,
            enabled: true,
            accelerator: None,
        });
    }
    out
}

/// Dock progress fraction (`0.0..=1.0`) while downloading a run image with known size, else `-1.0`.
#[uniffi::export]
pub fn sh_set_dock_progress(
    phase: String,
    downloaded_bytes: Option<i64>,
    total_bytes: Option<i64>,
) -> f64 {
    if phase != "downloading" {
        return -1.0;
    }
    let (Some(done), Some(total)) = (downloaded_bytes, total_bytes) else {
        return -1.0;
    };
    if total <= 0 {
        return -1.0;
    }
    ((done as f64) / (total as f64)).clamp(0.0, 1.0)
}

/// Returns `"hide"` when Vesper is focused with visible windows, else `"show"`.
#[uniffi::export]
pub fn sh_set_dock_show_hide_action(app_focused: bool, visible_windows: i64) -> String {
    if app_focused && visible_windows > 0 {
        "hide".into()
    } else {
        "show".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P1: &str = "6a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";

    #[test]
    fn new_chat_href_progress_and_show_hide() {
        assert_eq!(sh_set_dock_new_chat_href(None), "/chat?new");
        assert_eq!(
            sh_set_dock_new_chat_href(Some(P1.into())),
            format!("/chat?new&persona={P1}")
        );
        assert_eq!(
            sh_set_dock_new_chat_href(Some("x&next=//evil".into())),
            "/chat?new"
        );
        assert_eq!(
            sh_set_dock_progress("downloading".into(), Some(1), Some(4)),
            0.25
        );
        assert_eq!(
            sh_set_dock_progress("downloading".into(), Some(5), Some(4)),
            1.0
        );
        assert_eq!(
            sh_set_dock_progress("downloading".into(), Some(1), Some(0)),
            -1.0
        );
        assert_eq!(sh_set_dock_show_hide_action(true, 1), "hide");
        assert_eq!(sh_set_dock_show_hide_action(false, 1), "show");
        assert_eq!(sh_set_dock_show_hide_action(true, 0), "show");
    }

    #[test]
    fn dock_menu_filters_bad_personas() {
        let menu = sh_set_dock_build_menu(ShSetDockMenuInput {
            items: vec![],
            personas: vec![
                ShSetPersonaSummary {
                    id: "bad".into(),
                    name: "Bad".into(),
                },
                ShSetPersonaSummary {
                    id: P1.into(),
                    name: "Meow".into(),
                },
            ],
            screenshot: false,
            max_items: 5,
            max_personas: 6,
        });
        assert!(matches!(
            &menu[0],
            ShSetTrayMenuItem::Item { label, .. } if label == "New Chat"
        ));
        assert!(matches!(
            &menu[1],
            ShSetTrayMenuItem::Item { label, .. } if label == "New Chat with Meow"
        ));
    }
}
