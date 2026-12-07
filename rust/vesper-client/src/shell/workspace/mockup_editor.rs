//! Bounded undo/redo source history with edit coalescing (`MockupEditorLogic.swift`).

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSourceHistoryState {
    pub current: String,
    pub past: Vec<String>,
    pub future: Vec<String>,
    pub last_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSourceHistoryStepResult {
    pub state: ShWsSourceHistoryState,
    pub value: Option<String>,
}

/// Commits a new source snapshot, coalescing consecutive edits with the same non-empty key.
#[uniffi::export]
pub fn sh_ws_mockup_history_commit(
    mut state: ShWsSourceHistoryState,
    next: String,
    key: Option<String>,
    max_entries: i64,
) -> ShWsSourceHistoryState {
    if next == state.current {
        return state;
    }
    let limit = max_entries.max(1) as usize;
    let should_coalesce = key.is_some() && key == state.last_key;
    if !should_coalesce {
        state.past.push(state.current);
        if state.past.len() > limit {
            state.past.remove(0);
        }
    }
    state.last_key = key;
    state.future.clear();
    state.current = next;
    state
}

/// Undoes the last committed change, returning the restored value if any.
#[uniffi::export]
pub fn sh_ws_mockup_history_undo(mut state: ShWsSourceHistoryState) -> ShWsSourceHistoryStepResult {
    let Some(prev) = state.past.pop() else {
        return ShWsSourceHistoryStepResult { state, value: None };
    };
    state.future.push(state.current);
    state.last_key = None;
    state.current = prev.clone();
    ShWsSourceHistoryStepResult {
        state,
        value: Some(prev),
    }
}

/// Redoes the most recently undone change, returning the restored value if any.
#[uniffi::export]
pub fn sh_ws_mockup_history_redo(mut state: ShWsSourceHistoryState) -> ShWsSourceHistoryStepResult {
    let Some(next) = state.future.pop() else {
        return ShWsSourceHistoryStepResult { state, value: None };
    };
    state.past.push(state.current);
    state.last_key = None;
    state.current = next.clone();
    ShWsSourceHistoryStepResult {
        state,
        value: Some(next),
    }
}

/// Clears the coalescing key so the next commit starts a fresh undo step.
#[uniffi::export]
pub fn sh_ws_mockup_history_break_coalesce(
    mut state: ShWsSourceHistoryState,
) -> ShWsSourceHistoryState {
    state.last_key = None;
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_redo_and_coalescing() {
        let mut h = ShWsSourceHistoryState {
            current: "<svg/>".into(),
            past: vec![],
            future: vec![],
            last_key: None,
        };
        h = sh_ws_mockup_history_commit(
            h,
            "<svg><rect/></svg>".into(),
            Some("attr:0:x".into()),
            100,
        );
        h = sh_ws_mockup_history_commit(
            h,
            "<svg><rect x=\"10\"/></svg>".into(),
            Some("attr:0:x".into()),
            100,
        );
        assert_eq!(h.current, "<svg><rect x=\"10\"/></svg>");
        assert_eq!(h.past.len(), 1);

        let u1 = sh_ws_mockup_history_undo(h);
        assert_eq!(u1.value.as_deref(), Some("<svg/>"));
        assert!(u1.state.past.is_empty());
        assert_eq!(u1.state.future.len(), 1);

        let r1 = sh_ws_mockup_history_redo(u1.state);
        assert_eq!(r1.value.as_deref(), Some("<svg><rect x=\"10\"/></svg>"));

        let b = sh_ws_mockup_history_break_coalesce(r1.state);
        let c = sh_ws_mockup_history_commit(
            b,
            "<svg><rect x=\"20\"/></svg>".into(),
            Some("attr:0:x".into()),
            100,
        );
        let u2 = sh_ws_mockup_history_undo(c);
        assert_eq!(u2.value.as_deref(), Some("<svg><rect x=\"10\"/></svg>"));
    }

    #[test]
    fn respects_max_entries_bound() {
        let mut h = ShWsSourceHistoryState {
            current: "0".into(),
            past: vec![],
            future: vec![],
            last_key: None,
        };
        for i in 1..=5 {
            h = sh_ws_mockup_history_commit(h, i.to_string(), None, 2);
        }
        assert_eq!(h.past, vec!["3".to_string(), "4".to_string()]);
        assert_eq!(h.current, "5");
    }
}
