//! Blind War Room sidebar navigator routing (`WarRoomNav.swift`).

use super::command_input::ShNavCommandInput;

const NAV_ID: &str = "war-room";
const SEARCH_ID: &str = "war_room.search";
const REFRESH_ACTION_ID: &str = "war_room.refresh";
const NEW_SESSION_ACTION_ID: &str = "war_room.new_session";
const RERUN_SESSION_MENU_ID: &str = "war_room.rerun_session";
const DELETE_SESSION_MENU_ID: &str = "war_room.delete_session";

const SESSION_PREFIX: &str = "session:";

/// Routed action for `WarRoomNav.action(for:)`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavWarRoomAction {
    Refresh,
    NewSession,
    Search { value: String },
    SelectSession { id: String },
    RerunSession { id: String },
    DeleteSession { id: String },
}

/// Resolves the selected nav item id for War Room.
#[uniffi::export]
pub fn sh_nav_war_room_selected_id(selected_session_id: Option<String>) -> Option<String> {
    selected_session_id.map(|id| format!("{SESSION_PREFIX}{id}"))
}

/// Routes a `NativeCommand` for `WarRoomNav`.
#[uniffi::export]
pub fn sh_nav_war_room_route_command(cmd: ShNavCommandInput) -> Option<ShNavWarRoomAction> {
    if cmd.nav_id != NAV_ID {
        return None;
    }
    match cmd.kind.as_str() {
        "navAction" => match cmd.target_id.as_str() {
            REFRESH_ACTION_ID => Some(ShNavWarRoomAction::Refresh),
            NEW_SESSION_ACTION_ID => Some(ShNavWarRoomAction::NewSession),
            RERUN_SESSION_MENU_ID => {
                let id = cmd.value?.strip_prefix(SESSION_PREFIX)?.to_string();
                Some(ShNavWarRoomAction::RerunSession { id })
            }
            DELETE_SESSION_MENU_ID => {
                let id = cmd.value?.strip_prefix(SESSION_PREFIX)?.to_string();
                Some(ShNavWarRoomAction::DeleteSession { id })
            }
            _ => None,
        },
        "navSearch" if cmd.target_id == SEARCH_ID => Some(ShNavWarRoomAction::Search {
            value: cmd.value.unwrap_or_default(),
        }),
        "navActivate" => cmd
            .target_id
            .strip_prefix(SESSION_PREFIX)
            .map(|id| ShNavWarRoomAction::SelectSession { id: id.to_string() }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn war_room_selection_and_routing() {
        assert_eq!(
            sh_nav_war_room_selected_id(Some("s1".into())),
            Some("session:s1".into())
        );
        assert_eq!(
            sh_nav_war_room_route_command(ShNavCommandInput {
                kind: "navActivate".into(),
                nav_id: "war-room".into(),
                target_id: "session:s1".into(),
                value: None,
                menu_item_id: None,
                new_tab: false,
            }),
            Some(ShNavWarRoomAction::SelectSession { id: "s1".into() })
        );
    }
}
