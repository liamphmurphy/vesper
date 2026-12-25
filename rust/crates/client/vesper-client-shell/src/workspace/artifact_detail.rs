//! Pure geometry, routing, file-classification, and nav rules for `/artifacts/:id`
//! and `/artifacts/:id/review` (`ArtifactDetailLogic.swift`).

pub const MIN_SCALE: f64 = 0.05;
pub const MAX_SCALE: f64 = 8.0;
pub const DEFAULT_WIDTH: f64 = 1280.0;
pub const DEFAULT_HEIGHT: f64 = 800.0;
pub const NAV_ID: &str = "artifact-detail";
pub const BACK_TO_LIBRARY_ACTION: &str = "back-library";
pub const VERSION_PREFIX: &str = "ver:";
pub const LINK_PREFIX: &str = "link:";

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsArtifactNavVersionInput {
    pub id: String,
    pub seq: i64,
    pub label: String,
    pub note: String,
    pub review_state: Option<String>,
    pub is_current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsArtifactNavBacklinkInput {
    pub href: Option<String>,
    pub title: String,
    pub display_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsArtifactNavItem {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub icon: Option<String>,
    pub status_tone: Option<String>,
    pub trailing: Option<String>,
    pub href: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsArtifactNavSection {
    pub id: String,
    pub title: Option<String>,
    pub items: Vec<ShWsArtifactNavItem>,
    pub badge_text: Option<String>,
    pub empty_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsArtifactNavModel {
    pub id: String,
    pub title: String,
    pub sections: Vec<ShWsArtifactNavSection>,
    pub selected_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShWsArtifactNavAction {
    BackToLibrary,
    SelectVersion { version_id: String },
    OpenLink { href: String, new_tab: bool },
}

fn is_unreserved_segment(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

pub(crate) fn escape_api_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if is_unreserved_segment(b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

#[uniffi::export(default(download = false))]
pub fn sh_ws_artifact_content_path(
    artifact_id: String,
    version_id: String,
    download: bool,
) -> String {
    let base = format!(
        "/api/v1/artifacts/{}/versions/{}/content",
        escape_api_path_segment(&artifact_id),
        escape_api_path_segment(&version_id)
    );
    if download {
        format!("{base}?download=1")
    } else {
        base
    }
}

#[uniffi::export]
pub fn sh_ws_artifact_build_nav_model(
    has_artifact: bool,
    title: String,
    current_version_id: Option<String>,
    selected_version_id: Option<String>,
    mut versions: Vec<ShWsArtifactNavVersionInput>,
    backlinks: Vec<ShWsArtifactNavBacklinkInput>,
) -> ShWsArtifactNavModel {
    let mut sections: Vec<ShWsArtifactNavSection> = Vec::new();
    if has_artifact {
        versions.sort_by_key(|a| std::cmp::Reverse(a.seq));
        let version_items: Vec<ShWsArtifactNavItem> = versions
            .into_iter()
            .map(|v| {
                let status_tone = v.review_state.as_deref().map(|st| match st {
                    "approved" => "done".to_string(),
                    "changes_requested" => "human".to_string(),
                    _ => "neutral".to_string(),
                });
                ShWsArtifactNavItem {
                    id: format!("{VERSION_PREFIX}{}", v.id),
                    title: if v.label.is_empty() {
                        format!("v{}", v.seq)
                    } else {
                        v.label
                    },
                    subtitle: if v.note.is_empty() {
                        None
                    } else {
                        Some(v.note)
                    },
                    icon: None,
                    status_tone,
                    trailing: if v.is_current {
                        Some("Current".to_string())
                    } else {
                        None
                    },
                    href: None,
                }
            })
            .collect();
        let v_badge = if version_items.is_empty() {
            None
        } else {
            Some(version_items.len().to_string())
        };
        sections.push(ShWsArtifactNavSection {
            id: "versions".to_string(),
            title: Some("Versions".to_string()),
            items: version_items,
            badge_text: v_badge,
            empty_text: Some("No versions.".to_string()),
        });

        let linked: Vec<ShWsArtifactNavItem> = backlinks
            .into_iter()
            .filter_map(|m| {
                let href = m.href?;
                if href.is_empty() {
                    return None;
                }
                Some(ShWsArtifactNavItem {
                    id: format!("{LINK_PREFIX}{href}"),
                    title: m.title,
                    subtitle: m.display_id,
                    icon: Some("link".to_string()),
                    status_tone: None,
                    trailing: None,
                    href: Some(href),
                })
            })
            .collect();
        if !linked.is_empty() {
            let count = linked.len().to_string();
            sections.push(ShWsArtifactNavSection {
                id: "backlinks".to_string(),
                title: Some("Referenced by".to_string()),
                items: linked,
                badge_text: Some(count),
                empty_text: None,
            });
        }
    } else {
        sections.push(ShWsArtifactNavSection {
            id: "loading".to_string(),
            title: None,
            items: vec![],
            badge_text: None,
            empty_text: Some("Loading\u{2026}".to_string()),
        });
    }

    let active_ver_id = selected_version_id.or(current_version_id);
    ShWsArtifactNavModel {
        id: NAV_ID.to_string(),
        title,
        sections,
        selected_id: active_ver_id.map(|id| format!("{VERSION_PREFIX}{id}")),
    }
}

#[uniffi::export]
pub fn sh_ws_artifact_nav_action(
    command_kind: String,
    navigator_id: String,
    item_or_action_id: String,
    new_tab: bool,
) -> Option<ShWsArtifactNavAction> {
    if navigator_id != NAV_ID {
        return None;
    }
    match command_kind.as_str() {
        "navAction" => {
            if item_or_action_id == BACK_TO_LIBRARY_ACTION {
                Some(ShWsArtifactNavAction::BackToLibrary)
            } else {
                None
            }
        }
        "navActivate" => {
            if let Some(ver) = item_or_action_id.strip_prefix(VERSION_PREFIX) {
                Some(ShWsArtifactNavAction::SelectVersion {
                    version_id: ver.to_string(),
                })
            } else {
                item_or_action_id.strip_prefix(LINK_PREFIX).map(|href| {
                    ShWsArtifactNavAction::OpenLink {
                        href: href.to_string(),
                        new_tab,
                    }
                })
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_model_and_actions() {
        let nav = sh_ws_artifact_build_nav_model(
            true,
            "Sidebar spec".into(),
            Some("v2".into()),
            Some("v1".into()),
            vec![
                ShWsArtifactNavVersionInput {
                    id: "v1".into(),
                    seq: 1,
                    label: "v1".into(),
                    note: "Initial".into(),
                    review_state: None,
                    is_current: false,
                },
                ShWsArtifactNavVersionInput {
                    id: "v2".into(),
                    seq: 2,
                    label: "v2".into(),
                    note: "Revised".into(),
                    review_state: Some("approved".into()),
                    is_current: true,
                },
            ],
            vec![ShWsArtifactNavBacklinkInput {
                href: Some("/tickets/PAY-7".into()),
                title: "Wire sidebar".into(),
                display_id: Some("PAY-7".into()),
            }],
        );
        assert_eq!(nav.selected_id.as_deref(), Some("ver:v1"));
        assert_eq!(nav.sections.len(), 2);
        assert_eq!(nav.sections[0].items[0].id, "ver:v2");
        assert_eq!(
            nav.sections[0].items[0].trailing.as_deref(),
            Some("Current")
        );
        assert_eq!(
            nav.sections[0].items[0].status_tone.as_deref(),
            Some("done")
        );

        assert_eq!(
            sh_ws_artifact_nav_action(
                "navAction".into(),
                NAV_ID.into(),
                BACK_TO_LIBRARY_ACTION.into(),
                false
            ),
            Some(ShWsArtifactNavAction::BackToLibrary)
        );
        assert_eq!(
            sh_ws_artifact_nav_action("navActivate".into(), NAV_ID.into(), "ver:v1".into(), false),
            Some(ShWsArtifactNavAction::SelectVersion {
                version_id: "v1".into()
            })
        );
        assert_eq!(
            sh_ws_artifact_nav_action(
                "navActivate".into(),
                NAV_ID.into(),
                "link:/tickets/PAY-7".into(),
                true
            ),
            Some(ShWsArtifactNavAction::OpenLink {
                href: "/tickets/PAY-7".into(),
                new_tab: true
            })
        );
    }
}
