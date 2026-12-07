//! Multi-select click, Cmd-click toggle, Shift-click extend, and arrow-key navigation
//! state machine for the Library grid.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SelectionModifier {
    None,
    Toggle,
    Extend,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LibrarySelectionState {
    pub selected: Vec<String>,
    pub focused: Option<String>,
    pub anchor: Option<String>,
}

impl LibrarySelectionState {
    fn selected_set(&self) -> HashSet<String> {
        self.selected.iter().cloned().collect()
    }

    fn set_selected(&mut self, set: HashSet<String>) {
        let mut list: Vec<String> = set.into_iter().collect();
        list.sort();
        self.selected = list;
    }

    pub fn click(&mut self, id: &str, ids: &[String], modifier: SelectionModifier) {
        let mut set = self.selected_set();
        match modifier {
            SelectionModifier::Toggle => {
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
            SelectionModifier::Extend => {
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
            SelectionModifier::None => {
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
            self.click(&ids[0], ids, SelectionModifier::None);
            return;
        };
        let Some(at) = ids.iter().position(|x| x == focused) else {
            self.click(&ids[0], ids, SelectionModifier::None);
            return;
        };
        let next_idx = (at as isize + offset).clamp(0, (ids.len() - 1) as isize) as usize;
        let next = ids[next_idx].clone();
        self.click(
            &next,
            ids,
            if extend {
                SelectionModifier::Extend
            } else {
                SelectionModifier::None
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

pub fn tap_modifier(selecting: bool, command: bool, shift: bool) -> SelectionModifier {
    if shift {
        SelectionModifier::Extend
    } else if command || selecting {
        SelectionModifier::Toggle
    } else {
        SelectionModifier::None
    }
}

#[derive(Debug, Deserialize)]
struct ClickInput {
    state: LibrarySelectionState,
    id: String,
    ids: Vec<String>,
    modifier: SelectionModifier,
}

#[derive(Debug, Deserialize)]
struct MoveInput {
    state: LibrarySelectionState,
    offset: isize,
    ids: Vec<String>,
    #[serde(default)]
    extend: bool,
}

#[derive(Debug, Deserialize)]
struct IdsInput {
    state: LibrarySelectionState,
    ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct TargetsInput {
    state: LibrarySelectionState,
    id: String,
    ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct TapModifierInput {
    selecting: bool,
    command: bool,
    shift: bool,
}

#[derive(Debug, Deserialize)]
struct ShowsBarInput {
    state: LibrarySelectionState,
    selecting: bool,
}

#[derive(Debug, Serialize)]
struct BoolOut {
    result: bool,
}

#[derive(Debug, Serialize)]
struct ListOut {
    items: Vec<String>,
}

#[derive(Debug, Serialize)]
struct ModifierOut {
    modifier: SelectionModifier,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "selection.click" => {
            let mut input: ClickInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            input.state.click(&input.id, &input.ids, input.modifier);
            serde_json::to_string(&input.state).map_err(|e| e.to_string())
        }
        "selection.move" => {
            let mut input: MoveInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            input.state.move_by(input.offset, &input.ids, input.extend);
            serde_json::to_string(&input.state).map_err(|e| e.to_string())
        }
        "selection.select_all" => {
            let mut input: IdsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            input.state.select_all(&input.ids);
            serde_json::to_string(&input.state).map_err(|e| e.to_string())
        }
        "selection.prune" => {
            let mut input: IdsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            input.state.prune(&input.ids);
            serde_json::to_string(&input.state).map_err(|e| e.to_string())
        }
        "selection.toggle_all" => {
            let mut input: IdsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            input.state.toggle_all(&input.ids);
            serde_json::to_string(&input.state).map_err(|e| e.to_string())
        }
        "selection.targets" => {
            let input: TargetsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let items = input.state.targets(&input.id, &input.ids);
            serde_json::to_string(&ListOut { items }).map_err(|e| e.to_string())
        }
        "selection.ordered" => {
            let input: IdsInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let items = input.state.ordered(&input.ids);
            serde_json::to_string(&ListOut { items }).map_err(|e| e.to_string())
        }
        "selection.is_all_selected" => {
            let input: IdsInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&BoolOut {
                result: input.state.is_all_selected(&input.ids),
            })
            .map_err(|e| e.to_string())
        }
        "selection.shows_bar" => {
            let input: ShowsBarInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&BoolOut {
                result: input.state.shows_bar(input.selecting),
            })
            .map_err(|e| e.to_string())
        }
        "selection.tap_modifier" => {
            let input: TapModifierInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&ModifierOut {
                modifier: tap_modifier(input.selecting, input.command, input.shift),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown selection op: {op}")),
    }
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
        let mut s = LibrarySelectionState::default();
        s.click("b", &ids, SelectionModifier::None);
        assert_eq!(s.selected, vec!["b"]);
        s.click("d", &ids, SelectionModifier::Extend);
        assert_eq!(s.selected, vec!["b", "c", "d"]);
        assert_eq!(s.focused.as_deref(), Some("d"));
        s.click("a", &ids, SelectionModifier::Toggle);
        s.click("c", &ids, SelectionModifier::Toggle);
        assert_eq!(s.targets("b", &ids), vec!["a", "b", "d"]);
        assert_eq!(s.targets("e", &ids), vec!["e"]);

        let mut nav = LibrarySelectionState::default();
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
        let mut s = LibrarySelectionState::default();
        s.click("b", &ids, SelectionModifier::Toggle);
        s.click("b", &ids, SelectionModifier::Toggle);
        assert!(s.selected.is_empty());
        assert_eq!(s.anchor, None);
        s.click("d", &ids, SelectionModifier::Extend);
        assert_eq!(s.selected, vec!["d"]);
        s.toggle_all(&ids);
        assert!(s.is_all_selected(&ids));
        assert!(s.shows_bar(false));
        s.toggle_all(&ids);
        assert!(s.selected.is_empty());
    }
}
