//! Per-tab browser-style navigation history (`NavigationHistory.swift`).

/// Serializable state of a `NavigationHistory` stack.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavHistoryState {
    pub entries: Vec<String>,
    pub index: u32,
    pub max_entries: u32,
}

/// Outcome of navigating, going back, or going forward.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavHistoryMoveResult {
    pub state: ShNavHistoryState,
    pub changed: bool,
    pub path: Option<String>,
}

fn normalize_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Creates a new history stack initialized to `initial`.
#[uniffi::export]
pub fn sh_nav_history_new(initial: String, max_entries: u32) -> ShNavHistoryState {
    ShNavHistoryState {
        entries: vec![normalize_path(&initial)],
        index: 0,
        max_entries: max_entries.max(1),
    }
}

/// Records a navigation to `path`, optionally replacing the current entry.
#[uniffi::export]
pub fn sh_nav_history_navigate(
    mut state: ShNavHistoryState,
    path: String,
    replace: bool,
) -> ShNavHistoryMoveResult {
    let normalized = normalize_path(&path);
    let idx = state.index as usize;
    if state.entries.get(idx).map(String::as_str) == Some(normalized.as_str()) {
        return ShNavHistoryMoveResult {
            state,
            changed: false,
            path: None,
        };
    }

    if replace {
        if idx > 0 && state.entries.get(idx - 1).map(String::as_str) == Some(normalized.as_str()) {
            state.entries.remove(idx);
            state.index -= 1;
        } else if idx < state.entries.len() {
            state.entries[idx] = normalized.clone();
        } else {
            state.entries.push(normalized.clone());
            state.index = (state.entries.len() - 1) as u32;
        }
        return ShNavHistoryMoveResult {
            state,
            changed: true,
            path: Some(normalized),
        };
    }

    if idx + 1 < state.entries.len() {
        state.entries.truncate(idx + 1);
    }
    state.entries.push(normalized.clone());
    let mut new_idx = state.entries.len() - 1;
    let max_entries = state.max_entries.max(1) as usize;
    if state.entries.len() > max_entries {
        let overflow = state.entries.len() - max_entries;
        state.entries.drain(0..overflow);
        new_idx = new_idx.saturating_sub(overflow);
    }
    state.index = new_idx as u32;

    ShNavHistoryMoveResult {
        state,
        changed: true,
        path: Some(normalized),
    }
}

/// Moves back one entry if possible.
#[uniffi::export]
pub fn sh_nav_history_go_back(mut state: ShNavHistoryState) -> ShNavHistoryMoveResult {
    if state.index == 0 || state.entries.is_empty() {
        return ShNavHistoryMoveResult {
            state,
            changed: false,
            path: None,
        };
    }
    state.index -= 1;
    let p = state.entries.get(state.index as usize).cloned();
    ShNavHistoryMoveResult {
        state,
        changed: p.is_some(),
        path: p,
    }
}

/// Moves forward one entry if possible.
#[uniffi::export]
pub fn sh_nav_history_go_forward(mut state: ShNavHistoryState) -> ShNavHistoryMoveResult {
    if (state.index as usize) + 1 >= state.entries.len() {
        return ShNavHistoryMoveResult {
            state,
            changed: false,
            path: None,
        };
    }
    state.index += 1;
    let p = state.entries.get(state.index as usize).cloned();
    ShNavHistoryMoveResult {
        state,
        changed: p.is_some(),
        path: p,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_navigate_back_forward_replace_and_bound() {
        let mut h = sh_nav_history_new("   ".into(), 3);
        assert_eq!(h.entries, vec!["/"]);
        let r = sh_nav_history_navigate(h, "".into(), false);
        assert!(!r.changed);
        h = r.state;

        h = sh_nav_history_navigate(h, "/a".into(), false).state;
        h = sh_nav_history_navigate(h, "/b".into(), false).state;
        h = sh_nav_history_navigate(h, "/c".into(), false).state;
        assert_eq!(h.entries, vec!["/a", "/b", "/c"]);
        assert_eq!(h.index, 2);

        let back = sh_nav_history_go_back(h);
        assert_eq!(back.path.as_deref(), Some("/b"));
        h = back.state;

        // Replace collapses when matching previous entry (/a)
        let rep = sh_nav_history_navigate(h, "/a".into(), true);
        assert!(rep.changed);
        assert_eq!(rep.state.entries, vec!["/a", "/c"]);
        assert_eq!(rep.state.index, 0);
    }
}
