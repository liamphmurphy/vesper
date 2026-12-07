//! Native Sheets sidebar navigator filtering and command routing (`SheetsNav.swift`).

use super::command_input::ShNavCommandInput;

const NAV_ID: &str = "sheets";
const SEARCH_ID: &str = "sheets.search";
const NEW_WORKBOOK_ACTION_ID: &str = "sheets.new_workbook";
const REFRESH_ACTION_ID: &str = "sheets.refresh";
const ADD_SHEET_ACTION_ID: &str = "sheets.add_sheet";
const IMPORT_CSV_ACTION_ID: &str = "sheets.import_csv";
const EXPORT_CSV_ACTION_ID: &str = "sheets.export_csv";
const OPEN_NEW_TAB_MENU_ID: &str = "sheets.open_new_tab";
const DELETE_WORKBOOK_MENU_ID: &str = "sheets.delete_workbook";

const HUB_ITEM_ID: &str = "sheets.hub";
const WORKBOOK_PREFIX: &str = "wb:";
const SHEET_PREFIX: &str = "sheet:";
const PROPOSAL_PREFIX: &str = "proposal:";

/// Minimal workbook projection for search filtering.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavSheetWorkbookFilterInput {
    pub title: String,
    pub description: String,
    pub sheet_names: Vec<String>,
}

/// Routed action for `SheetsNav.action(for:)`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavSheetsAction {
    NewWorkbook,
    Refresh,
    AddSheet,
    ImportCsv,
    ExportCsv,
    Search { value: String },
    OpenHub { new_tab: bool },
    OpenWorkbook { id: String, new_tab: bool },
    DeleteWorkbook { id: String },
    SelectSheet { index: i64 },
    FocusProposal { id: String },
}

/// Filters workbook indices by `search` across title, description, and sheet names.
#[uniffi::export]
pub fn sh_nav_sheets_filter_workbooks(
    workbooks: Vec<ShNavSheetWorkbookFilterInput>,
    search: String,
) -> Vec<u32> {
    let needle = search.trim().to_lowercase();
    if needle.is_empty() {
        return (0..workbooks.len() as u32).collect();
    }
    workbooks
        .iter()
        .enumerate()
        .filter_map(|(i, wb)| {
            let hit = wb.title.to_lowercase().contains(&needle)
                || wb.description.to_lowercase().contains(&needle)
                || wb
                    .sheet_names
                    .iter()
                    .any(|s| s.to_lowercase().contains(&needle));
            hit.then_some(i as u32)
        })
        .collect()
}

/// Resolves the selected nav item id for Sheets.
#[uniffi::export]
pub fn sh_nav_sheets_selected_id(sheet_count: i64, active_sheet_index: i64) -> Option<String> {
    if sheet_count <= 0 {
        return None;
    }
    let clamped = active_sheet_index.clamp(0, sheet_count - 1);
    Some(format!("{SHEET_PREFIX}{clamped}"))
}

/// Routes a `NativeCommand` for `SheetsNav`.
#[uniffi::export]
pub fn sh_nav_sheets_route_command(cmd: ShNavCommandInput) -> Option<ShNavSheetsAction> {
    if cmd.nav_id != NAV_ID {
        return None;
    }
    match cmd.kind.as_str() {
        "navAction" => match cmd.target_id.as_str() {
            NEW_WORKBOOK_ACTION_ID => Some(ShNavSheetsAction::NewWorkbook),
            REFRESH_ACTION_ID => Some(ShNavSheetsAction::Refresh),
            ADD_SHEET_ACTION_ID => Some(ShNavSheetsAction::AddSheet),
            IMPORT_CSV_ACTION_ID => Some(ShNavSheetsAction::ImportCsv),
            EXPORT_CSV_ACTION_ID => Some(ShNavSheetsAction::ExportCsv),
            OPEN_NEW_TAB_MENU_ID => {
                let id = cmd.value?.strip_prefix(WORKBOOK_PREFIX)?.to_string();
                Some(ShNavSheetsAction::OpenWorkbook { id, new_tab: true })
            }
            DELETE_WORKBOOK_MENU_ID => {
                let id = cmd.value?.strip_prefix(WORKBOOK_PREFIX)?.to_string();
                Some(ShNavSheetsAction::DeleteWorkbook { id })
            }
            _ => None,
        },
        "navSearch" if cmd.target_id == SEARCH_ID => Some(ShNavSheetsAction::Search {
            value: cmd.value.unwrap_or_default(),
        }),
        "navActivate" => {
            let item = cmd.target_id;
            if item == HUB_ITEM_ID {
                return Some(ShNavSheetsAction::OpenHub {
                    new_tab: cmd.new_tab,
                });
            }
            if let Some(id) = item.strip_prefix(WORKBOOK_PREFIX) {
                return Some(ShNavSheetsAction::OpenWorkbook {
                    id: id.to_string(),
                    new_tab: cmd.new_tab,
                });
            }
            if let Some(rest) = item.strip_prefix(SHEET_PREFIX)
                && let Ok(idx) = rest.parse::<i64>()
            {
                return Some(ShNavSheetsAction::SelectSheet { index: idx });
            }
            if let Some(id) = item.strip_prefix(PROPOSAL_PREFIX) {
                return Some(ShNavSheetsAction::FocusProposal { id: id.to_string() });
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
    fn sheets_filter_and_routing() {
        assert_eq!(sh_nav_sheets_selected_id(3, 9), Some("sheet:2".into()));
        assert_eq!(sh_nav_sheets_selected_id(0, 0), None);
        assert_eq!(
            sh_nav_sheets_route_command(ShNavCommandInput {
                kind: "navActivate".into(),
                nav_id: "sheets".into(),
                target_id: "sheet:2".into(),
                value: None,
                menu_item_id: None,
                new_tab: false,
            }),
            Some(ShNavSheetsAction::SelectSheet { index: 2 })
        );
    }
}
