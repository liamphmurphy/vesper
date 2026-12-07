//! Shell command routing for native screens (`NativeCommandRouting.swift`).

/// Returns whether a shell command belongs to the active native screen.
#[uniffi::export]
pub fn sh_nav_is_screen_command(
    command_kind: String,
    command_nav_id: Option<String>,
    navigator_id: Option<String>,
) -> bool {
    match command_kind.as_str() {
        "toolbarAction"
        | "titleAction"
        | "inspectorVisibility"
        | "inspectorSelectTab"
        | "inspectorAction"
        | "inspectorChange"
        | "inspectorToggle"
        | "panelEvent" => true,
        "navActivate" | "navAction" | "navPicker" | "navFilter" | "navSearch" | "navToggle" => {
            matches!((command_nav_id, navigator_id), (Some(a), Some(b)) if a == b)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_command_routing() {
        assert!(sh_nav_is_screen_command("toolbarAction".into(), None, None));
        assert!(sh_nav_is_screen_command(
            "navActivate".into(),
            Some("knowledge".into()),
            Some("knowledge".into())
        ));
        assert!(!sh_nav_is_screen_command(
            "navActivate".into(),
            Some("knowledge".into()),
            Some("chat".into())
        ));
        assert!(!sh_nav_is_screen_command(
            "navActivate".into(),
            Some("knowledge".into()),
            None
        ));
        assert!(!sh_nav_is_screen_command("navigate".into(), None, None));
    }
}
