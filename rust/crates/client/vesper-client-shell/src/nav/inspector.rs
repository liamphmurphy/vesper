//! Native inspector visibility, tab routing, and sizing math (`InspectorLogic.swift`).

/// Minimum, maximum, and preferred inspector width in points.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShNavInspectorThickness {
    pub min: f64,
    pub max: f64,
    pub preferred: f64,
}

/// Minimal tab descriptor for inspector logic.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavInspectorTabRef {
    pub id: String,
    pub kind: String,
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspector_active_tab_index() {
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
    }
}
