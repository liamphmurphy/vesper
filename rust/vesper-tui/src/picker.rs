//! Telescope-style fuzzy picker modal for Spaces, Chats, Personas, Harnesses, Models, and Repos.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerItem {
    pub id: String,
    pub title: String,
    pub subtitle: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    SpaceAndChat,
    Persona,
    Harness,
    Repository,
}

impl PickerKind {
    pub fn title(self) -> &'static str {
        match self {
            PickerKind::SpaceAndChat => "Switch Space / Chat (Enter select, Ctrl-N new chat)",
            PickerKind::Persona => "Select Persona",
            PickerKind::Harness => "Select Harness",
            PickerKind::Repository => "Select Repository",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerAction {
    None,
    Close,
    Select(PickerItem),
    CreateNewChat,
}

#[derive(Debug, Clone)]
pub struct PickerState {
    pub kind: PickerKind,
    pub query: String,
    pub items: Vec<PickerItem>,
    pub filtered: Vec<usize>,
    pub selected: usize,
}

impl PickerState {
    pub fn new(kind: PickerKind, items: Vec<PickerItem>) -> Self {
        let mut state = Self {
            kind,
            query: String::new(),
            items,
            filtered: Vec::new(),
            selected: 0,
        };
        state.refilter();
        state
    }

    pub fn visible_items(&self) -> Vec<&PickerItem> {
        self.filtered
            .iter()
            .filter_map(|&idx| self.items.get(idx))
            .collect()
    }

    pub fn selected_item(&self) -> Option<&PickerItem> {
        let idx = *self.filtered.get(self.selected)?;
        self.items.get(idx)
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> PickerAction {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('n') if self.kind == PickerKind::SpaceAndChat => {
                    return PickerAction::CreateNewChat;
                }
                KeyCode::Char('j') | KeyCode::Char('n') => {
                    self.move_down();
                    return PickerAction::None;
                }
                KeyCode::Char('k') | KeyCode::Char('p') => {
                    self.move_up();
                    return PickerAction::None;
                }
                _ => {}
            }
        }
        match key.code {
            KeyCode::Esc => PickerAction::Close,
            KeyCode::Enter => match self.selected_item().cloned() {
                Some(item) => PickerAction::Select(item),
                None => PickerAction::Close,
            },
            KeyCode::Down => {
                self.move_down();
                PickerAction::None
            }
            KeyCode::Up => {
                self.move_up();
                PickerAction::None
            }
            KeyCode::Backspace => {
                self.query.pop();
                self.refilter();
                PickerAction::None
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.query.push(c);
                self.refilter();
                PickerAction::None
            }
            _ => PickerAction::None,
        }
    }

    fn move_down(&mut self) {
        if !self.filtered.is_empty() {
            self.selected = (self.selected + 1) % self.filtered.len();
        }
    }

    fn move_up(&mut self) {
        if !self.filtered.is_empty() {
            self.selected = if self.selected == 0 {
                self.filtered.len() - 1
            } else {
                self.selected - 1
            };
        }
    }

    fn refilter(&mut self) {
        let q = self.query.trim().to_ascii_lowercase();
        let mut scored: Vec<(i32, usize)> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                if q.is_empty() {
                    return Some((0, idx));
                }
                let hay = format!("{} {}", item.title, item.subtitle).to_ascii_lowercase();
                fuzzy_score(&q, &hay).map(|score| (score, idx))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        self.filtered = scored.into_iter().map(|(_, idx)| idx).collect();
        if self.selected >= self.filtered.len() {
            self.selected = 0;
        }
    }
}

/// Simple subsequence fuzzy matcher returning higher scores for contiguous/prefix matches.
pub fn fuzzy_score(needle: &str, haystack: &str) -> Option<i32> {
    if needle.is_empty() {
        return Some(0);
    }
    let mut score = 0i32;
    let mut prev_match: Option<usize> = None;
    let mut hay_chars = haystack.char_indices().peekable();

    for n in needle.chars() {
        let mut found = None;
        for (pos, h) in hay_chars.by_ref() {
            if h == n {
                found = Some(pos);
                break;
            }
        }
        let pos = found?;
        score += 10;
        if pos == 0 {
            score += 15;
        }
        if let Some(prev) = prev_match
            && pos == prev + 1
        {
            score += 12;
        }
        prev_match = Some(pos);
    }
    Some(score)
}
