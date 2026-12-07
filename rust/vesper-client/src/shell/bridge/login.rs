//! Login item startup and status messaging (`Model/Login.swift`).

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrLoginItemStatus {
    Enabled,
    NotRegistered,
    RequiresApproval,
    NotFound,
    Unknown,
}

/// Whether this launch should start without a window.
#[uniffi::export]
pub fn sh_br_login_should_start_hidden(
    open_at_login: bool,
    start_hidden: bool,
    tray_enabled: bool,
    launched_at_login: bool,
) -> bool {
    launched_at_login && open_at_login && start_hidden && tray_enabled
}

/// A sentence for Settings explaining the login item's state, or `None` when nothing needs saying.
#[uniffi::export]
pub fn sh_br_login_status_message(wanted: bool, status: ShBrLoginItemStatus) -> Option<String> {
    if !wanted {
        return None;
    }
    match status {
        ShBrLoginItemStatus::RequiresApproval => Some(
            "macOS needs your OK: open System Settings › General › Login Items and allow Vesper."
                .to_string(),
        ),
        ShBrLoginItemStatus::NotFound => Some(
            "macOS couldn't find Vesper to register it. Move Vesper.app to Applications and try again."
                .to_string(),
        ),
        ShBrLoginItemStatus::NotRegistered => Some(
            "Vesper isn't registered as a login item yet. Toggle the setting off and on again."
                .to_string(),
        ),
        ShBrLoginItemStatus::Enabled | ShBrLoginItemStatus::Unknown => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_hidden_and_status_messages() {
        assert!(sh_br_login_should_start_hidden(true, true, true, true));
        assert!(!sh_br_login_should_start_hidden(true, true, false, true));
        assert!(!sh_br_login_should_start_hidden(true, true, true, false));
        assert!(!sh_br_login_should_start_hidden(true, false, true, true));
        assert_eq!(
            sh_br_login_status_message(false, ShBrLoginItemStatus::RequiresApproval),
            None
        );
        assert!(sh_br_login_status_message(true, ShBrLoginItemStatus::RequiresApproval).is_some());
        assert!(sh_br_login_status_message(true, ShBrLoginItemStatus::NotFound).is_some());
        assert!(sh_br_login_status_message(true, ShBrLoginItemStatus::NotRegistered).is_some());
        assert_eq!(
            sh_br_login_status_message(true, ShBrLoginItemStatus::Enabled),
            None
        );
    }
}
