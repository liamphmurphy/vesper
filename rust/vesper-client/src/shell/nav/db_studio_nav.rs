//! Database Studio sidebar navigator ordering, filtering, and command routing (`DBStudioNav.swift`).

use super::command_input::ShNavCommandInput;

const NAV_ID: &str = "db-studio";
const SEARCH_ID: &str = "db_studio.search";
const TAB_PICKER_ID: &str = "db_studio.tab";
const REFRESH_ACTION_ID: &str = "db_studio.refresh";
const ADD_CONNECTION_ACTION_ID: &str = "db_studio.add_connection";
const TEST_CONNECTION_MENU_ID: &str = "db_studio.test_connection";
const DELETE_CONNECTION_MENU_ID: &str = "db_studio.delete_connection";
const BROWSE_TABLE_MENU_ID: &str = "db_studio.browse_table";
const GENERATE_SELECT_MENU_ID: &str = "db_studio.generate_select";
const COPY_DDL_MENU_ID: &str = "db_studio.copy_ddl";
const DELETE_QUERY_MENU_ID: &str = "db_studio.delete_query";
const CONNECTION_PREFIX: &str = "conn:";
const TABLE_PREFIX: &str = "table:";
const QUERY_PREFIX: &str = "query:";

/// Minimal connection projection for sorting (`builtin -> custom_app -> saved`, then name).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavDbConnOrderInput {
    pub name: String,
    pub is_builtin: bool,
    pub is_custom_app: bool,
}

/// Minimal table projection for search filtering.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavDbTableFilterInput {
    pub name: String,
    pub qualified_name: String,
    pub column_names: Vec<String>,
}

/// Minimal saved query projection for search filtering.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavDbQueryFilterInput {
    pub title: String,
    pub description: String,
    pub sql_text: String,
}

/// Routed action for `DBStudioNav.action(for:)`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavDbStudioAction {
    Refresh,
    AddConnection,
    Search { value: String },
    SelectTab { tab: String },
    SelectConnection { id: String },
    TestConnection { id: String },
    DeleteConnection { id: String },
    SelectTable { qualified_name: String },
    BrowseTable { qualified_name: String },
    GenerateSelect { qualified_name: String },
    CopyDdl { qualified_name: String },
    SelectSavedQuery { id: String },
    DeleteSavedQuery { id: String },
}

/// Returns sorted indices of connections: builtin -> custom_app -> saved, then case-insensitive name.
#[uniffi::export]
pub fn sh_nav_db_studio_order_connections(connections: Vec<ShNavDbConnOrderInput>) -> Vec<u32> {
    let mut indices: Vec<usize> = (0..connections.len()).collect();
    indices.sort_by(|&a, &b| {
        let rank = |c: &ShNavDbConnOrderInput| -> u8 {
            if c.is_builtin {
                0
            } else if c.is_custom_app {
                1
            } else {
                2
            }
        };
        rank(&connections[a])
            .cmp(&rank(&connections[b]))
            .then_with(|| {
                connections[a]
                    .name
                    .to_lowercase()
                    .cmp(&connections[b].name.to_lowercase())
            })
    });
    indices.into_iter().map(|i| i as u32).collect()
}

/// Filters table indices by `search` across table name, qualified name, and column names.
#[uniffi::export]
pub fn sh_nav_db_studio_filter_tables(
    tables: Vec<ShNavDbTableFilterInput>,
    search: String,
) -> Vec<u32> {
    let needle = search.trim().to_lowercase();
    if needle.is_empty() {
        return (0..tables.len() as u32).collect();
    }
    tables
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            let hit = t.name.to_lowercase().contains(&needle)
                || t.qualified_name.to_lowercase().contains(&needle)
                || t.column_names
                    .iter()
                    .any(|c| c.to_lowercase().contains(&needle));
            hit.then_some(i as u32)
        })
        .collect()
}

/// Filters saved query indices by `search` across title, description, and SQL text.
#[uniffi::export]
pub fn sh_nav_db_studio_filter_queries(
    queries: Vec<ShNavDbQueryFilterInput>,
    search: String,
) -> Vec<u32> {
    let needle = search.trim().to_lowercase();
    if needle.is_empty() {
        return (0..queries.len() as u32).collect();
    }
    queries
        .iter()
        .enumerate()
        .filter_map(|(i, q)| {
            let hit = q.title.to_lowercase().contains(&needle)
                || q.description.to_lowercase().contains(&needle)
                || q.sql_text.to_lowercase().contains(&needle);
            hit.then_some(i as u32)
        })
        .collect()
}

