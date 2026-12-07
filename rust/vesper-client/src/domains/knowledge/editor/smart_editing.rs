//! Pure Rust port of `KnowledgeSmartEditing.swift`:
//! smart Enter list/checklist continuation & exit, Tab/Shift-Tab indent/outdent,
//! delimiter auto-close/skip/wrap, and paired Backspace deletion.

use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::domains::knowledge::editor::syntax::{
    is_inside_code_or_frontmatter, is_inside_fenced_code_or_frontmatter,
};
use crate::domains::knowledge::editor::utf16::{
    Utf16Range, byte_to_utf16, line_content_range, utf16_len, utf16_replace, utf16_slice,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditResult {
    pub text: String,
    pub selection: Utf16Range,
}

fn checklist_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([ \t]*)([-*+])([ \t]+)\[[ xX]\]([ \t]+)(.*)$").unwrap())
}

fn unordered_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([ \t]*)([-*+])([ \t]+)(.*)$").unwrap())
}

fn ordered_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([ \t]*)(\d+)([.)])([ \t]+)(.*)$").unwrap())
}

pub fn handle_newline(text: &str, selection: Utf16Range) -> Option<EditResult> {
    let total = utf16_len(text);
    if selection.end() > total {
        return None;
    }
    if is_inside_code_or_frontmatter(selection.location, text) {
        return None;
    }

    let line_bounds = line_content_range(text, selection.location);
    let line_text = utf16_slice(text, line_bounds);

    let (prefix_u16_len, next_line_prefix) = if let Some(caps) = checklist_re().captures(line_text)
    {
        let indent = caps.get(1)?.as_str();
        let bullet = caps.get(2)?.as_str();
        let body = caps.get(5)?;
        (
            byte_to_utf16(line_text, body.start()),
            format!("{indent}{bullet} [ ] "),
        )
    } else if let Some(caps) = unordered_re().captures(line_text) {
        let indent = caps.get(1)?.as_str();
        let bullet = caps.get(2)?.as_str();
        let body = caps.get(4)?;
        (
            byte_to_utf16(line_text, body.start()),
            format!("{indent}{bullet} "),
        )
    } else {
        let caps = ordered_re().captures(line_text)?;
        let indent = caps.get(1)?.as_str();
        let num: i64 = caps.get(2)?.as_str().parse().ok()?;
        let delim = caps.get(3)?.as_str();
        let body = caps.get(5)?;
        (
            byte_to_utf16(line_text, body.start()),
            format!("{indent}{}{delim} ", num + 1),
        )
    };

    let caret_in_line = selection.location - line_bounds.location;
    if caret_in_line < prefix_u16_len {
        return None;
    }

    let body_text = utf16_slice(
        line_text,
        Utf16Range::new(prefix_u16_len, line_bounds.length - prefix_u16_len),
    );
    let is_empty_item = body_text.trim().is_empty() && selection.length == 0;
    if is_empty_item {
        let next = utf16_replace(text, line_bounds, "")?;
        return Some(EditResult {
            text: next,
            selection: Utf16Range::new(line_bounds.location, 0),
        });
    }

    let insertion = format!("\n{next_line_prefix}");
    let next = utf16_replace(text, selection, &insertion)?;
    let caret_after = selection.location + utf16_len(&insertion);
    Some(EditResult {
        text: next,
        selection: Utf16Range::new(caret_after, 0),
    })
}

pub fn handle_tab(
    text: &str,
    selection: Utf16Range,
    outdent: bool,
    indent_unit: &str,
) -> Option<EditResult> {
    let units: Vec<u16> = text.encode_utf16().collect();
    if selection.end() > units.len() {
        return None;
    }
    if is_inside_code_or_frontmatter(selection.location, text) {
        return None;
    }

    let first_line = line_content_range(text, selection.location);
    let end_anchor = if selection.length > 0 {
        let sel_end = selection.end();
        if sel_end > selection.location && sel_end > 0 && units[sel_end - 1] == 0x0A {
            sel_end - 1
        } else {
            sel_end
        }
    } else {
        selection.location
    };
    let last_line = line_content_range(text, end_anchor);
    let is_multi_line = first_line.location != last_line.location;
    let max_spaces = indent_unit.chars().count();
    let unit_len = utf16_len(indent_unit);

    if !is_multi_line {
        let line_text = utf16_slice(text, first_line);
        if !outdent && !is_list_line(line_text) {
            return None;
        }
        if outdent {
            let removed = leading_outdent_length(line_text, max_spaces);
            if removed == 0 {
                return None;
            }
            let next = utf16_replace(text, Utf16Range::new(first_line.location, removed), "")?;
            let new_loc = selection
                .location
                .saturating_sub(removed)
                .max(first_line.location);
            let new_end = selection.end().saturating_sub(removed).max(new_loc);
            return Some(EditResult {
                text: next,
                selection: Utf16Range::new(new_loc, new_end - new_loc),
            });
        } else {
            let next = utf16_replace(text, Utf16Range::new(first_line.location, 0), indent_unit)?;
            return Some(EditResult {
                text: next,
                selection: Utf16Range::new(selection.location + unit_len, selection.length),
            });
        }
    }

    // Multi-line block indent / outdent.
    let block_start = first_line.location;
    let block_end = last_line.end();
    let block_range = Utf16Range::new(block_start, block_end - block_start);
    let block_text = utf16_slice(text, block_range);
    let lines: Vec<&str> = block_text.split('\n').collect();

    let mut new_lines = Vec::with_capacity(lines.len());
    let mut first_delta: i64 = 0;
    let mut total_delta: i64 = 0;

    for (idx, line) in lines.iter().enumerate() {
        if outdent {
            let removed = leading_outdent_length(line, max_spaces);
            if idx == 0 {
                first_delta = -(removed as i64);
            }
            total_delta -= removed as i64;
            if removed > 0 {
                new_lines.push(line[removed..].to_string());
            } else {
                new_lines.push((*line).to_string());
            }
        } else {
            if idx == 0 {
                first_delta = unit_len as i64;
            }
            total_delta += unit_len as i64;
            new_lines.push(format!("{indent_unit}{line}"));
        }
    }

    if total_delta == 0 {
        return None;
    }
    let replacement = new_lines.join("\n");
    let next = utf16_replace(text, block_range, &replacement)?;
    let new_start = ((selection.location as i64 + first_delta).max(block_start as i64)) as usize;
    let new_end = ((selection.end() as i64 + total_delta).max(new_start as i64)) as usize;
    Some(EditResult {
        text: next,
        selection: Utf16Range::new(new_start, new_end - new_start),
    })
}

