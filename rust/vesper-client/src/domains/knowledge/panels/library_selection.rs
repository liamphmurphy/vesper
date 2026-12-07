//! Multi-select click, Cmd-click toggle, Shift-click extend, and arrow-key navigation
//! state machine for the Library grid.

use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum KlSelectionModifier {
    None,
    Toggle,
    Extend,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, uniffi::Record)]
pub struct KlLibrarySelectionState {
    pub selected: Vec<String>,
    pub focused: Option<String>,
    pub anchor: Option<String>,
}

impl KlLibrarySelectionState {
    fn selected_set(&self) -> HashSet<String> {
        self.selected.iter().cloned().collect()
    }

    fn set_selected(&mut self, set: HashSet<String>) {
        let mut list: Vec<String> = set.into_iter().collect();
        list.sort();
        self.selected = list;
    }

    pub fn click(&mut self, id: &str, ids: &[String], modifier: KlSelectionModifier) {
        let mut set = self.selected_set();
        match modifier {
            KlSelectionModifier::Toggle => {
                if set.contains(id) {
                    set.remove(id);
                    self.focused = if set.is_empty() {
                        None
                    } else if self.focused.as_deref() == Some(id) {
                        ids.iter().find(|x| set.contains(*x)).cloned()
                    } else {
                        self.focused.clone()
                    };
                    if self.anchor.as_deref() == Some(id) {
                        self.anchor = self.focused.clone();
                    }
                    self.set_selected(set);
                    return;
                }
                set.insert(id.to_string());
                self.anchor = Some(id.to_string());
            }
            KlSelectionModifier::Extend => {
                if let Some(anchor) = self.anchor.as_deref() {
                    if let (Some(from), Some(to)) = (
                        ids.iter().position(|x| x == anchor),
                        ids.iter().position(|x| x == id),
                    ) {
                        let lo = from.min(to);
                        let hi = from.max(to);
                        set = ids[lo..=hi].iter().cloned().collect();
                    } else {
                        set.clear();
                        set.insert(id.to_string());
                        self.anchor = Some(id.to_string());
                    }
                } else {
                    set.clear();
                    set.insert(id.to_string());
                    self.anchor = Some(id.to_string());
                }
            }
            KlSelectionModifier::None => {
                set.clear();
                set.insert(id.to_string());
                self.anchor = Some(id.to_string());
            }
        }
        self.focused = Some(id.to_string());
        self.set_selected(set);
    }

    pub fn move_by(&mut self, offset: isize, ids: &[String], extend: bool) {
        if ids.is_empty() {
            return;
        }
        let Some(focused) = self.focused.as_deref() else {
            self.click(&ids[0], ids, KlSelectionModifier::None);
            return;
        };
        let Some(at) = ids.iter().position(|x| x == focused) else {
            self.click(&ids[0], ids, KlSelectionModifier::None);
            return;
        };
        let next_idx = (at as isize + offset).clamp(0, (ids.len() - 1) as isize) as usize;
        let next = ids[next_idx].clone();
        self.click(
            &next,
            ids,
            if extend {
                KlSelectionModifier::Extend
            } else {
                KlSelectionModifier::None
            },
        );
    }

    pub fn select_all(&mut self, ids: &[String]) {
        let set: HashSet<String> = ids.iter().cloned().collect();
        let focused_present = self
            .focused
            .as_deref()
            .is_some_and(|f| ids.iter().any(|x| x == f));
        if !focused_present {
            self.focused = ids.first().cloned();
        }
        self.anchor = self.focused.clone();
        self.set_selected(set);
    }

    pub fn clear(&mut self) {
        self.selected.clear();
        self.focused = None;
        self.anchor = None;
    }

    pub fn prune(&mut self, ids: &[String]) {
        let present: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let set: HashSet<String> = self
            .selected
            .iter()
            .filter(|id| present.contains(id.as_str()))
            .cloned()
            .collect();
        if let Some(f) = self.focused.as_deref()
            && !present.contains(f)
        {
            self.focused = ids.iter().find(|x| set.contains(*x)).cloned();
        }
        if let Some(a) = self.anchor.as_deref()
            && !present.contains(a)
        {
            self.anchor = self.focused.clone();
        }
        self.set_selected(set);
    }

    pub fn targets(&self, id: &str, ids: &[String]) -> Vec<String> {
        let set = self.selected_set();
        if set.contains(id) && set.len() > 1 {
            ids.iter().filter(|x| set.contains(*x)).cloned().collect()
        } else {
            vec![id.to_string()]
        }
    }

    pub fn ordered(&self, ids: &[String]) -> Vec<String> {
        let set = self.selected_set();
        ids.iter().filter(|x| set.contains(*x)).cloned().collect()
    }

    pub fn is_all_selected(&self, ids: &[String]) -> bool {
        if ids.is_empty() {
            return false;
        }
        let set = self.selected_set();
        ids.iter().all(|x| set.contains(x))
    }

