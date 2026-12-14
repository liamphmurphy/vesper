//! Sidebar tree visibility, ancestor path lookup, and Apps menu grouping (`SidebarTree.swift`).

use std::collections::HashMap;

/// Flat arena node for a `NavItem`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavSidebarNode {
    pub id: String,
    pub expanded: bool,
    pub children: Vec<u32>,
}

/// Top-level section in a `NavModel`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavSidebarSection {
    pub id: String,
    pub collapsed: bool,
    pub roots: Vec<u32>,
}

/// Section id and ancestor folder item ids wrapping a target node.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavSidebarPath {
    pub section_id: String,
    pub ancestors: Vec<String>,
}

/// One group of indices in the Apps menu.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavAppsMenuGroup {
    pub title: String,
    pub indices: Vec<u32>,
}

/// Outcome of clicking a left-sidebar area button.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavAreaClickOutcome {
    Navigate { href: String },
    OpenInNewTab { href: String },
    ShowAppsMenu,
}

fn walk_visible(
    target_id: &str,
    item_indices: &[u32],
    nodes: &[ShNavSidebarNode],
    expanded_overrides: &HashMap<String, bool>,
) -> bool {
    for &idx in item_indices {
        let Some(node) = nodes.get(idx as usize) else {
            continue;
        };
        if node.id == target_id {
            return true;
        }
        if !node.children.is_empty() {
            let expanded = expanded_overrides
                .get(&node.id)
                .copied()
                .unwrap_or(node.expanded);
            if expanded && walk_visible(target_id, &node.children, nodes, expanded_overrides) {
                return true;
            }
        }
    }
    false
}

/// Returns true when `target_id` exists in `sections` and its section and all ancestor folders are expanded.
#[uniffi::export]
pub fn sh_nav_sidebar_is_visible(
    target_id: String,
    sections: Vec<ShNavSidebarSection>,
    nodes: Vec<ShNavSidebarNode>,
    expanded_overrides: HashMap<String, bool>,
    collapsed_overrides: HashMap<String, bool>,
) -> bool {
    for section in &sections {
        let collapsed = collapsed_overrides
            .get(&section.id)
            .copied()
            .unwrap_or(section.collapsed);
        if collapsed {
            continue;
        }
        if walk_visible(&target_id, &section.roots, &nodes, &expanded_overrides) {
            return true;
        }
    }
    false
}

fn walk_path(
    target_id: &str,
    item_indices: &[u32],
    nodes: &[ShNavSidebarNode],
    trail: &mut Vec<String>,
) -> bool {
    for &idx in item_indices {
        let Some(node) = nodes.get(idx as usize) else {
            continue;
        };
        if node.id == target_id {
            return true;
        }
        if !node.children.is_empty() {
            trail.push(node.id.clone());
            if walk_path(target_id, &node.children, nodes, trail) {
                return true;
            }
            trail.pop();
        }
    }
    false
}

/// Finds the section id and ancestor folder ids wrapping `target_id`.
#[uniffi::export]
pub fn sh_nav_sidebar_path(
    target_id: String,
    sections: Vec<ShNavSidebarSection>,
    nodes: Vec<ShNavSidebarNode>,
) -> Option<ShNavSidebarPath> {
    for section in &sections {
        let mut trail = Vec::new();
        if walk_path(&target_id, &section.roots, &nodes, &mut trail) {
            return Some(ShNavSidebarPath {
                section_id: section.id.clone(),
                ancestors: trail,
            });
        }
    }
    None
}

/// Groups app IDs into `"Your apps"` (`app:*`) and `"Tools"` (everything else), omitting empty groups.
#[uniffi::export]
pub fn sh_nav_sidebar_apps_menu_groups(app_ids: Vec<String>) -> Vec<ShNavAppsMenuGroup> {
    let mut yours = Vec::new();
    let mut tools = Vec::new();
    for (idx, id) in app_ids.iter().enumerate() {
        if id.starts_with("app:") {
            yours.push(idx as u32);
        } else {
            tools.push(idx as u32);
        }
    }
    let mut sections = Vec::new();
    if !yours.is_empty() {
        sections.push(ShNavAppsMenuGroup {
            title: "Your apps".to_string(),
            indices: yours,
        });
    }
    if !tools.is_empty() {
        sections.push(ShNavAppsMenuGroup {
            title: "Tools".to_string(),
            indices: tools,
        });
    }
    sections
}

/// Decides what clicking a left-sidebar area button does.
#[uniffi::export(default(is_apps_button = false, has_apps = false))]
pub fn sh_nav_sidebar_area_click(
    href: String,
    is_apps_button: bool,
    has_apps: bool,
    command_click: bool,
) -> ShNavAreaClickOutcome {
    if command_click {
        return ShNavAreaClickOutcome::OpenInNewTab { href };
    }
    if is_apps_button && has_apps {
        return ShNavAreaClickOutcome::ShowAppsMenu;
    }
    ShNavAreaClickOutcome::Navigate { href }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_visibility_and_path() {
        let nodes = vec![
            ShNavSidebarNode {
                id: "folder".into(),
                expanded: false,
                children: vec![1],
            },
            ShNavSidebarNode {
                id: "leaf".into(),
                expanded: false,
                children: vec![],
            },
        ];
        let sections = vec![ShNavSidebarSection {
            id: "sec".into(),
            collapsed: false,
            roots: vec![0],
        }];
        assert!(!sh_nav_sidebar_is_visible(
            "leaf".into(),
            sections.clone(),
            nodes.clone(),
            HashMap::new(),
            HashMap::new()
        ));
        let mut overrides = HashMap::new();
        overrides.insert("folder".into(), true);
        assert!(sh_nav_sidebar_is_visible(
            "leaf".into(),
            sections.clone(),
            nodes.clone(),
            overrides,
            HashMap::new()
        ));
        let path = sh_nav_sidebar_path("leaf".into(), sections, nodes).unwrap();
        assert_eq!(path.section_id, "sec");
        assert_eq!(path.ancestors, vec!["folder"]);
    }

    #[test]
    fn apps_menu_and_area_click() {
        let groups = sh_nav_sidebar_apps_menu_groups(vec![
            "tool:http".into(),
            "app:crm".into(),
            "tool:prs".into(),
        ]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].title, "Your apps");
        assert_eq!(groups[0].indices, vec![1]);
        assert_eq!(groups[1].title, "Tools");
        assert_eq!(groups[1].indices, vec![0, 2]);

        assert_eq!(
            sh_nav_sidebar_area_click("/apps".into(), true, true, false),
            ShNavAreaClickOutcome::ShowAppsMenu
        );
        assert_eq!(
            sh_nav_sidebar_area_click("/apps".into(), true, true, true),
            ShNavAreaClickOutcome::OpenInNewTab {
                href: "/apps".into()
            }
        );
    }
}