pub fn handle_typed_text(inserted: &str, text: &str, selection: Utf16Range) -> Option<EditResult> {
    if inserted.chars().count() != 1 {
        return None;
    }
    let ch = inserted.chars().next()?;
    if !matches!(ch, '[' | ']' | '`' | '*') {
        return None;
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    if selection.end() > units.len() {
        return None;
    }

    if is_inside_fenced_code_or_frontmatter(selection.location, text) {
        return None;
    }

    if selection.length > 0 {
        let (open, close) = match ch {
            '[' => ("[", "]"),
            '`' => ("`", "`"),
            '*' => ("*", "*"),
            _ => return None,
        };
        let selected = utf16_slice(text, selection);
        if selected.contains('\n') || selected.contains('\r') {
            return None;
        }
        let wrapped = format!("{open}{selected}{close}");
        let next = utf16_replace(text, selection, &wrapped)?;
        return Some(EditResult {
            text: next,
            selection: Utf16Range::new(selection.location + utf16_len(open), selection.length),
        });
    }

    let loc = selection.location;
    let prev1 = if loc >= 1 { Some(units[loc - 1]) } else { None };
    let prev2 = if loc >= 2 { Some(units[loc - 2]) } else { None };
    let next1 = if loc < units.len() {
        Some(units[loc])
    } else {
        None
    };
    let next2 = if loc + 1 < units.len() {
        Some(units[loc + 1])
    } else {
        None
    };

    if ch != '`' && is_inside_code_or_frontmatter(loc, text) {
        return None;
    }

    match ch {
        '[' => {
            if prev1 != Some(0x5B) || prev2 == Some(0x5B) || prev2 == Some(0x5C) {
                return None;
            }
            if next1 == Some(0x5D) && next2 == Some(0x5D) {
                return None;
            }
            let next = utf16_replace(text, selection, "[]]")?;
            Some(EditResult {
                text: next,
                selection: Utf16Range::new(loc + 1, 0),
            })
        }
        ']' => {
            if next1 != Some(0x5D) {
                return None;
            }
            Some(EditResult {
                text: text.to_string(),
                selection: Utf16Range::new(loc + 1, 0),
            })
        }
        '`' => {
            if prev1 == Some(0x60) && next1 == Some(0x60) {
                return Some(EditResult {
                    text: text.to_string(),
                    selection: Utf16Range::new(loc + 1, 0),
                });
            }
            if prev1 == Some(0x60) && prev2 == Some(0x60) {
                return None;
            }
            if next1 == Some(0x60) {
                return Some(EditResult {
                    text: text.to_string(),
                    selection: Utf16Range::new(loc + 1, 0),
                });
            }
            if prev1 == Some(0x5C) || is_alphanumeric_u16(prev1) || is_alphanumeric_u16(next1) {
                return None;
            }
            let next = utf16_replace(text, selection, "``")?;
            Some(EditResult {
                text: next,
                selection: Utf16Range::new(loc + 1, 0),
            })
        }
        '*' => {
            if next1 == Some(0x2A) && (next2 == Some(0x2A) || prev1 == Some(0x2A)) {
                let line_bounds = line_content_range(text, loc);
                let before_on_line = utf16_slice(
                    text,
                    Utf16Range::new(line_bounds.location, loc - line_bounds.location),
                );
                if before_on_line.contains("**") {
                    return Some(EditResult {
                        text: text.to_string(),
                        selection: Utf16Range::new(loc + 1, 0),
                    });
                }
            }
            if prev1 != Some(0x2A) || prev2 == Some(0x2A) || prev2 == Some(0x5C) {
                return None;
            }
            if next1 == Some(0x2A) && next2 == Some(0x2A) {
                return None;
            }
            let next = utf16_replace(text, selection, "***")?;
            Some(EditResult {
                text: next,
                selection: Utf16Range::new(loc + 1, 0),
            })
        }
        _ => None,
    }
}

pub fn handle_backspace(text: &str, selection: Utf16Range) -> Option<EditResult> {
    if selection.length != 0 {
        return None;
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let loc = selection.location;
    if loc < 1 || loc >= units.len() {
        return None;
    }

    if units[loc - 1] == 0x60 && units[loc] == 0x60 {
        let next = utf16_replace(text, Utf16Range::new(loc - 1, 2), "")?;
        return Some(EditResult {
            text: next,
            selection: Utf16Range::new(loc - 1, 0),
        });
    }

    if loc >= 2
        && loc + 2 <= units.len()
        && units[loc - 2] == 0x5B
        && units[loc - 1] == 0x5B
        && units[loc] == 0x5D
        && units[loc + 1] == 0x5D
    {
        let next = utf16_replace(text, Utf16Range::new(loc - 1, 3), "")?;
        return Some(EditResult {
            text: next,
            selection: Utf16Range::new(loc - 1, 0),
        });
    }

    if loc >= 2
        && loc + 2 <= units.len()
        && units[loc - 2] == 0x2A
        && units[loc - 1] == 0x2A
        && units[loc] == 0x2A
        && units[loc + 1] == 0x2A
    {
        let next = utf16_replace(text, Utf16Range::new(loc - 1, 3), "")?;
        return Some(EditResult {
            text: next,
            selection: Utf16Range::new(loc - 1, 0),
        });
    }

    None
}

fn is_list_line(line: &str) -> bool {
    checklist_re().is_match(line) || unordered_re().is_match(line) || ordered_re().is_match(line)
}

fn leading_outdent_length(line: &str, max_spaces: usize) -> usize {
    if line.starts_with('\t') {
        return 1;
    }
    let mut spaces = 0usize;
    for ch in line.chars() {
        if ch == ' ' && spaces < max_spaces {
            spaces += 1;
        } else {
            break;
        }
    }
    spaces
}

fn is_alphanumeric_u16(unit: Option<u16>) -> bool {
    unit.and_then(|u| char::from_u32(u as u32))
        .is_some_and(|c| c.is_alphanumeric())
}

// MARK: - UniFFI Exports

#[uniffi::export]
pub fn ke_smart_editing_handle_newline(
    text: String,
    selection: crate::domains::knowledge::editor::utf16::KeUtf16Range,
) -> Option<crate::domains::knowledge::editor::formatting::KeEditResult> {
    handle_newline(&text, selection.into()).map(Into::into)
}

#[uniffi::export]
pub fn ke_smart_editing_handle_tab(
    text: String,
    selection: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    outdent: bool,
    indent_unit: String,
) -> Option<crate::domains::knowledge::editor::formatting::KeEditResult> {
    handle_tab(&text, selection.into(), outdent, &indent_unit).map(Into::into)
}

#[uniffi::export]
pub fn ke_smart_editing_handle_typed_text(
    inserted: String,
    text: String,
    selection: crate::domains::knowledge::editor::utf16::KeUtf16Range,
) -> Option<crate::domains::knowledge::editor::formatting::KeEditResult> {
    handle_typed_text(&inserted, &text, selection.into()).map(Into::into)
}

#[uniffi::export]
pub fn ke_smart_editing_handle_backspace(
    text: String,
    selection: crate::domains::knowledge::editor::utf16::KeUtf16Range,
) -> Option<crate::domains::knowledge::editor::formatting::KeEditResult> {
    handle_backspace(&text, selection.into()).map(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_newline_continues_and_exits_lists() {
        let res = handle_newline("- [x] Done", Utf16Range::new(10, 0)).unwrap();
        assert_eq!(res.text, "- [x] Done\n- [ ] ");
        assert_eq!(res.selection, Utf16Range::new(17, 0));

        let exit = handle_newline("- [ ] ", Utf16Range::new(6, 0)).unwrap();
        assert_eq!(exit.text, "");
        assert_eq!(exit.selection, Utf16Range::new(0, 0));

        let ord = handle_newline("1. First", Utf16Range::new(8, 0)).unwrap();
        assert_eq!(ord.text, "1. First\n2. ");
    }

    #[test]
    fn smart_auto_pair_and_backspace() {
        let pair = handle_typed_text("[", "[", Utf16Range::new(1, 0)).unwrap();
        assert_eq!(pair.text, "[[]]");
        assert_eq!(pair.selection, Utf16Range::new(2, 0));

        let bs = handle_backspace("[[]]", Utf16Range::new(2, 0)).unwrap();
        assert_eq!(bs.text, "[");
        assert_eq!(bs.selection, Utf16Range::new(1, 0));
    }
}
