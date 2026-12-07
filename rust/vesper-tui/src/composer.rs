//! Built-in vim modal multiline composer with `$EDITOR` (`Ctrl-G`) escape hatch.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerMode {
    Insert,
    Normal,
}

impl ComposerMode {
    pub fn label(self) -> &'static str {
        match self {
            ComposerMode::Insert => "INSERT",
            ComposerMode::Normal => "NORMAL",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerAction {
    None,
    Submit(String),
    OpenExternalEditor,
    FocusTranscript,
}

#[derive(Debug, Clone)]
pub struct Composer {
    lines: Vec<String>,
    row: usize,
    col: usize,
    mode: ComposerMode,
    pending_d: bool,
    undo_stack: Vec<(Vec<String>, usize, usize)>,
}

impl Default for Composer {
    fn default() -> Self {
        Self::new()
    }
}

impl Composer {
    pub fn new() -> Self {
        Self {
            lines: vec![String::new()],
            row: 0,
            col: 0,
            mode: ComposerMode::Insert,
            pending_d: false,
            undo_stack: Vec::new(),
        }
    }

    pub fn mode(&self) -> ComposerMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: ComposerMode) {
        self.mode = mode;
        self.pending_d = false;
        self.clamp_cursor();
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub fn is_empty(&self) -> bool {
        self.lines.len() == 1 && self.lines[0].trim().is_empty()
    }

    pub fn set_text(&mut self, text: &str) {
        self.push_undo();
        let split: Vec<String> = text.lines().map(str::to_string).collect();
        self.lines = if split.is_empty() {
            vec![String::new()]
        } else {
            split
        };
        self.row = self.lines.len().saturating_sub(1);
        self.col = self.line_char_len(self.row);
        self.pending_d = false;
    }

    pub fn clear(&mut self) {
        self.push_undo();
        self.lines = vec![String::new()];
        self.row = 0;
        self.col = 0;
        self.pending_d = false;
    }

    /// Returns the active `@prefix` token under the cursor (if any) for persona mention hints.
    pub fn active_mention_prefix(&self) -> Option<String> {
        let line = self.lines.get(self.row)?;
        let byte_idx = char_to_byte_idx(line, self.col);
        let before = &line[..byte_idx];
        let at_pos = before.rfind('@')?;
        if at_pos > 0 {
            let prev = before[..at_pos].chars().next_back()?;
            if !prev.is_whitespace() {
                return None;
            }
        }
        let token = &before[at_pos + 1..];
        if token.chars().any(char::is_whitespace) {
            return None;
        }
        Some(token.to_string())
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> ComposerAction {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('g') => return ComposerAction::OpenExternalEditor,
                KeyCode::Char('s') => return self.submit_if_non_empty(),
                KeyCode::Char('j') => {
                    self.insert_newline();
                    return ComposerAction::None;
                }
                _ => {}
            }
        }

        match self.mode {
            ComposerMode::Insert => self.handle_insert(key),
            ComposerMode::Normal => self.handle_normal(key),
        }
    }

    fn handle_insert(&mut self, key: KeyEvent) -> ComposerAction {
        match key.code {
            KeyCode::Esc => {
                self.mode = ComposerMode::Normal;
                if self.col > 0 {
                    self.col = self.col.saturating_sub(1);
                }
                self.clamp_cursor();
                ComposerAction::None
            }
            KeyCode::Enter => {
                if key.modifiers.contains(KeyModifiers::SHIFT)
                    || key.modifiers.contains(KeyModifiers::ALT)
                {
                    self.insert_newline();
                    ComposerAction::None
                } else {
                    self.submit_if_non_empty()
                }
            }
            KeyCode::Backspace => {
                self.backspace();
                ComposerAction::None
            }
            KeyCode::Delete => {
                self.delete_char_at_cursor();
                ComposerAction::None
            }
            KeyCode::Left => {
                self.move_left();
                ComposerAction::None
            }
            KeyCode::Right => {
                self.move_right();
                ComposerAction::None
            }
            KeyCode::Up => {
                if self.row == 0 {
                    return ComposerAction::FocusTranscript;
                }
                self.row -= 1;
                self.clamp_cursor();
                ComposerAction::None
            }
            KeyCode::Down => {
                if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.clamp_cursor();
                }
                ComposerAction::None
            }
            KeyCode::Home => {
                self.col = 0;
                ComposerAction::None
            }
            KeyCode::End => {
                self.col = self.line_char_len(self.row);
                ComposerAction::None
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.insert_char(c);
                ComposerAction::None
            }
            _ => ComposerAction::None,
        }
    }

