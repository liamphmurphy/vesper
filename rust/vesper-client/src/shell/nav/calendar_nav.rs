//! Calendar & Reminders sidebar navigator helpers and command routing (`CalendarNav.swift`).

use std::collections::HashMap;

use super::command_input::ShNavCommandInput;

const NAV_ID: &str = "calendar";
const SEARCH_ID: &str = "calendar.search";
const RANGE_PICKER_ID: &str = "calendar.range";
const FOCUS_FILTER_ID: &str = "calendar.focus";
const SYNC_ACTION_ID: &str = "calendar.sync";
const NEW_MENU_ACTION_ID: &str = "calendar.new";
const NEW_EVENT_MENU_ID: &str = "calendar.new_event";
const NEW_REMINDER_MENU_ID: &str = "calendar.new_reminder";
const SOURCES_ACTION_ID: &str = "calendar.sources";
const PREV_RANGE_ACTION_ID: &str = "calendar.prev";
const TODAY_ACTION_ID: &str = "calendar.today";
const NEXT_RANGE_ACTION_ID: &str = "calendar.next";
const TOGGLE_COMPLETED_ACTION_ID: &str = "calendar.toggle_completed";

const ALL_CALENDARS_ITEM_ID: &str = "cal:all";
const CALENDAR_PREFIX: &str = "cal:";
const FREE_SLOTS_ITEM_ID: &str = "view:free_slots";
const PROPOSALS_ITEM_ID: &str = "view:proposals";
const ALL_REMINDERS_ITEM_ID: &str = "rem:all";
const REMINDER_LIST_PREFIX: &str = "rem:list:";
const APPLE_SOURCE_ITEM_ID: &str = "src:apple";
const SOURCE_PREFIX: &str = "src:";

/// Counted calendar or reminder list entry, sorted case-insensitively.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavNamedCount {
    pub name: String,
    pub count: i64,
}

/// Routed action for `CalendarNav.action(for:)`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavCalendarAction {
    SyncApple,
    NewEvent,
    NewReminder,
    OpenSources,
    SetRange { range: String },
    ShiftAnchor { delta: i64 },
    JumpToday,
    SetFocus { preset: String },
    Search { value: String },
    SelectCalendar { name: Option<String> },
    ToggleFreeSlots,
    FocusProposals,
    SelectReminderList { name: Option<String> },
    ToggleCompletedReminders,
}

