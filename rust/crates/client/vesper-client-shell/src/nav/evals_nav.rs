//! Agent Eval Studio sidebar navigator filtering and command routing (`EvalsNav.swift`).

use super::command_input::ShNavCommandInput;

const NAV_ID: &str = "evals";
const SEARCH_ID: &str = "evals.search";
const TAB_PICKER_ID: &str = "evals.tab";
const NEW_SUITE_ACTION_ID: &str = "evals.new_suite";
const REFRESH_ACTION_ID: &str = "evals.refresh";
const RUN_SUITE_MENU_ID: &str = "evals.run_suite";
const DELETE_SUITE_MENU_ID: &str = "evals.delete_suite";
const SUITE_PREFIX: &str = "suite:";

/// Minimal suite projection for search filtering.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavEvalSuiteFilterInput {
    pub name: String,
    pub description: String,
}

/// Routed action for `EvalsNav.action(for:)`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavEvalsAction {
    NewSuite,
    Refresh,
    Search { value: String },
    SelectTab { tab: String },
    SelectSuite { id: String },
    RunSuite { id: String },
    DeleteSuite { id: String },
}

/// Filters eval suite indices by `search` across name and description.
#[uniffi::export]
pub fn sh_nav_evals_filter_suites(
    suites: Vec<ShNavEvalSuiteFilterInput>,
    search: String,
) -> Vec<u32> {
    let needle = search.trim().to_lowercase();
    if needle.is_empty() {
        return (0..suites.len() as u32).collect();
    }
    suites
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let hit = s.name.to_lowercase().contains(&needle)
                || s.description.to_lowercase().contains(&needle);
            hit.then_some(i as u32)
        })
        .collect()
}

/// Routes a `NativeCommand` for `EvalsNav`.
#[uniffi::export]
pub fn sh_nav_evals_route_command(cmd: ShNavCommandInput) -> Option<ShNavEvalsAction> {
    if cmd.nav_id != NAV_ID {
        return None;
    }
    match cmd.kind.as_str() {
        "navAction" => match cmd.target_id.as_str() {
            NEW_SUITE_ACTION_ID => Some(ShNavEvalsAction::NewSuite),
            REFRESH_ACTION_ID => Some(ShNavEvalsAction::Refresh),
            RUN_SUITE_MENU_ID => {
                let id = cmd.value?.strip_prefix(SUITE_PREFIX)?.to_string();
                Some(ShNavEvalsAction::RunSuite { id })
            }
            DELETE_SUITE_MENU_ID => {
                let id = cmd.value?.strip_prefix(SUITE_PREFIX)?.to_string();
                Some(ShNavEvalsAction::DeleteSuite { id })
            }
            _ => None,
        },
        "navPicker" if cmd.target_id == TAB_PICKER_ID => {
            let v = cmd.value?;
            if matches!(v.as_str(), "cases" | "runs" | "compare") {
                Some(ShNavEvalsAction::SelectTab { tab: v })
            } else {
                None
            }
        }
        "navSearch" if cmd.target_id == SEARCH_ID => Some(ShNavEvalsAction::Search {
            value: cmd.value.unwrap_or_default(),
        }),
        "navActivate" => {
            let id = cmd.target_id.strip_prefix(SUITE_PREFIX)?.to_string();
            Some(ShNavEvalsAction::SelectSuite { id })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evals_filter_and_routing() {
        let suites = vec![
            ShNavEvalSuiteFilterInput {
                name: "Coding".into(),
                description: "Rust tests".into(),
            },
            ShNavEvalSuiteFilterInput {
                name: "Writing".into(),
                description: "Summaries".into(),
            },
        ];
        assert_eq!(sh_nav_evals_filter_suites(suites, "rust".into()), vec![0]);
        assert_eq!(
            sh_nav_evals_route_command(ShNavCommandInput {
                kind: "navActivate".into(),
                nav_id: "evals".into(),
                target_id: "suite:s-1".into(),
                value: None,
                menu_item_id: None,
                new_tab: false,
            }),
            Some(ShNavEvalsAction::SelectSuite { id: "s-1".into() })
        );
    }
}
