//! Chat sidebar navigator filtering, day-bucket grouping, and command routing (`ChatNav.swift`).

use super::command_input::ShNavCommandInput;

const NAV_ID: &str = "chats";
const NEW_CHAT_ACTION: &str = "new-chat";
const NEW_SPACE_ACTION: &str = "new-space";
const NEW_SCHEDULED_ACTION: &str = "new-scheduled";
const ALL_SCHEDULES_ITEM_ID: &str = "all-schedules";
const PERSONA_PICKER: &str = "persona";
const VIEW_ACTION: &str = "chats-view";
const VIEW_ACTIVE: &str = "view-active";
const VIEW_ARCHIVED: &str = "view-archived";
const VIEW_ALL_SCHEDULES: &str = "view-all-schedules";
const SEARCH_ID: &str = "chat-search";
const SPACE_FILTER: &str = "chat-space";
const PERSONA_FILTER: &str = "chat-persona";
const START_WITH_PREFIX: &str = "start-with:";
const HIT_PREFIX: &str = "hit:";
const SPACE_PREFIX: &str = "space:";

/// Minimal chat row projection for filtering.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavChatRowFilterInput {
    pub title: String,
    pub space_id: Option<String>,
    pub persona_id: Option<String>,
    pub persona_name: Option<String>,
    pub participant_names: Vec<String>,
}

/// Minimal chat row projection for day-bucket grouping.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShNavChatDayInput {
    pub pinned: bool,
    /// Epoch seconds of `lastMessageAt ?? createdAt`, or `None` if unparsable.
    pub timestamp_epoch: Option<f64>,
}

/// Grouped chat row indices for a single day bucket.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavChatDayGroup {
    /// `"Pinned"`, `"Today"`, `"Yesterday"`, `"Previous 7 days"`, `"Older"`.
    pub bucket: String,
    pub indices: Vec<u32>,
}

/// Routed action for `ChatNav.action(for:)`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavChatAction {
    NewChat { persona_id: Option<String> },
    NewSpace,
    NewScheduledChat,
    OpenAllSchedules { new_tab: bool },
    SelectChat { id: String, new_tab: bool },
    SelectSearchHit { message_id: String, new_tab: bool },
    SelectSpace { id: String, new_tab: bool },
    SelectView { view: String },
    FilterSpace { value: String },
    FilterPersona { value: String },
    PickPersona { value: String },
    Search { value: String },
    RenameChat { id: String },
    PinChat { id: String, pinned: bool },
    ArchiveChat { id: String },
    RestoreChat { id: String },
    DeleteChat { id: String },
    RunScheduledNow { chat_id: String },
    ToggleScheduledEnabled { chat_id: String },
    EditSchedule { chat_id: String },
}

/// Maps `selected_persona_id` (`""` -> `"all"`).
#[uniffi::export]
pub fn sh_nav_chat_list_persona_query(selected_persona_id: String) -> String {
    if selected_persona_id.is_empty() {
        "all".to_string()
    } else {
        selected_persona_id
    }
}

/// Trims a chat title, falling back to `"New conversation"`.
#[uniffi::export]
pub fn sh_nav_chat_title(raw: String) -> String {
    let t = raw.trim();
    if t.is_empty() {
        "New conversation".to_string()
    } else {
        t.to_string()
    }
}

/// Running wins over unread; the currently open chat never shows an unread dot.
#[uniffi::export]
pub fn sh_nav_chat_row_mark(state: String, unread: i64, is_open: bool) -> Option<String> {
    if state == "running" {
        return Some("running".to_string());
    }
    if !is_open && unread > 0 {
        Some("unread".to_string())
    } else {
        None
    }
}

/// Computes 1–2 uppercase initials from a display name, or `"?"` if empty.
#[uniffi::export]
pub fn sh_nav_chat_initials(name: String) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    if words.is_empty() {
        return "?".to_string();
    }
    let picked: Vec<&str> = if words.len() > 1 {
        vec![words[0], words[words.len() - 1]]
    } else {
        words
    };
    let out: String = picked
        .into_iter()
        .filter_map(|w| w.chars().next())
        .flat_map(|c| c.to_uppercase())
        .collect();
    if out.is_empty() { "?".to_string() } else { out }
}

/// Accepts CSS literal color strings (`#...`, `rgb...`, `hsl...`).
#[uniffi::export]
pub fn sh_nav_chat_avatar_color(color: Option<String>) -> Option<String> {
    let c = color?;
    let low = c.to_ascii_lowercase();
    if low.starts_with('#') || low.starts_with("rgb") || low.starts_with("hsl") {
        Some(c)
    } else {
        None
    }
}