/// Counts non-empty trimmed names (falling back to `fallback`) and sorts case-insensitively.
#[uniffi::export]
pub fn sh_nav_calendar_count_named(names: Vec<String>, fallback: String) -> Vec<ShNavNamedCount> {
    let mut map: HashMap<String, i64> = HashMap::new();
    for raw in names {
        let trimmed = raw.trim();
        let key = if trimmed.is_empty() {
            fallback.clone()
        } else {
            trimmed.to_string()
        };
        *map.entry(key).or_insert(0) += 1;
    }
    let mut out: Vec<ShNavNamedCount> = map
        .into_iter()
        .map(|(name, count)| ShNavNamedCount { name, count })
        .collect();
    out.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

/// Resolves the selected nav item id for Calendar.
#[uniffi::export]
pub fn sh_nav_calendar_selected_id(
    selected_calendar_name: Option<String>,
    selected_reminder_list: Option<String>,
) -> String {
    if let Some(cal) = selected_calendar_name
        && !cal.is_empty()
    {
        return format!("{CALENDAR_PREFIX}{cal}");
    }
    if let Some(list) = selected_reminder_list
        && !list.is_empty()
    {
        return format!("{REMINDER_LIST_PREFIX}{list}");
    }
    ALL_CALENDARS_ITEM_ID.to_string()
}

/// Routes a `NativeCommand` for `CalendarNav`.
#[uniffi::export]
pub fn sh_nav_calendar_route_command(cmd: ShNavCommandInput) -> Option<ShNavCalendarAction> {
    if cmd.nav_id != NAV_ID {
        return None;
    }
    match cmd.kind.as_str() {
        "navAction" => match cmd.target_id.as_str() {
            SYNC_ACTION_ID => Some(ShNavCalendarAction::SyncApple),
            NEW_MENU_ACTION_ID => match cmd.menu_item_id.as_deref() {
                Some(NEW_EVENT_MENU_ID) => Some(ShNavCalendarAction::NewEvent),
                Some(NEW_REMINDER_MENU_ID) => Some(ShNavCalendarAction::NewReminder),
                Some(SOURCES_ACTION_ID) => Some(ShNavCalendarAction::OpenSources),
                _ => Some(ShNavCalendarAction::NewEvent),
            },
            NEW_EVENT_MENU_ID => Some(ShNavCalendarAction::NewEvent),
            NEW_REMINDER_MENU_ID => Some(ShNavCalendarAction::NewReminder),
            SOURCES_ACTION_ID => Some(ShNavCalendarAction::OpenSources),
            PREV_RANGE_ACTION_ID => Some(ShNavCalendarAction::ShiftAnchor { delta: -1 }),
            TODAY_ACTION_ID => Some(ShNavCalendarAction::JumpToday),
            NEXT_RANGE_ACTION_ID => Some(ShNavCalendarAction::ShiftAnchor { delta: 1 }),
            TOGGLE_COMPLETED_ACTION_ID => Some(ShNavCalendarAction::ToggleCompletedReminders),
            _ => None,
        },
        "navPicker" if cmd.target_id == RANGE_PICKER_ID => {
            let v = cmd.value?;
            if v == "day" || v == "week" {
                Some(ShNavCalendarAction::SetRange { range: v })
            } else {
                None
            }
        }
        "navFilter" if cmd.target_id == FOCUS_FILTER_ID => {
            let v = cmd.value.unwrap_or_default();
            if matches!(
                v.as_str(),
                "" | "Deep Work" | "Do Not Disturb" | "Personal" | "Travel"
            ) {
                Some(ShNavCalendarAction::SetFocus { preset: v })
            } else {
                None
            }
        }
        "navSearch" if cmd.target_id == SEARCH_ID => Some(ShNavCalendarAction::Search {
            value: cmd.value.unwrap_or_default(),
        }),
        "navActivate" => {
            let item = cmd.target_id;
            if item == ALL_CALENDARS_ITEM_ID {
                return Some(ShNavCalendarAction::SelectCalendar { name: None });
            }
            if item == FREE_SLOTS_ITEM_ID {
                return Some(ShNavCalendarAction::ToggleFreeSlots);
            }
            if item == PROPOSALS_ITEM_ID {
                return Some(ShNavCalendarAction::FocusProposals);
            }
            if item == ALL_REMINDERS_ITEM_ID {
                return Some(ShNavCalendarAction::SelectReminderList { name: None });
            }
            if let Some(list) = item.strip_prefix(REMINDER_LIST_PREFIX) {
                return Some(ShNavCalendarAction::SelectReminderList {
                    name: Some(list.to_string()),
                });
            }
            if item == APPLE_SOURCE_ITEM_ID {
                return Some(ShNavCalendarAction::SyncApple);
            }
            if item.starts_with(SOURCE_PREFIX) {
                return Some(ShNavCalendarAction::OpenSources);
            }
            if let Some(cal) = item.strip_prefix(CALENDAR_PREFIX) {
                return Some(ShNavCalendarAction::SelectCalendar {
                    name: Some(cal.to_string()),
                });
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
    fn calendar_counts_and_routing() {
        let counts = sh_nav_calendar_count_named(
            vec!["Work".into(), "".into(), "work".into(), "Personal".into()],
            "Calendar".into(),
        );
        assert_eq!(counts[0].name, "Calendar");
        assert_eq!(counts[1].name, "Personal");

        assert_eq!(
            sh_nav_calendar_route_command(ShNavCommandInput {
                kind: "navActivate".into(),
                nav_id: "calendar".into(),
                target_id: "rem:list:Errands".into(),
                value: None,
                menu_item_id: None,
                new_tab: false,
            }),
            Some(ShNavCalendarAction::SelectReminderList {
                name: Some("Errands".into())
            })
        );
    }
}
