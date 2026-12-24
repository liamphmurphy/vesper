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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_hidden_and_status_messages() {
        assert!(sh_br_login_should_start_hidden(true, true, true, true));
        assert!(!sh_br_login_should_start_hidden(true, true, false, true));
        assert!(!sh_br_login_should_start_hidden(true, true, true, false));
        assert!(!sh_br_login_should_start_hidden(true, false, true, true));
    }
}