/// Strips private-use search highlight markers (`\u{E000}`, `\u{E001}`).
#[uniffi::export]
pub fn sh_nav_chat_clean_snippet(snippet: String) -> String {
    snippet.replace(['\u{E000}', '\u{E001}'], "")
}

/// Returns indices of chat rows matching `query`, `space_id`, and `persona_id`.
#[uniffi::export]
pub fn sh_nav_chat_filter_indices(
    rows: Vec<ShNavChatRowFilterInput>,
    query: String,
    space_id: String,
    persona_id: String,
) -> Vec<u32> {
    let q = query.trim().to_lowercase();
    rows.iter()
        .enumerate()
        .filter_map(|(idx, row)| {
            if !space_id.is_empty() && row.space_id.as_deref() != Some(space_id.as_str()) {
                return None;
            }
            if !persona_id.is_empty() && row.persona_id.as_deref() != Some(persona_id.as_str()) {
                return None;
            }
            if !q.is_empty() {
                let title_match = row.title.to_lowercase().contains(&q);
                let persona_match = row
                    .persona_name
                    .as_ref()
                    .is_some_and(|p| p.to_lowercase().contains(&q));
                let participant_match = row
                    .participant_names
                    .iter()
                    .any(|p| p.to_lowercase().contains(&q));
                if !title_match && !persona_match && !participant_match {
                    return None;
                }
            }
            Some(idx as u32)
        })
        .collect()
}

/// Groups chat row indices into `Pinned`, `Today`, `Yesterday`, `Previous 7 days`, and `Older`.
#[uniffi::export]
pub fn sh_nav_chat_group_by_day(
    rows: Vec<ShNavChatDayInput>,
    start_today_epoch: f64,
    start_yesterday_epoch: f64,
    start_7_days_epoch: f64,
) -> Vec<ShNavChatDayGroup> {
    let mut pinned = Vec::new();
    let mut today = Vec::new();
    let mut yesterday = Vec::new();
    let mut prev7 = Vec::new();
    let mut older = Vec::new();

    for (idx, row) in rows.iter().enumerate() {
        let i = idx as u32;
        if row.pinned {
            pinned.push(i);
            continue;
        }
        let ts = row.timestamp_epoch.unwrap_or(f64::NEG_INFINITY);
        if ts >= start_today_epoch {
            today.push(i);
        } else if ts >= start_yesterday_epoch {
            yesterday.push(i);
        } else if ts >= start_7_days_epoch {
            prev7.push(i);
        } else {
            older.push(i);
        }
    }

    let ordered = [
        ("Pinned", pinned),
        ("Today", today),
        ("Yesterday", yesterday),
        ("Previous 7 days", prev7),
        ("Older", older),
    ];
    ordered
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(bucket, indices)| ShNavChatDayGroup {
            bucket: bucket.to_string(),
            indices,
        })
        .collect()
}