/// Resolves the selected nav item id for DB Studio.
#[uniffi::export]
pub fn sh_nav_db_studio_selected_id(
    active_tab: String,
    selected_connection_id: Option<String>,
    selected_table_id: Option<String>,
    selected_query_id: Option<String>,
) -> Option<String> {
    if (active_tab == "browse" || active_tab == "erd") && selected_table_id.is_some() {
        return selected_table_id.map(|t| format!("{TABLE_PREFIX}{t}"));
    }
    if active_tab == "sql" && selected_query_id.is_some() {
        return selected_query_id.map(|q| format!("{QUERY_PREFIX}{q}"));
    }
    selected_connection_id.map(|c| format!("{CONNECTION_PREFIX}{c}"))
}

/// Routes a `NativeCommand` for `DBStudioNav`.
#[uniffi::export]
pub fn sh_nav_db_studio_route_command(cmd: ShNavCommandInput) -> Option<ShNavDbStudioAction> {
    if cmd.nav_id != NAV_ID {
        return None;
    }
    match cmd.kind.as_str() {
        "navAction" => match cmd.target_id.as_str() {
            REFRESH_ACTION_ID => Some(ShNavDbStudioAction::Refresh),
            ADD_CONNECTION_ACTION_ID => Some(ShNavDbStudioAction::AddConnection),
            TEST_CONNECTION_MENU_ID => {
                let id = cmd.value?.strip_prefix(CONNECTION_PREFIX)?.to_string();
                Some(ShNavDbStudioAction::TestConnection { id })
            }
            DELETE_CONNECTION_MENU_ID => {
                let id = cmd.value?.strip_prefix(CONNECTION_PREFIX)?.to_string();
                Some(ShNavDbStudioAction::DeleteConnection { id })
            }
            BROWSE_TABLE_MENU_ID => {
                let qualified_name = cmd.value?.strip_prefix(TABLE_PREFIX)?.to_string();
                Some(ShNavDbStudioAction::BrowseTable { qualified_name })
            }
            GENERATE_SELECT_MENU_ID => {
                let qualified_name = cmd.value?.strip_prefix(TABLE_PREFIX)?.to_string();
                Some(ShNavDbStudioAction::GenerateSelect { qualified_name })
            }
            COPY_DDL_MENU_ID => {
                let qualified_name = cmd.value?.strip_prefix(TABLE_PREFIX)?.to_string();
                Some(ShNavDbStudioAction::CopyDdl { qualified_name })
            }
            DELETE_QUERY_MENU_ID => {
                let id = cmd.value?.strip_prefix(QUERY_PREFIX)?.to_string();
                Some(ShNavDbStudioAction::DeleteSavedQuery { id })
            }
            _ => None,
        },
        "navPicker" if cmd.target_id == TAB_PICKER_ID => {
            let v = cmd.value?;
            if matches!(v.as_str(), "sql" | "erd" | "explain" | "browse") {
                Some(ShNavDbStudioAction::SelectTab { tab: v })
            } else {
                None
            }
        }
        "navSearch" if cmd.target_id == SEARCH_ID => Some(ShNavDbStudioAction::Search {
            value: cmd.value.unwrap_or_default(),
        }),
        "navActivate" => {
            let item = cmd.target_id;
            if let Some(id) = item.strip_prefix(CONNECTION_PREFIX) {
                return Some(ShNavDbStudioAction::SelectConnection { id: id.to_string() });
            }
            if let Some(qname) = item.strip_prefix(TABLE_PREFIX) {
                return Some(ShNavDbStudioAction::SelectTable {
                    qualified_name: qname.to_string(),
                });
            }
            if let Some(id) = item.strip_prefix(QUERY_PREFIX) {
                return Some(ShNavDbStudioAction::SelectSavedQuery { id: id.to_string() });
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
    fn db_studio_ordering_and_routing() {
        let conns = vec![
            ShNavDbConnOrderInput {
                name: "Saved".into(),
                is_builtin: false,
                is_custom_app: false,
            },
            ShNavDbConnOrderInput {
                name: "Builtin".into(),
                is_builtin: true,
                is_custom_app: false,
            },
            ShNavDbConnOrderInput {
                name: "App".into(),
                is_builtin: false,
                is_custom_app: true,
            },
        ];
        assert_eq!(sh_nav_db_studio_order_connections(conns), vec![1, 2, 0]);
        assert_eq!(
            sh_nav_db_studio_route_command(ShNavCommandInput {
                kind: "navAction".into(),
                nav_id: "db-studio".into(),
                target_id: "db_studio.copy_ddl".into(),
                value: Some("table:public.users".into()),
                menu_item_id: None,
                new_tab: false,
            }),
            Some(ShNavDbStudioAction::CopyDdl {
                qualified_name: "public.users".into()
            })
        );
    }
}
