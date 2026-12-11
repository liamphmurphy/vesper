//! Lexing, source splitting, front-matter/directive stripping, and cursor helpers for Mermaid.

use super::EmMermaidError;
use super::svg::unquote;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmMermaidLine {
    pub number: i64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmMermaidSource {
    pub keyword: String,
    pub header_rest: String,
    pub header_line: i64,
    pub lines: Vec<EmMermaidLine>,
    pub title: Option<String>,
}

impl EmMermaidSource {
    pub fn parse(source: &str) -> Result<Self, EmMermaidError> {
        let normalized = source.replace("\r\n", "\n").replace('\r', "\n");
        let raw: Vec<&str> = normalized.split('\n').collect();
        let mut i = 0usize;
        let mut title: Option<String> = None;

        while i < raw.len() && raw[i].trim().is_empty() {
            i += 1;
        }
        if i < raw.len() && raw[i].trim() == "---" {
            let open = i;
            i += 1;
            let mut closed = false;
            while i < raw.len() {
                let line_raw = raw[i];
                let t = line_raw.trim();
                i += 1;
                if t == "---" {
                    closed = true;
                    break;
                }
                if line_raw.starts_with("title:") {
                    let rest = t.strip_prefix("title:").unwrap_or("").trim();
                    title = Some(unquote(rest));
                }
            }
            if !closed {
                return Err(EmMermaidError::Syntax {
                    line: (open + 1) as i64,
                    message: "front matter isn't closed with ---".into(),
                });
            }
        }

        let mut lines: Vec<EmMermaidLine> = Vec::new();
        let mut in_directive = false;
        for (n, raw_line) in raw.iter().enumerate().skip(i) {
            let t = raw_line.trim();
            if in_directive {
                if t.contains("}%%") {
                    in_directive = false;
                }
                continue;
            }
            if t.starts_with("%%{") {
                if !t.contains("}%%") {
                    in_directive = true;
                }
                continue;
            }
            if t.is_empty() || t.starts_with("%%") {
                continue;
            }
            lines.push(EmMermaidLine {
                number: (n + 1) as i64,
                text: t.to_string(),
            });
        }

        let Some(first) = lines.first() else {
            return Err(EmMermaidError::Syntax {
                line: raw.len().max(1) as i64,
                message: "the diagram is empty".into(),
            });
        };
        let head = &first.text;
        let end = head.find([' ', '\t', ';']).unwrap_or(head.len());
        let keyword = head[..end].to_string();
        let header_rest = head[end..].trim().to_string();
        let header_line = first.number;
        let body_lines = lines[1..].to_vec();
        let title = title.filter(|s| !s.is_empty());

        Ok(Self {
            keyword,
            header_rest,
            header_line,
            lines: body_lines,
            title,
        })
    }
}

/// Splits on any of `separators` outside double quotes, brackets and parentheses, trimming
/// each piece and dropping empty ones.
pub fn split_top_level(s: &str, separators: &[char]) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut quoted = false;
    for ch in s.chars() {
        if ch == '"' {
            quoted = !quoted;
        }
        if !quoted {
            if matches!(ch, '(' | '[' | '{') {
                depth += 1;
            }
            if matches!(ch, ')' | ']' | '}') {
                depth = depth.saturating_sub(1);
            }
            if depth == 0 && separators.contains(&ch) {
                let trimmed = current.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_string());
                }
                current.clear();
                continue;
            }
        }
        current.push(ch);
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
    out
}

/// Statement lines with `;` separators split out, keeping each piece's line number.
pub fn statements(
    lines: &[EmMermaidLine],
    header_rest: &str,
    header_line: i64,
) -> Vec<EmMermaidLine> {
    let mut out = Vec::new();
    let rest = header_rest.trim_matches(|c: char| c == ';' || c == ' ' || c == '\t');
    if !rest.is_empty() {
        for piece in split_top_level(rest, &[';']) {
            out.push(EmMermaidLine {
                number: header_line,
                text: piece,
            });
        }
    }
    for l in lines {
        for piece in split_top_level(&l.text, &[';']) {
            out.push(EmMermaidLine {
                number: l.number,
                text: piece,
            });
        }
    }
    out
}

/// `word rest` -> `(word, rest)`.
pub fn first_word(s: &str) -> (String, String) {
    let t = s.trim();
    match t.find([' ', '\t']) {
        Some(sp) => (t[..sp].to_string(), t[sp..].trim().to_string()),
        None => (t.to_string(), String::new()),
    }
}

/// `prefix` at the start of `s`, case-insensitively, followed by a space, tab, colon, or end.
pub fn keyword(s: &str, prefix: &str) -> Option<String> {
    if s.len() < prefix.len() {
        return None;
    }
    // Check char-safe boundary
    if !s.is_char_boundary(prefix.len()) {
        return None;
    }
    if !s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        return None;
    }
    let rest = &s[prefix.len()..];
    match rest.chars().next() {
        None | Some(' ' | '\t' | ':') => Some(rest.trim().to_string()),
        _ => None,
    }
}

/// Forward-only character cursor over a statement.
#[derive(Debug, Clone)]
pub struct Cursor {
    pub chars: Vec<char>,
    pub i: usize,
}

impl Cursor {
    pub fn new(s: &str) -> Self {
        Self {
            chars: s.chars().collect(),
            i: 0,
        }
    }

    pub fn at_end(&self) -> bool {
        self.i >= self.chars.len()
    }

    pub fn peek(&self) -> Option<char> {
        self.chars.get(self.i).copied()
    }

    pub fn peek_offset(&self, offset: isize) -> Option<char> {
        let idx = self.i as isize + offset;
        if idx >= 0 && (idx as usize) < self.chars.len() {
            Some(self.chars[idx as usize])
        } else {
            None
        }
    }

    pub fn rest(&self) -> String {
        if self.i < self.chars.len() {
            self.chars[self.i..].iter().collect()
        } else {
            String::new()
        }
    }

    pub fn starts_with(&self, s: &str) -> bool {
        let a: Vec<char> = s.chars().collect();
        if self.i + a.len() > self.chars.len() {
            return false;
        }
        self.chars[self.i..self.i + a.len()] == a[..]
    }

    pub fn skip_spaces(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.i += 1;
        }
    }

    pub fn eat(&mut self, s: &str) -> bool {
        if !self.starts_with(s) {
            return false;
        }
        self.i += s.chars().count();
        true
    }
}