/// Routes a `NativeCommand` for `ChatNav`.
#[uniffi::export]
pub fn sh_nav_chat_route_command(cmd: ShNavCommandInput) -> Option<ShNavChatAction> {
    if cmd.nav_id != NAV_ID {
        return None;
    }
    match cmd.kind.as_str() {
        "navAction" => match cmd.target_id.as_str() {
            NEW_CHAT_ACTION => Some(ShNavChatAction::NewChat { persona_id: None }),
            NEW_SPACE_ACTION => Some(ShNavChatAction::NewSpace),
            NEW_SCHEDULED_ACTION => Some(ShNavChatAction::NewScheduledChat),
            VIEW_ACTION => match cmd.menu_item_id.as_deref() {
                Some(VIEW_ACTIVE) => Some(ShNavChatAction::SelectView {
                    view: "active".to_string(),
                }),
                Some(VIEW_ARCHIVED) => Some(ShNavChatAction::SelectView {
                    view: "archived".to_string(),
                }),
                Some(NEW_SPACE_ACTION) => Some(ShNavChatAction::NewSpace),
                Some(NEW_SCHEDULED_ACTION) => Some(ShNavChatAction::NewScheduledChat),
                Some(VIEW_ALL_SCHEDULES) => {
                    Some(ShNavChatAction::OpenAllSchedules { new_tab: false })
                }
                _ => None,
            },
            other => {
                let item_id = cmd.value?;
                match other {
                    "open-new-tab" => {
                        if item_id == ALL_SCHEDULES_ITEM_ID {
                            Some(ShNavChatAction::OpenAllSchedules { new_tab: true })
                        } else if let Some(msg) = item_id.strip_prefix(HIT_PREFIX) {
                            Some(ShNavChatAction::SelectSearchHit {
                                message_id: msg.to_string(),
                                new_tab: true,
                            })
                        } else if let Some(sp) = item_id.strip_prefix(SPACE_PREFIX) {
                            Some(ShNavChatAction::SelectSpace {
                                id: sp.to_string(),
                                new_tab: true,
                            })
                        } else {
                            Some(ShNavChatAction::SelectChat {
                                id: item_id,
                                new_tab: true,
                            })
                        }
                    }
                    "rename" => Some(ShNavChatAction::RenameChat { id: item_id }),
                    "pin" => Some(ShNavChatAction::PinChat {
                        id: item_id,
                        pinned: true,
                    }),
                    "unpin" => Some(ShNavChatAction::PinChat {
                        id: item_id,
                        pinned: false,
                    }),
                    "archive" => Some(ShNavChatAction::ArchiveChat { id: item_id }),
                    "restore" => Some(ShNavChatAction::RestoreChat { id: item_id }),
                    "delete" => Some(ShNavChatAction::DeleteChat { id: item_id }),
                    "run-scheduled-now" => {
                        Some(ShNavChatAction::RunScheduledNow { chat_id: item_id })
                    }
                    "toggle-scheduled-enabled" => {
                        Some(ShNavChatAction::ToggleScheduledEnabled { chat_id: item_id })
                    }
                    "edit-schedule" => Some(ShNavChatAction::EditSchedule { chat_id: item_id }),
                    _ => None,
                }
            }
        },
        "navPicker" if cmd.target_id == PERSONA_PICKER => Some(ShNavChatAction::PickPersona {
            value: cmd.value.unwrap_or_default(),
        }),
        "navFilter" if cmd.target_id == SPACE_FILTER => Some(ShNavChatAction::FilterSpace {
            value: cmd.value.unwrap_or_default(),
        }),
        "navFilter" if cmd.target_id == PERSONA_FILTER => Some(ShNavChatAction::FilterPersona {
            value: cmd.value.unwrap_or_default(),
        }),
        "navSearch" if cmd.target_id == SEARCH_ID => Some(ShNavChatAction::Search {
            value: cmd.value.unwrap_or_default(),
        }),
        "navActivate" => {
            let item = cmd.target_id;
            if item == ALL_SCHEDULES_ITEM_ID {
                Some(ShNavChatAction::OpenAllSchedules {
                    new_tab: cmd.new_tab,
                })
            } else if let Some(pid) = item.strip_prefix(START_WITH_PREFIX) {
                Some(ShNavChatAction::NewChat {
                    persona_id: Some(pid.to_string()),
                })
            } else if let Some(msg) = item.strip_prefix(HIT_PREFIX) {
                Some(ShNavChatAction::SelectSearchHit {
                    message_id: msg.to_string(),
                    new_tab: cmd.new_tab,
                })
            } else if let Some(sp) = item.strip_prefix(SPACE_PREFIX) {
                Some(ShNavChatAction::SelectSpace {
                    id: sp.to_string(),
                    new_tab: cmd.new_tab,
                })
            } else {
                Some(ShNavChatAction::SelectChat {
                    id: item,
                    new_tab: cmd.new_tab,
                })
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_helpers_and_routing() {
        assert_eq!(sh_nav_chat_list_persona_query("".into()), "all");
        assert_eq!(sh_nav_chat_title("  ".into()), "New conversation");
        assert_eq!(sh_nav_chat_initials("Ada Lovelace".into()), "AL");
        assert_eq!(
            sh_nav_chat_row_mark("running".into(), 5, false),
            Some("running".into())
        );
        assert_eq!(sh_nav_chat_row_mark("idle".into(), 2, true), None);
        assert_eq!(sh_nav_chat_clean_snippet("\u{E000}hi\u{E001}".into()), "hi");

        let act = sh_nav_chat_route_command(ShNavCommandInput {
            kind: "navActivate".into(),
            nav_id: "chats".into(),
            target_id: "hit:m-42".into(),
            value: None,
            menu_item_id: None,
            new_tab: true,
        });
        assert_eq!(
            act,
            Some(ShNavChatAction::SelectSearchHit {
                message_id: "m-42".into(),
                new_tab: true
            })
        );
    }
}
