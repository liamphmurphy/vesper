//! Unified fuzzy Command Palette & specialized pickers for Spaces/Chats, Actions,
//! Personas, Harnesses, and Repositories.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteCommand {
    NewChat,
    SwitchPersona,
    SwitchHarness,
    SwitchRepository,
    ToggleSidebar,
    ToggleDrawer,
    ToggleActivity,
    OpenApproval,
    ToggleInputStyle,
    OpenExternalEditor,
    CopyLastReply,
    RetryLastTurn,
    ShowShortcuts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerItem {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub shortcut: Option<String>,
    pub command: Option<PaletteCommand>,
}

impl PickerItem {
    pub fn simple(
        id: impl Into<String>,
        title: impl Into<String>,
        subtitle: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            subtitle: subtitle.into(),
            shortcut: None,
            command: None,
        }
    }

    pub fn action(
        id: impl Into<String>,
        title: impl Into<String>,
        subtitle: impl Into<String>,
        shortcut: Option<&str>,
        command: PaletteCommand,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            subtitle: subtitle.into(),
            shortcut: shortcut.map(str::to_string),
            command: Some(command),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    SpaceAndChat,
    Commands,
    Persona,
    Harness,
    Repository,
}

impl PickerKind {
    pub const ALL_TABS: [PickerKind; 5] = [
        PickerKind::SpaceAndChat,
        PickerKind::Commands,
        PickerKind::Persona,
        PickerKind::Harness,
        PickerKind::Repository,
    ];

    pub fn title(self) -> &'static str {
        match self {
            PickerKind::SpaceAndChat => "Switch Space / Chat",
            PickerKind::Commands => "Command Palette",
            PickerKind::Persona => "Select Persona",
            PickerKind::Harness => "Select Harness",
            PickerKind::Repository => "Select Repository",
        }
    }

    pub fn tab_label(self) -> &'static str {
        match self {
            PickerKind::SpaceAndChat => "Chats",
            PickerKind::Commands => "Actions",
            PickerKind::Persona => "Personas",
            PickerKind::Harness => "Harnesses",
            PickerKind::Repository => "Repos",
        }
    }

    pub fn next_tab(self) -> Self {
        let idx = Self::ALL_TABS.iter().position(|k| *k == self).unwrap_or(0);
        Self::ALL_TABS[(idx + 1) % Self::ALL_TABS.len()]
    }

    pub fn prev_tab(self) -> Self {
        let idx = Self::ALL_TABS.iter().position(|k| *k == self).unwrap_or(0);
        if idx == 0 {
            Self::ALL_TABS[Self::ALL_TABS.len() - 1]
        } else {
            Self::ALL_TABS[idx - 1]
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerAction {
    None,
    Close,
    Select(PickerItem),
    CreateNewChat,
    SwitchTab(PickerKind),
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

    pub fn select_visible(&mut self, visible_idx: usize) -> Option<PickerItem> {
        let idx = *self.filtered.get(visible_idx)?;
        self.selected = visible_idx;
        self.items.get(idx).cloned()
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
            KeyCode::Tab => PickerAction::SwitchTab(self.kind.next_tab()),
            KeyCode::BackTab => PickerAction::SwitchTab(self.kind.prev_tab()),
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

    pub fn move_down(&mut self) {
        if !self.filtered.is_empty() {
            self.selected = (self.selected + 1) % self.filtered.len();
        }
    }

    pub fn move_up(&mut self) {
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
                let hay = format!(
                    "{} {} {}",
                    item.title,
                    item.subtitle,
                    item.shortcut.as_deref().unwrap_or("")
                )
                .to_ascii_lowercase();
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