    fn handle_normal(&mut self, key: KeyEvent) -> ComposerAction {
        if self.pending_d {
            self.pending_d = false;
            if key.code == KeyCode::Char('d') {
                self.delete_current_line();
                return ComposerAction::None;
            }
        }

        match key.code {
            KeyCode::Enter => self.submit_if_non_empty(),
            KeyCode::Char('i') => {
                self.mode = ComposerMode::Insert;
                ComposerAction::None
            }
            KeyCode::Char('a') => {
                self.mode = ComposerMode::Insert;
                let len = self.line_char_len(self.row);
                if self.col < len {
                    self.col += 1;
                }
                ComposerAction::None
            }
            KeyCode::Char('I') => {
                self.col = 0;
                self.mode = ComposerMode::Insert;
                ComposerAction::None
            }
            KeyCode::Char('A') => {
                self.col = self.line_char_len(self.row);
                self.mode = ComposerMode::Insert;
                ComposerAction::None
            }
            KeyCode::Char('o') => {
                self.push_undo();
                self.row += 1;
                self.lines.insert(self.row, String::new());
                self.col = 0;
                self.mode = ComposerMode::Insert;
                ComposerAction::None
            }
            KeyCode::Char('O') => {
                self.push_undo();
                self.lines.insert(self.row, String::new());
                self.col = 0;
                self.mode = ComposerMode::Insert;
                ComposerAction::None
            }
            KeyCode::Char('h') | KeyCode::Left => {
                self.move_left();
                ComposerAction::None
            }
            KeyCode::Char('l') | KeyCode::Right => {
                self.move_right();
                ComposerAction::None
            }
            KeyCode::Char('k') | KeyCode::Up => {
                if self.row == 0 {
                    return ComposerAction::FocusTranscript;
                }
                self.row -= 1;
                self.clamp_cursor();
                ComposerAction::None
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.clamp_cursor();
                }
                ComposerAction::None
            }
            KeyCode::Char('0') | KeyCode::Home => {
                self.col = 0;
                ComposerAction::None
            }
            KeyCode::Char('$') | KeyCode::End => {
                let len = self.line_char_len(self.row);
                self.col = len.saturating_sub(1);
                ComposerAction::None
            }
            KeyCode::Char('w') => {
                self.move_word_forward();
                ComposerAction::None
            }
            KeyCode::Char('b') => {
                self.move_word_backward();
                ComposerAction::None
            }
            KeyCode::Char('x') => {
                self.delete_char_at_cursor();
                ComposerAction::None
            }
            KeyCode::Char('d') => {
                self.pending_d = true;
                ComposerAction::None
            }
            KeyCode::Char('u') => {
                self.undo();
                ComposerAction::None
            }
            _ => ComposerAction::None,
        }
    }

    fn submit_if_non_empty(&mut self) -> ComposerAction {
        let text = self.text();
        if text.trim().is_empty() {
            return ComposerAction::None;
        }
        self.clear();
        self.mode = ComposerMode::Insert;
        ComposerAction::Submit(text)
    }

    fn push_undo(&mut self) {
        if self.undo_stack.len() >= 64 {
            self.undo_stack.remove(0);
        }
        self.undo_stack
            .push((self.lines.clone(), self.row, self.col));
    }

    fn undo(&mut self) {
        if let Some((lines, row, col)) = self.undo_stack.pop() {
            self.lines = lines;
            self.row = row;
            self.col = col;
            self.clamp_cursor();
        }
    }

    fn line_char_len(&self, row: usize) -> usize {
        self.lines.get(row).map(|l| l.chars().count()).unwrap_or(0)
    }

    fn clamp_cursor(&mut self) {
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        if self.row >= self.lines.len() {
            self.row = self.lines.len() - 1;
        }
        let len = self.line_char_len(self.row);
        let max_col = match self.mode {
            ComposerMode::Insert => len,
            ComposerMode::Normal => len.saturating_sub(1),
        };
        if self.col > max_col {
            self.col = max_col;
        }
    }

    fn insert_char(&mut self, c: char) {
        self.push_undo();
        let line = &mut self.lines[self.row];
        let idx = char_to_byte_idx(line, self.col);
        line.insert(idx, c);
        self.col += 1;
    }

    fn insert_newline(&mut self) {
        self.push_undo();
        let idx = char_to_byte_idx(&self.lines[self.row], self.col);
        let tail = self.lines[self.row].split_off(idx);
        self.row += 1;
        self.lines.insert(self.row, tail);
        self.col = 0;
    }

    fn backspace(&mut self) {
        if self.col > 0 {
            self.push_undo();
            let line = &mut self.lines[self.row];
            let start = char_to_byte_idx(line, self.col - 1);
            let end = char_to_byte_idx(line, self.col);
            line.replace_range(start..end, "");
            self.col -= 1;
        } else if self.row > 0 {
            self.push_undo();
            let current = self.lines.remove(self.row);
            self.row -= 1;
            self.col = self.line_char_len(self.row);
            self.lines[self.row].push_str(&current);
        }
    }

    fn delete_char_at_cursor(&mut self) {
        let len = self.line_char_len(self.row);
        if self.col < len {
            self.push_undo();
            let line = &mut self.lines[self.row];
            let start = char_to_byte_idx(line, self.col);
            let end = char_to_byte_idx(line, self.col + 1);
            line.replace_range(start..end, "");
            self.clamp_cursor();
        }
    }

    fn delete_current_line(&mut self) {
        self.push_undo();
        if self.lines.len() == 1 {
            self.lines[0].clear();
            self.col = 0;
        } else {
            self.lines.remove(self.row);
            if self.row >= self.lines.len() {
                self.row = self.lines.len() - 1;
            }
            self.col = 0;
        }
        self.clamp_cursor();
    }

    fn move_left(&mut self) {
        if self.col > 0 {
            self.col -= 1;
        }
    }

    fn move_right(&mut self) {
        let len = self.line_char_len(self.row);
        let max_col = match self.mode {
            ComposerMode::Insert => len,
            ComposerMode::Normal => len.saturating_sub(1),
        };
        if self.col < max_col {
            self.col += 1;
        }
    }

    fn move_word_forward(&mut self) {
        let chars: Vec<char> = self.lines[self.row].chars().collect();
        let mut i = self.col;
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        self.col = i.min(chars.len().saturating_sub(1));
    }

    fn move_word_backward(&mut self) {
        let chars: Vec<char> = self.lines[self.row].chars().collect();
        let mut i = self.col.min(chars.len().saturating_sub(1));
        if i == 0 {
            return;
        }
        i -= 1;
        while i > 0 && chars[i].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !chars[i - 1].is_whitespace() {
            i -= 1;
        }
        self.col = i;
    }
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}