    pub fn toggle_all(&mut self, ids: &[String]) {
        if self.is_all_selected(ids) {
            self.clear();
        } else {
            self.select_all(ids);
        }
    }

    pub fn shows_bar(&self, selecting: bool) -> bool {
        selecting || self.selected.len() > 1
    }
}

pub fn tap_modifier(selecting: bool, command: bool, shift: bool) -> KlSelectionModifier {
    if shift {
        KlSelectionModifier::Extend
    } else if command || selecting {
        KlSelectionModifier::Toggle
    } else {
        KlSelectionModifier::None
    }
}

#[uniffi::export]
pub fn kl_selection_click(
    mut state: KlLibrarySelectionState,
    id: String,
    ids: Vec<String>,
    modifier: KlSelectionModifier,
) -> KlLibrarySelectionState {
    state.click(&id, &ids, modifier);
    state
}

#[uniffi::export]
pub fn kl_selection_move(
    mut state: KlLibrarySelectionState,
    offset: i64,
    ids: Vec<String>,
    extend: bool,
) -> KlLibrarySelectionState {
    state.move_by(offset as isize, &ids, extend);
    state
}

#[uniffi::export]
pub fn kl_selection_select_all(
    mut state: KlLibrarySelectionState,
    ids: Vec<String>,
) -> KlLibrarySelectionState {
    state.select_all(&ids);
    state
}

#[uniffi::export]
pub fn kl_selection_prune(
    mut state: KlLibrarySelectionState,
    ids: Vec<String>,
) -> KlLibrarySelectionState {
    state.prune(&ids);
    state
}

#[uniffi::export]
pub fn kl_selection_toggle_all(
    mut state: KlLibrarySelectionState,
    ids: Vec<String>,
) -> KlLibrarySelectionState {
    state.toggle_all(&ids);
    state
}

#[uniffi::export]
pub fn kl_selection_targets(
    state: KlLibrarySelectionState,
    id: String,
    ids: Vec<String>,
) -> Vec<String> {
    state.targets(&id, &ids)
}

#[uniffi::export]
pub fn kl_selection_ordered(state: KlLibrarySelectionState, ids: Vec<String>) -> Vec<String> {
    state.ordered(&ids)
}

#[uniffi::export]
pub fn kl_selection_is_all_selected(state: KlLibrarySelectionState, ids: Vec<String>) -> bool {
    state.is_all_selected(&ids)
}

#[uniffi::export]
pub fn kl_selection_shows_bar(state: KlLibrarySelectionState, selecting: bool) -> bool {
    state.shows_bar(selecting)
}

#[uniffi::export]
pub fn kl_selection_tap_modifier(
    selecting: bool,
    command: bool,
    shift: bool,
) -> KlSelectionModifier {
    tap_modifier(selecting, command, shift)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> Vec<String> {
        ["a", "b", "c", "d", "e"]
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    }

    #[test]
    fn click_toggle_extend_and_arrow_navigation() {
        let ids = ids();
        let mut s = KlLibrarySelectionState::default();
        s.click("b", &ids, KlSelectionModifier::None);
        assert_eq!(s.selected, vec!["b"]);
        s.click("d", &ids, KlSelectionModifier::Extend);
        assert_eq!(s.selected, vec!["b", "c", "d"]);
        assert_eq!(s.focused.as_deref(), Some("d"));
        s.click("a", &ids, KlSelectionModifier::Toggle);
        s.click("c", &ids, KlSelectionModifier::Toggle);
        assert_eq!(s.targets("b", &ids), vec!["a", "b", "d"]);
        assert_eq!(s.targets("e", &ids), vec!["e"]);

        let mut nav = KlLibrarySelectionState::default();
        nav.move_by(1, &ids, false);
        assert_eq!(nav.focused.as_deref(), Some("a"));
        nav.move_by(3, &ids, false);
        assert_eq!(nav.focused.as_deref(), Some("d"));
        nav.move_by(3, &ids, false);
        assert_eq!(nav.focused.as_deref(), Some("e"));
        nav.move_by(-1, &ids, true);
        assert_eq!(nav.selected, vec!["d", "e"]);
    }

    #[test]
    fn anchor_resets_when_deselected_and_toggle_all() {
        let ids = ids();
        let mut s = KlLibrarySelectionState::default();
        s.click("b", &ids, KlSelectionModifier::Toggle);
        s.click("b", &ids, KlSelectionModifier::Toggle);
        assert!(s.selected.is_empty());
        assert_eq!(s.anchor, None);
        s.click("d", &ids, KlSelectionModifier::Extend);
        assert_eq!(s.selected, vec!["d"]);
        s.toggle_all(&ids);
        assert!(s.is_all_selected(&ids));
        assert!(s.shows_bar(false));
        s.toggle_all(&ids);
        assert!(s.selected.is_empty());
    }
}
