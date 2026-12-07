//! Map & Places sidebar navigator icons, formatting, and command routing (`MapPlacesNav.swift`).

use super::command_input::ShNavCommandInput;

const NAV_ID: &str = "maps";
const TRANSPORT_PICKER_ID: &str = "maps.transport";
const ADD_MENU_ACTION_ID: &str = "maps.add";
const SET_HOME_ACTION_ID: &str = "maps.set_home";
const ADD_STAY_ACTION_ID: &str = "maps.add_stay";
const ADD_SAVED_ACTION_ID: &str = "maps.add_saved";
const OPEN_APPLE_MAPS_ACTION_ID: &str = "maps.open_apple_maps";
const PREV_DAY_ACTION_ID: &str = "maps.prev_day";
const TODAY_ACTION_ID: &str = "maps.today";
const NEXT_DAY_ACTION_ID: &str = "maps.next_day";

const ANCHOR_ITEM_ID: &str = "anchor:current";
const STOP_PREFIX: &str = "stop:";
const SAVED_PLACE_PREFIX: &str = "place:";
const LAYER_CALENDAR_ITEM_ID: &str = "layer:calendar";
const LAYER_ROUTES_ITEM_ID: &str = "layer:routes";
const LAYER_SAVED_ITEM_ID: &str = "layer:saved";
const LAYER_EXPLORATION_ITEM_ID: &str = "layer:exploration";
const APPLE_MAPS_ITEM_ID: &str = "action:apple_maps";

/// Routed action for `MapPlacesNav.action(for:)`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavMapPlacesAction {
    SetHome,
    AddStay,
    AddSavedPlace,
    OpenAppleMaps,
    ShiftDay { delta: i64 },
    JumpToday,
    SetTransport { mode: String },
    ToggleLayer { layer: String },
    FocusStop { id: String },
    FocusSavedPlace { id: String },
}

/// Icon name for a resolved anchor source.
#[uniffi::export]
pub fn sh_nav_maps_anchor_icon(source: String) -> String {
    match source.as_str() {
        "home" => "home",
        "datedStay" | "calendarLodging" => "bed",
        "currentLocation" => "location",
        _ => "pin",
    }
    .to_string()
}

/// Icon name for a saved place kind.
#[uniffi::export]
pub fn sh_nav_maps_saved_place_icon(kind: String) -> String {
    match kind.as_str() {
        "home" => "home",
        "stay" => "bed",
        "work" => "briefcase",
        _ => "star",
    }
    .to_string()
}

/// Formats the day route badge text (`"42m · 12.3 mi"`), or `None` if `total_drive_minutes <= 0`.
#[uniffi::export]
pub fn sh_nav_maps_route_badge_text(
    total_drive_minutes: i64,
    total_drive_miles: f64,
) -> Option<String> {
    if total_drive_minutes > 0 {
        Some(format!(
            "{total_drive_minutes}m · {total_drive_miles:.1} mi"
        ))
    } else {
        None
    }
}

/// Routes a `NativeCommand` for `MapPlacesNav`.
#[uniffi::export]
pub fn sh_nav_maps_route_command(cmd: ShNavCommandInput) -> Option<ShNavMapPlacesAction> {
    if cmd.nav_id != NAV_ID {
        return None;
    }
    match cmd.kind.as_str() {
        "navAction" => match cmd.target_id.as_str() {
            ADD_MENU_ACTION_ID => match cmd.menu_item_id.as_deref() {
                Some(ADD_STAY_ACTION_ID) => Some(ShNavMapPlacesAction::AddStay),
                Some(ADD_SAVED_ACTION_ID) => Some(ShNavMapPlacesAction::AddSavedPlace),
                _ => Some(ShNavMapPlacesAction::SetHome),
            },
            SET_HOME_ACTION_ID => Some(ShNavMapPlacesAction::SetHome),
            ADD_STAY_ACTION_ID => Some(ShNavMapPlacesAction::AddStay),
            ADD_SAVED_ACTION_ID => Some(ShNavMapPlacesAction::AddSavedPlace),
            OPEN_APPLE_MAPS_ACTION_ID => Some(ShNavMapPlacesAction::OpenAppleMaps),
            PREV_DAY_ACTION_ID => Some(ShNavMapPlacesAction::ShiftDay { delta: -1 }),
            TODAY_ACTION_ID => Some(ShNavMapPlacesAction::JumpToday),
            NEXT_DAY_ACTION_ID => Some(ShNavMapPlacesAction::ShiftDay { delta: 1 }),
            _ => None,
        },
        "navPicker" if cmd.target_id == TRANSPORT_PICKER_ID => {
            let v = cmd.value?;
            if matches!(v.as_str(), "Drive" | "Walk" | "Transit") {
                Some(ShNavMapPlacesAction::SetTransport { mode: v })
            } else {
                None
            }
        }
        "navActivate" => match cmd.target_id.as_str() {
            ANCHOR_ITEM_ID => Some(ShNavMapPlacesAction::SetHome),
            APPLE_MAPS_ITEM_ID => Some(ShNavMapPlacesAction::OpenAppleMaps),
            LAYER_CALENDAR_ITEM_ID => Some(ShNavMapPlacesAction::ToggleLayer {
                layer: "calendar".to_string(),
            }),
            LAYER_ROUTES_ITEM_ID => Some(ShNavMapPlacesAction::ToggleLayer {
                layer: "routes".to_string(),
            }),
            LAYER_SAVED_ITEM_ID => Some(ShNavMapPlacesAction::ToggleLayer {
                layer: "saved".to_string(),
            }),
            LAYER_EXPLORATION_ITEM_ID => Some(ShNavMapPlacesAction::ToggleLayer {
                layer: "exploration".to_string(),
            }),
            other => {
                if let Some(id) = other.strip_prefix(STOP_PREFIX) {
                    return Some(ShNavMapPlacesAction::FocusStop { id: id.to_string() });
                }
                if let Some(id) = other.strip_prefix(SAVED_PLACE_PREFIX) {
                    return Some(ShNavMapPlacesAction::FocusSavedPlace { id: id.to_string() });
                }
                None
            }
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_formatting_and_routing() {
        assert_eq!(
            sh_nav_maps_route_badge_text(42, 12.34),
            Some("42m · 12.3 mi".into())
        );
        assert_eq!(sh_nav_maps_route_badge_text(0, 0.0), None);
        assert_eq!(
            sh_nav_maps_route_command(ShNavCommandInput {
                kind: "navActivate".into(),
                nav_id: "maps".into(),
                target_id: "stop:ev-1".into(),
                value: None,
                menu_item_id: None,
                new_tab: false,
            }),
            Some(ShNavMapPlacesAction::FocusStop { id: "ev-1".into() })
        );
    }
}
