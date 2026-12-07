//! Native inspector visibility, tab routing, and sizing math (`InspectorLogic.swift`).

/// Minimum, maximum, and preferred inspector width in points.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShNavInspectorThickness {
    pub min: f64,
    pub max: f64,
    pub preferred: f64,
}

/// Popout inspector window size in points.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShNavInspectorPopoutSize {
    pub width: f64,
    pub height: f64,
}

/// Minimal tab descriptor for inspector logic.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavInspectorTabRef {
    pub id: String,
    pub kind: String,
}

const RAIL_DOCK_TAB_PREFIX: &str = "dock.tab:";

/// Returns the index of the active tab in `tabs`, falling back to `0` when `active_tab_id` is absent.
#[uniffi::export]
pub fn sh_nav_inspector_active_tab_index(
    tabs: Vec<ShNavInspectorTabRef>,
    active_tab_id: Option<String>,
) -> Option<u32> {
    if tabs.is_empty() {
        return None;
    }
    if let Some(id) = active_tab_id
        && let Some(pos) = tabs.iter().position(|t| t.id == id)
    {
        return Some(pos as u32);
    }
    Some(0)
}

/// True when the native inspector split pane should be expanded.
#[uniffi::export]
pub fn sh_nav_inspector_should_show_native(
    has_model: bool,
    open: bool,
    popped_out: bool,
    tabs: Vec<ShNavInspectorTabRef>,
    active_tab_id: Option<String>,
) -> bool {
    if popped_out || !has_model || !open {
        return false;
    }
    let Some(idx) = sh_nav_inspector_active_tab_index(tabs.clone(), active_tab_id) else {
        return false;
    };
    tabs.get(idx as usize).is_some_and(|t| t.kind != "web")
}

/// True when toggling the inspector should animate the native split view item directly.
#[uniffi::export]
pub fn sh_nav_inspector_handles_toggle_natively(
    has_model: bool,
    popped_out: bool,
    tabs: Vec<ShNavInspectorTabRef>,
    active_tab_id: Option<String>,
) -> bool {
    if popped_out || !has_model {
        return false;
    }
    let Some(idx) = sh_nav_inspector_active_tab_index(tabs.clone(), active_tab_id) else {
        return false;
    };
    tabs.get(idx as usize).is_some_and(|t| t.kind != "web")
}

/// True when `tab_id` exists in `tabs` and is not a `"web"` tab.
#[uniffi::export]
pub fn sh_nav_inspector_is_native_tab(tab_id: String, tabs: Vec<ShNavInspectorTabRef>) -> bool {
    tabs.iter()
        .find(|t| t.id == tab_id)
        .is_some_and(|t| t.kind != "web")
}

/// Returns thickness bounds for `"regular"`, `"wide"`, or `"max"` (default `"regular"`).
#[uniffi::export]
pub fn sh_nav_inspector_thickness(width: Option<String>) -> ShNavInspectorThickness {
    match width.as_deref().unwrap_or("regular") {
        "wide" => ShNavInspectorThickness {
            min: 360.0,
            max: 960.0,
            preferred: 540.0,
        },
        "max" => ShNavInspectorThickness {
            min: 420.0,
            max: 1120.0,
            preferred: 760.0,
        },
        _ => ShNavInspectorThickness {
            min: 280.0,
            max: 640.0,
            preferred: 360.0,
        },
    }
}

/// Returns popout window dimensions for `"regular"`, `"wide"`, or `"max"`.
#[uniffi::export]
pub fn sh_nav_inspector_popout_size(width: Option<String>) -> ShNavInspectorPopoutSize {
    match width.as_deref().unwrap_or("regular") {
        "wide" => ShNavInspectorPopoutSize {
            width: 560.0,
            height: 740.0,
        },
        "max" => ShNavInspectorPopoutSize {
            width: 740.0,
            height: 780.0,
        },
        _ => ShNavInspectorPopoutSize {
            width: 380.0,
            height: 680.0,
        },
    }
}

/// Computes desired inspector width clamped to `[min, max]` while preserving `min_content_width`.
#[uniffi::export]
pub fn sh_nav_inspector_desired_width(
    width: Option<String>,
    available_width: f64,
    min_content_width: f64,
) -> f64 {
    let spec = sh_nav_inspector_thickness(width);
    let max_by_space = spec.min.max(available_width - min_content_width);
    spec.preferred.min(spec.max.min(max_by_space))
}

/// The `NSSplitView` divider index separating main content from the trailing inspector.
#[uniffi::export]
pub fn sh_nav_inspector_divider_index(has_sidebar: bool) -> i64 {
    if has_sidebar { 1 } else { 0 }
}

/// Extracts the dock tab id from `"dock.tab:<id>"`.
#[uniffi::export]
pub fn sh_nav_inspector_rail_dock_tab_id(rail_item_id: String) -> Option<String> {
    let suffix = rail_item_id.strip_prefix(RAIL_DOCK_TAB_PREFIX)?;
    if suffix.is_empty() {
        None
    } else {
        Some(suffix.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspector_sizing_and_tabs() {
        let tabs = vec![
            ShNavInspectorTabRef {
                id: "chat".into(),
                kind: "companion".into(),
            },
            ShNavInspectorTabRef {
                id: "web".into(),
                kind: "web".into(),
            },
        ];
        assert_eq!(
            sh_nav_inspector_active_tab_index(tabs.clone(), Some("missing".into())),
            Some(0)
        );
        assert!(sh_nav_inspector_should_show_native(
            true,
            true,
            false,
            tabs.clone(),
            Some("chat".into())
        ));
        assert!(!sh_nav_inspector_should_show_native(
            true,
            true,
            false,
            tabs,
            Some("web".into())
        ));
        assert_eq!(
            sh_nav_inspector_desired_width(Some("wide".into()), 800.0, 380.0),
            420.0
        );
        assert_eq!(
            sh_nav_inspector_rail_dock_tab_id("dock.tab:outline".into()),
            Some("outline".into())
        );
        assert_eq!(sh_nav_inspector_rail_dock_tab_id("dock.tab:".into()), None);
    }
}
