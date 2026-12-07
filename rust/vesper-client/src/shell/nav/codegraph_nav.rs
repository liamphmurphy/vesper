//! CodeGraph Explorer sidebar navigator helpers and command routing (`CodeGraphNav.swift`).

use super::command_input::ShNavCommandInput;

const NAV_ID: &str = "codegraph";
const MODE_PICKER_ID: &str = "codegraph.mode";
const SEARCH_ID: &str = "codegraph.search";
const REFRESH_ACTION_ID: &str = "codegraph.refresh";
const ADD_REPO_ACTION_ID: &str = "codegraph.add_repo";
const REMOVE_REPO_MENU_ID: &str = "codegraph.remove_repo";
const REPO_PREFIX: &str = "repo:";
const PACKAGE_PREFIX: &str = "pkg:";
const BLAST_BRANCH_DIFF_ID: &str = "blast:preset:branch-diff";
const BLAST_SELECTED_PACKAGE_ID: &str = "blast:preset:selected-package";
const BLAST_FILE_PREFIX: &str = "blast:file:";
const DEAD_LANG_PREFIX: &str = "dead:lang:";

/// Minimal package projection for filtering and sorting.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavCodeGraphPkgInput {
    pub name: String,
    pub dir: String,
    pub language: String,
    pub in_cycle: bool,
    pub symbol_count: i64,
}

/// Counts of dead symbols by language bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ShNavCodeGraphDeadCounts {
    pub all: i64,
    pub go: i64,
    pub swift: i64,
    pub ts: i64,
}

/// Routed action for `CodeGraphNav.action(for:)`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavCodeGraphAction {
    Refresh,
    AddRepo,
    SelectMode { mode: String },
    Search { value: String },
    SelectRepo { id: String },
    RemoveRepo { id: String },
    SelectPackage { id: String },
    RunBlastBranchDiff,
    RunBlastSelectedPackage,
    SelectBlastFile { path: String },
    SelectDeadLanguage { language: String },
}

/// Filters and sorts CodeGraph packages: cycles first, then symbolCount desc, then dir asc.
#[uniffi::export]
pub fn sh_nav_codegraph_filter_sort_packages(
    packages: Vec<ShNavCodeGraphPkgInput>,
    search: String,
) -> Vec<u32> {
    let needle = search.trim().to_lowercase();
    let mut indices: Vec<usize> = packages
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            if needle.is_empty()
                || p.name.to_lowercase().contains(&needle)
                || p.dir.to_lowercase().contains(&needle)
                || p.language.to_lowercase().contains(&needle)
            {
                Some(i)
            } else {
                None
            }
        })
        .collect();
    indices.sort_by(|&a, &b| {
        let la = &packages[a];
        let rb = &packages[b];
        rb.in_cycle
            .cmp(&la.in_cycle)
            .then_with(|| rb.symbol_count.cmp(&la.symbol_count))
            .then_with(|| la.dir.cmp(&rb.dir))
    });
    indices.into_iter().map(|i| i as u32).collect()
}

/// Counts dead symbols across Go, Swift, TypeScript/JS, and All.
#[uniffi::export]
pub fn sh_nav_codegraph_dead_counts(languages: Vec<String>) -> ShNavCodeGraphDeadCounts {
    let mut go = 0;
    let mut swift = 0;
    let mut ts = 0;
    for lang in &languages {
        match lang.to_lowercase().as_str() {
            "go" => go += 1,
            "swift" => swift += 1,
            "ts" | "js" | "typescript" => ts += 1,
            _ => {}
        }
    }
    ShNavCodeGraphDeadCounts {
        all: languages.len() as i64,
        go,
        swift,
        ts,
    }
}

/// Formats a repository row subtitle from branch, commit, and local path.
#[uniffi::export]
pub fn sh_nav_codegraph_repo_subtitle(
    current_branch: String,
    default_branch: String,
    commit: String,
    local_path: String,
) -> String {
    let branch = if current_branch.is_empty() {
        default_branch
    } else {
        current_branch
    };
    let short_commit: String = commit.chars().take(7).collect();
    match (branch.is_empty(), short_commit.is_empty()) {
        (false, false) => format!("{branch} · {short_commit}"),
        (false, true) => branch,
        (true, false) => short_commit,
        (true, true) => local_path,
    }
}

