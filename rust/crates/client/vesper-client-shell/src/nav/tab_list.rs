//! Ordered tab list mutations, close outcome, and tab strip status logic (`TabList.swift`).

/// Index-based mutation result for `TabList`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavTabListResult {
    pub active_index: u32,
    pub target_index: u32,
    pub changed: bool,
}

/// What closing one tab does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavTabCloseOutcome {
    RemoveTab,
    CloseWindow,
    OpenNewChat,
}

/// Horizontal overflow fade state for the tab strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ShNavTabStripOverflow {
    pub leading: bool,
    pub trailing: bool,
}

/// Computes the clamped insertion index and updated active index for inserting a tab.
#[uniffi::export]
pub fn sh_nav_tab_insert(
    count: u32,
    active_index: u32,
    index: Option<i64>,
    select: bool,
) -> ShNavTabListResult {
    let raw = index.unwrap_or(i64::from(count));
    let i = raw.clamp(0, i64::from(count)) as u32;
    let new_count = count + 1;
    let new_active = if select || new_count == 1 {
        i
    } else if i <= active_index {
        active_index + 1
    } else {
        active_index
    };
    ShNavTabListResult {
        active_index: new_active,
        target_index: i,
        changed: true,
    }
}

/// Computes the updated active index after removing the tab at `index`.
#[uniffi::export]
pub fn sh_nav_tab_remove(count: u32, active_index: u32, index: i64) -> ShNavTabListResult {
    if index < 0 || index >= i64::from(count) {
        return ShNavTabListResult {
            active_index,
            target_index: 0,
            changed: false,
        };
    }
    let idx = index as u32;
    let remaining = count - 1;
    let new_active = if remaining == 0 {
        0
    } else if idx < active_index {
        active_index - 1
    } else if idx == active_index {
        idx.min(remaining - 1)
    } else {
        active_index
    };
    ShNavTabListResult {
        active_index: new_active,
        target_index: idx,
        changed: true,
    }
}

/// Computes the clamped destination index and updated active index after moving a tab.
#[uniffi::export]
pub fn sh_nav_tab_move(
    count: u32,
    active_index: u32,
    source: i64,
    destination: i64,
) -> ShNavTabListResult {
    if source < 0 || source >= i64::from(count) || count == 0 {
        return ShNavTabListResult {
            active_index,
            target_index: 0,
            changed: false,
        };
    }
    let src = source as u32;
    let dst = destination.clamp(0, i64::from(count - 1)) as u32;
    if dst == src {
        return ShNavTabListResult {
            active_index,
            target_index: dst,
            changed: false,
        };
    }
    let new_active = if active_index == src {
        dst
    } else if src < active_index && dst >= active_index {
        active_index - 1
    } else if src > active_index && dst <= active_index {
        active_index + 1
    } else {
        active_index
    };
    ShNavTabListResult {
        active_index: new_active,
        target_index: dst,
        changed: true,
    }
}

/// Next tab index with wrap-around.
#[uniffi::export]
pub fn sh_nav_tab_select_next(count: u32, active_index: u32) -> u32 {
    if count > 1 {
        (active_index + 1) % count
    } else {
        active_index
    }
}

/// Previous tab index with wrap-around.
#[uniffi::export]
pub fn sh_nav_tab_select_previous(count: u32, active_index: u32) -> u32 {
    if count > 1 {
        (active_index + count - 1) % count
    } else {
        active_index
    }
}

/// ⌘1–8 select that tab, ⌘9 selects the last tab.
#[uniffi::export]
pub fn sh_nav_tab_select_numbered(count: u32, number: i64) -> Option<u32> {
    if count == 0 {
        return None;
    }
    let target = if number == 9 {
        i64::from(count) - 1
    } else {
        number - 1
    };
    if target >= 0 && target < i64::from(count) {
        Some(target as u32)
    } else {
        None
    }
}

