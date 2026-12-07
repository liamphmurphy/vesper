//! Local Meeting Recorder sidebar navigator helpers and command routing (`RecorderNav.swift`).

use super::command_input::ShNavCommandInput;

const NAV_ID: &str = "recorder";
const SEARCH_ID: &str = "recorder.search";
const TOGGLE_RECORD_ACTION_ID: &str = "recorder.toggle_record";
const REFRESH_ACTION_ID: &str = "recorder.refresh";
const DELETE_RECORDING_MENU_ID: &str = "recorder.delete";
const NEW_RECORDING_ITEM_ID: &str = "recorder.new";
const RECORDING_PREFIX: &str = "rec:";
const HIT_PREFIX: &str = "hit:";

/// Routed action for `RecorderNav.action(for:)`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavRecorderAction {
    ToggleRecord,
    Refresh,
    OpenCapture,
    SelectRecording {
        id: String,
    },
    SelectSearchHit {
        recording_id: String,
        segment_id: Option<String>,
    },
    DeleteRecording {
        id: String,
    },
    Search {
        value: String,
    },
}

/// Icon name for a recording source kind.
#[uniffi::export]
pub fn sh_nav_recorder_source_icon(kind: String) -> String {
    match kind.as_str() {
        "meeting" => "users",
        "voice_memo" | "voiceMemo" => "mic",
        _ => "sparkles",
    }
    .to_string()
}

/// Resolves the selected nav item id for Recorder.
#[uniffi::export]
pub fn sh_nav_recorder_selected_id(
    is_recording: bool,
    selected_id: Option<String>,
    is_searching: bool,
) -> Option<String> {
    if is_recording || selected_id.is_none() {
        return Some(NEW_RECORDING_ITEM_ID.to_string());
    }
    if let Some(id) = selected_id
        && !is_searching
    {
        return Some(format!("{RECORDING_PREFIX}{id}"));
    }
    None
}

/// Routes a `NativeCommand` for `RecorderNav`.
#[uniffi::export]
pub fn sh_nav_recorder_route_command(cmd: ShNavCommandInput) -> Option<ShNavRecorderAction> {
    if cmd.nav_id != NAV_ID {
        return None;
    }
    match cmd.kind.as_str() {
        "navAction" => match cmd.target_id.as_str() {
            TOGGLE_RECORD_ACTION_ID => Some(ShNavRecorderAction::ToggleRecord),
            REFRESH_ACTION_ID => Some(ShNavRecorderAction::Refresh),
            DELETE_RECORDING_MENU_ID => {
                let id = cmd.value?.strip_prefix(RECORDING_PREFIX)?.to_string();
                Some(ShNavRecorderAction::DeleteRecording { id })
            }
            _ => None,
        },
        "navSearch" if cmd.target_id == SEARCH_ID => Some(ShNavRecorderAction::Search {
            value: cmd.value.unwrap_or_default(),
        }),
        "navActivate" => {
            let item = cmd.target_id;
            if item == NEW_RECORDING_ITEM_ID {
                return Some(ShNavRecorderAction::OpenCapture);
            }
            if let Some(id) = item.strip_prefix(RECORDING_PREFIX) {
                return Some(ShNavRecorderAction::SelectRecording { id: id.to_string() });
            }
            if let Some(raw) = item.strip_prefix(HIT_PREFIX) {
                let (rec_part, seg_part) = match raw.split_once('|') {
                    Some((r, s)) => (r, (!s.is_empty()).then(|| s.to_string())),
                    None => (raw, None),
                };
                if rec_part.is_empty() {
                    return None;
                }
                return Some(ShNavRecorderAction::SelectSearchHit {
                    recording_id: rec_part.to_string(),
                    segment_id: seg_part,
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
    fn recorder_selection_and_routing() {
        assert_eq!(
            sh_nav_recorder_selected_id(false, Some("r1".into()), false),
            Some("rec:r1".into())
        );
        assert_eq!(
            sh_nav_recorder_route_command(ShNavCommandInput {
                kind: "navActivate".into(),
                nav_id: "recorder".into(),
                target_id: "hit:r1|seg-9".into(),
                value: None,
                menu_item_id: None,
                new_tab: false,
            }),
            Some(ShNavRecorderAction::SelectSearchHit {
                recording_id: "r1".into(),
                segment_id: Some("seg-9".into()),
            })
        );
    }
}