/// Icon name for a CodeGraph package language.
#[uniffi::export]
pub fn sh_nav_codegraph_language_icon(language: String) -> String {
    match language.to_lowercase().as_str() {
        "go" | "swift" | "ts" | "js" => "code".to_string(),
        _ => "folder".to_string(),
    }
}

/// Short badge text for a CodeGraph package language.
#[uniffi::export]
pub fn sh_nav_codegraph_language_badge(language: String) -> Option<String> {
    match language.to_lowercase().as_str() {
        "go" => Some("Go".to_string()),
        "swift" => Some("Swift".to_string()),
        "ts" => Some("TS".to_string()),
        "js" => Some("JS".to_string()),
        _ => None,
    }
}

/// Routes a `NativeCommand` for `CodeGraphNav`.
#[uniffi::export]
pub fn sh_nav_codegraph_route_command(cmd: ShNavCommandInput) -> Option<ShNavCodeGraphAction> {
    if cmd.nav_id != NAV_ID {
        return None;
    }
    match cmd.kind.as_str() {
        "navAction" => match cmd.target_id.as_str() {
            REFRESH_ACTION_ID => Some(ShNavCodeGraphAction::Refresh),
            ADD_REPO_ACTION_ID => Some(ShNavCodeGraphAction::AddRepo),
            REMOVE_REPO_MENU_ID => {
                let item = cmd.value?;
                let id = item.strip_prefix(REPO_PREFIX)?;
                Some(ShNavCodeGraphAction::RemoveRepo { id: id.to_string() })
            }
            _ => None,
        },
        "navPicker" if cmd.target_id == MODE_PICKER_ID => {
            let v = cmd.value?;
            if matches!(v.as_str(), "architecture" | "blast" | "dead" | "symbols") {
                Some(ShNavCodeGraphAction::SelectMode { mode: v })
            } else {
                None
            }
        }
        "navSearch" if cmd.target_id == SEARCH_ID => Some(ShNavCodeGraphAction::Search {
            value: cmd.value.unwrap_or_default(),
        }),
        "navActivate" => {
            let item = cmd.target_id;
            if let Some(id) = item.strip_prefix(REPO_PREFIX) {
                return Some(ShNavCodeGraphAction::SelectRepo { id: id.to_string() });
            }
            if let Some(id) = item.strip_prefix(PACKAGE_PREFIX) {
                return Some(ShNavCodeGraphAction::SelectPackage { id: id.to_string() });
            }
            if item == BLAST_BRANCH_DIFF_ID {
                return Some(ShNavCodeGraphAction::RunBlastBranchDiff);
            }
            if item == BLAST_SELECTED_PACKAGE_ID {
                return Some(ShNavCodeGraphAction::RunBlastSelectedPackage);
            }
            if let Some(path) = item.strip_prefix(BLAST_FILE_PREFIX) {
                return Some(ShNavCodeGraphAction::SelectBlastFile {
                    path: path.to_string(),
                });
            }
            if let Some(raw) = item.strip_prefix(DEAD_LANG_PREFIX) {
                return Some(ShNavCodeGraphAction::SelectDeadLanguage {
                    language: if raw == "all" {
                        String::new()
                    } else {
                        raw.to_string()
                    },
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
    fn codegraph_sorting_and_routing() {
        let pkgs = vec![
            ShNavCodeGraphPkgInput {
                name: "b".into(),
                dir: "pkg/b".into(),
                language: "go".into(),
                in_cycle: false,
                symbol_count: 50,
            },
            ShNavCodeGraphPkgInput {
                name: "a".into(),
                dir: "pkg/a".into(),
                language: "swift".into(),
                in_cycle: true,
                symbol_count: 5,
            },
        ];
        assert_eq!(
            sh_nav_codegraph_filter_sort_packages(pkgs, "".into()),
            vec![1, 0]
        );
        assert_eq!(
            sh_nav_codegraph_route_command(ShNavCommandInput {
                kind: "navActivate".into(),
                nav_id: "codegraph".into(),
                target_id: "dead:lang:all".into(),
                value: None,
                menu_item_id: None,
                new_tab: false,
            }),
            Some(ShNavCodeGraphAction::SelectDeadLanguage {
                language: String::new()
            })
        );
    }
}