/// Decides whether closing a tab removes it, closes the window, or replaces it with a new chat.
#[uniffi::export]
pub fn sh_nav_tab_close_outcome(tabs_in_window: i64, other_windows: i64) -> ShNavTabCloseOutcome {
    if tabs_in_window > 1 {
        ShNavTabCloseOutcome::RemoveTab
    } else if other_windows > 0 {
        ShNavTabCloseOutcome::CloseWindow
    } else {
        ShNavTabCloseOutcome::OpenNewChat
    }
}

/// Maps `active_index` into the filtered list of restorable tabs (`has_url[i] == true`).
#[uniffi::export]
pub fn sh_nav_session_state_active_index(has_url: Vec<bool>, active_index: i64) -> Option<u32> {
    let saved_count = has_url.iter().filter(|&&b| b).count();
    if saved_count == 0 {
        return None;
    }
    let prefix_len = active_index.max(0) as usize;
    let before = has_url.iter().take(prefix_len).filter(|&&b| b).count();
    Some(before.min(saved_count - 1) as u32)
}

/// Computes horizontal overflow fade flags for `TabStripView`.
#[uniffi::export(default(threshold = 4.0))]
pub fn sh_nav_tab_strip_overflow(
    content_width: f64,
    container_width: f64,
    content_offset_x: f64,
    threshold: f64,
) -> ShNavTabStripOverflow {
    if content_width <= container_width + threshold {
        return ShNavTabStripOverflow {
            leading: false,
            trailing: false,
        };
    }
    ShNavTabStripOverflow {
        leading: content_offset_x > threshold,
        trailing: (content_offset_x + container_width) < (content_width - threshold),
    }
}

/// Formats the tooltip for a tab given its activity status raw value.
#[uniffi::export]
pub fn sh_nav_tab_strip_tooltip(
    title: String,
    activity: Option<String>,
    is_active: bool,
) -> String {
    match activity.as_deref() {
        Some("running") => format!("{title} — Running"),
        Some("needsAttention") => format!("{title} — Needs attention"),
        Some("unread") if !is_active => format!("{title} — Unread"),
        _ => title,
    }
}

/// Derives the `TabActivityStatus` raw value for a chat tab.
#[uniffi::export]
pub fn sh_nav_chat_tab_activity(
    chat_state: Option<String>,
    unread: i64,
    has_pending_attention: bool,
    is_active_tab: bool,
) -> Option<String> {
    if chat_state.as_deref() == Some("running") {
        return Some("running".to_string());
    }
    if has_pending_attention {
        return Some("needsAttention".to_string());
    }
    if !is_active_tab && unread > 0 {
        return Some("unread".to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_insert_remove_move_and_select() {
        let ins = sh_nav_tab_insert(2, 1, Some(0), false);
        assert_eq!(ins.target_index, 0);
        assert_eq!(ins.active_index, 2);

        let rem = sh_nav_tab_remove(3, 2, 2);
        assert_eq!(rem.active_index, 1);

        let mv = sh_nav_tab_move(4, 1, 0, 2);
        assert!(mv.changed);
        assert_eq!(mv.active_index, 0);

        assert_eq!(sh_nav_tab_select_next(3, 2), 0);
        assert_eq!(sh_nav_tab_select_previous(3, 0), 2);
        assert_eq!(sh_nav_tab_select_numbered(5, 9), Some(4));
        assert_eq!(sh_nav_tab_select_numbered(5, 6), None);
    }

    #[test]
    fn close_outcome_and_strip_logic() {
        assert_eq!(
            sh_nav_tab_close_outcome(2, 0),
            ShNavTabCloseOutcome::RemoveTab
        );
        assert_eq!(
            sh_nav_tab_close_outcome(1, 1),
            ShNavTabCloseOutcome::CloseWindow
        );
        assert_eq!(
            sh_nav_tab_close_outcome(1, 0),
            ShNavTabCloseOutcome::OpenNewChat
        );

        assert_eq!(
            sh_nav_tab_strip_tooltip("Chat".into(), Some("unread".into()), false),
            "Chat — Unread"
        );
        assert_eq!(
            sh_nav_tab_strip_tooltip("Chat".into(), Some("unread".into()), true),
            "Chat"
        );
        assert_eq!(
            sh_nav_chat_tab_activity(Some("running".into()), 0, false, true),
            Some("running".into())
        );
    }
}
