//! Blind War Room & Calibrated Decision Ledger sidebar navigator routing (`WarRoomNav.swift`).

use super::command_input::ShNavCommandInput;

const NAV_ID: &str = "war-room";
const SECTION_PICKER_ID: &str = "war_room.section";
const SEARCH_ID: &str = "war_room.search";
const REFRESH_ACTION_ID: &str = "war_room.refresh";
const NEW_SESSION_ACTION_ID: &str = "war_room.new_session";
const RERUN_SESSION_MENU_ID: &str = "war_room.rerun_session";
const DELETE_SESSION_MENU_ID: &str = "war_room.delete_session";
const OPEN_KNOWLEDGE_MENU_ID: &str = "war_room.open_knowledge";

const OVERVIEW_LEDGER_ITEM_ID: &str = "overview:ledger";
const OVERVIEW_CALIBRATION_ITEM_ID: &str = "overview:calibration";
const OVERVIEW_SESSIONS_ITEM_ID: &str = "overview:sessions";
const SESSION_PREFIX: &str = "session:";
const FILTER_PREFIX: &str = "filter:";
const DECISION_PREFIX: &str = "decision:";

/// Routed action for `WarRoomNav.action(for:)`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavWarRoomAction {
    Refresh,
    NewSession,
    Search { value: String },
    SelectSection { section: String },
    SelectSession { id: String },
    RerunSession { id: String },
    DeleteSession { id: String },
    SelectLedgerFilter { filter: String },
    SelectDecision { id: String },
    OpenKnowledge { decision_id: String },
}

/// Resolves the selected nav item id for War Room.
#[uniffi::export]
pub fn sh_nav_war_room_selected_id(
    section: String,
    selected_session_id: Option<String>,
    selected_decision_id: Option<String>,
    decision_visible: bool,
    ledger_filter: String,
) -> Option<String> {
    match section.as_str() {
        "sessions" => selected_session_id.map(|id| format!("{SESSION_PREFIX}{id}")),
        "ledger" => {
            if decision_visible && let Some(id) = selected_decision_id {
                return Some(format!("{DECISION_PREFIX}{id}"));
            }
            Some(format!("{FILTER_PREFIX}{ledger_filter}"))
        }
        "calibration" => Some(OVERVIEW_CALIBRATION_ITEM_ID.to_string()),
        _ => None,
    }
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
            OPEN_KNOWLEDGE_MENU_ID => {
                let decision_id = cmd.value?.strip_prefix(DECISION_PREFIX)?.to_string();
                Some(ShNavWarRoomAction::OpenKnowledge { decision_id })
            }
            _ => None,
        },
        "navPicker" if cmd.target_id == SECTION_PICKER_ID => {
            let v = cmd.value?;
            if matches!(v.as_str(), "sessions" | "ledger" | "calibration") {
                Some(ShNavWarRoomAction::SelectSection { section: v })
            } else {
                None
            }
        }
        "navSearch" if cmd.target_id == SEARCH_ID => Some(ShNavWarRoomAction::Search {
            value: cmd.value.unwrap_or_default(),
        }),
        "navActivate" => {
            let item = cmd.target_id;
            if item == OVERVIEW_LEDGER_ITEM_ID {
                return Some(ShNavWarRoomAction::SelectSection {
                    section: "ledger".to_string(),
                });
            }
            if item == OVERVIEW_CALIBRATION_ITEM_ID {
                return Some(ShNavWarRoomAction::SelectSection {
                    section: "calibration".to_string(),
                });
            }
            if item == OVERVIEW_SESSIONS_ITEM_ID {
                return Some(ShNavWarRoomAction::SelectSection {
                    section: "sessions".to_string(),
                });
            }
            if let Some(id) = item.strip_prefix(SESSION_PREFIX) {
                return Some(ShNavWarRoomAction::SelectSession { id: id.to_string() });
            }
            if let Some(raw) = item.strip_prefix(FILTER_PREFIX) {
                if matches!(raw, "all" | "due" | "open" | "reviewed") {
                    return Some(ShNavWarRoomAction::SelectLedgerFilter {
                        filter: raw.to_string(),
                    });
                }
                return None;
            }
            if let Some(id) = item.strip_prefix(DECISION_PREFIX) {
                return Some(ShNavWarRoomAction::SelectDecision { id: id.to_string() });
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn war_room_selection_and_routing() {
        assert_eq!(
            sh_nav_war_room_selected_id(
                "ledger".into(),
                None,
                Some("d1".into()),
                true,
                "due".into()
            ),
            Some("decision:d1".into())
        );
        assert_eq!(
            sh_nav_war_room_route_command(ShNavCommandInput {
                kind: "navActivate".into(),
                nav_id: "war-room".into(),
                target_id: "filter:due".into(),
                value: None,
                menu_item_id: None,
                new_tab: false,
            }),
            Some(ShNavWarRoomAction::SelectLedgerFilter {
                filter: "due".into()
            })
        );
    }
}
