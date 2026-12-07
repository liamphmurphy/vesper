//! Pure Rust port of `KnowledgeMarkdownFormatting.swift`:
//! wrap/unwrap/toggle delimiters, line prefix toggling (headings/lists/blockquotes),
//! block insertion, link application, URL paste wrapping, library embed paste, and screenshot naming.

use crate::domains::knowledge::editor::smart_editing::EditResult;
use crate::domains::knowledge::editor::syntax::is_inside_code_or_frontmatter;
use crate::domains::knowledge::editor::utf16::{
    Utf16Range, ns_line_range, utf16_len, utf16_replace, utf16_slice,
};

pub fn wrap_or_toggle(text: &str, selection: Utf16Range, prefix: &str, suffix: &str) -> EditResult {
    let total = utf16_len(text);
    let loc = selection.location.min(total);
    let len = selection.length.min(total - loc);
    let range = Utf16Range::new(loc, len);
    let prefix_len = utf16_len(prefix);
    let suffix_len = utf16_len(suffix);

    // Case 1: Selection itself includes the delimiters (e.g. `**word**`).
    if len >= prefix_len + suffix_len {
        let selected = utf16_slice(text, range);
        if selected.starts_with(prefix) && selected.ends_with(suffix) {
            let inner = utf16_slice(
                selected,
                Utf16Range::new(prefix_len, len - prefix_len - suffix_len),
            )
            .to_string();
            let inner_len = utf16_len(&inner);
            let next = utf16_replace(text, range, &inner).unwrap_or_else(|| text.to_string());
            return EditResult {
                text: next,
                selection: Utf16Range::new(loc, inner_len),
            };
        }
    }

    // Case 2: Delimiters immediately surround the selection (e.g. `**|word|**`).
    if loc >= prefix_len && loc + len + suffix_len <= total {
        let before = utf16_slice(text, Utf16Range::new(loc - prefix_len, prefix_len));
        let after = utf16_slice(text, Utf16Range::new(loc + len, suffix_len));
        if before == prefix && after == suffix {
            let full_range = Utf16Range::new(loc - prefix_len, prefix_len + len + suffix_len);
            let selected = utf16_slice(text, range).to_string();
            let next =
                utf16_replace(text, full_range, &selected).unwrap_or_else(|| text.to_string());
            return EditResult {
                text: next,
                selection: Utf16Range::new(loc - prefix_len, len),
            };
        }
    }

    // Case 3: Wrap selection.
    let selected = utf16_slice(text, range);
    let replacement = format!("{prefix}{selected}{suffix}");
    let next = utf16_replace(text, range, &replacement).unwrap_or_else(|| text.to_string());
    EditResult {
        text: next,
        selection: Utf16Range::new(loc + prefix_len, len),
    }
}

pub fn toggle_line_prefix(text: &str, selection: Utf16Range, prefix: &str) -> EditResult {
    let total = utf16_len(text);
    let loc = selection.location.min(total);
    let line_range = ns_line_range(text, loc);
    let line = utf16_slice(text, line_range);

    let (next_line, delta): (String, i64) = if let Some(rest) = line.strip_prefix(prefix) {
        (rest.to_string(), -(utf16_len(prefix) as i64))
    } else if is_heading_prefix(prefix)
        && let Some(existing) = leading_heading_prefix(line)
    {
        let rest = &line[existing.len()..];
        let delta = utf16_len(prefix) as i64 - utf16_len(&existing) as i64;
        (format!("{prefix}{rest}"), delta)
    } else {
        (format!("{prefix}{line}"), utf16_len(prefix) as i64)
    };

    let next = utf16_replace(text, line_range, &next_line).unwrap_or_else(|| text.to_string());
    let next_len = utf16_len(&next);
    let adjusted_loc = ((loc as i64 + delta)
        .max(line_range.location as i64)
        .min(next_len as i64)) as usize;
    EditResult {
        text: next,
        selection: Utf16Range::new(adjusted_loc, 0),
    }
}

pub fn insert_block(text: &str, selection: Utf16Range, block: &str) -> EditResult {
    let total = utf16_len(text);
    let loc = selection
        .location
        .saturating_add(selection.length)
        .min(total);
    let next =
        utf16_replace(text, Utf16Range::new(loc, 0), block).unwrap_or_else(|| text.to_string());
    EditResult {
        text: next,
        selection: Utf16Range::new(loc + utf16_len(block), 0),
    }
}

pub fn apply_link(text: &str, selection: Utf16Range, url: &str) -> EditResult {
    let href = url.trim();
    if href.is_empty() {
        return EditResult {
            text: text.to_string(),
            selection,
        };
    }
    let total = utf16_len(text);
    let loc = selection.location.min(total);
    let len = selection.length.min(total - loc);
    let range = Utf16Range::new(loc, len);
    let label = if len > 0 {
        utf16_slice(text, range)
    } else {
        href
    };
    let label_len = utf16_len(label);
    let replacement = format!("[{label}]({href})");
    let next = utf16_replace(text, range, &replacement).unwrap_or_else(|| text.to_string());
    EditResult {
        text: next,
        selection: Utf16Range::new(loc + 1, label_len),
    }
}

pub fn pastable_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let colon = trimmed.find(':')?;
    let scheme = trimmed[..colon].to_ascii_lowercase();
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    match scheme.as_str() {
        "http" | "https" | "ftp" => {
            let after_scheme = trimmed[colon + 1..].strip_prefix("//")?;
            let host_port = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
            let host = host_port
                .rsplit('@')
                .next()
                .unwrap_or(host_port)
                .split(':')
                .next()
                .unwrap_or("");
            if host.is_empty() {
                return None;
            }
            Some(trimmed.to_string())
        }
        "mailto" => {
            let remainder = &trimmed["mailto:".len()..];
            if remainder.contains('@') && remainder.chars().count() >= 3 {
                Some(trimmed.to_string())
            } else {
                None
            }
        }
        "vesper" | "obsidian" => {
            if trimmed.chars().count() > scheme.len() + 3 {
                Some(trimmed.to_string())
            } else {
                None
            }
        }
        _ => None,
    }
}

pub fn paste_url_over_selection(
    text: &str,
    selection: Utf16Range,
    pasted_string: &str,
) -> Option<EditResult> {
    if selection.length == 0 {
        return None;
    }
    let url = pastable_url(pasted_string)?;
    let total = utf16_len(text);
    if selection.end() > total {
        return None;
    }
    if is_inside_code_or_frontmatter(selection.location, text) {
        return None;
    }
    let selected = utf16_slice(text, selection);
    let trimmed_selected = selected.trim();
    if trimmed_selected.is_empty()
        || selected.contains('\n')
        || selected.contains('\r')
        || pastable_url(trimmed_selected).is_some()
    {
        return None;
    }
    let escaped_label = selected.replace(']', "\\]");
    let replacement = format!("[{escaped_label}]({url})");
    let next = utf16_replace(text, selection, &replacement)?;
    let caret_after = selection.location + utf16_len(&replacement);
    Some(EditResult {
        text: next,
        selection: Utf16Range::new(caret_after, 0),
    })
}

pub fn paste_library_embed(
    text: &str,
    selection: Utf16Range,
    replacement: &str,
) -> Option<EditResult> {
    if selection.length != 0 {
        return None;
    }
    let total = utf16_len(text);
    if selection.location > total {
        return None;
    }
    if is_inside_code_or_frontmatter(selection.location, text) {
        return None;
    }
    let next = utf16_replace(text, selection, replacement)?;
    let caret_after = selection.location + utf16_len(replacement);
    Some(EditResult {
        text: next,
        selection: Utf16Range::new(caret_after, 0),
    })
}

pub fn screenshot_filename(
    year: i32,
    month: i32,
    day: i32,
    hour: i32,
    minute: i32,
    second: i32,
    ext: &str,
) -> String {
    let clean_ext = ext
        .trim_matches(|c| c == '.' || c == ' ')
        .to_ascii_lowercase();
    let final_ext = if clean_ext.is_empty() {
        "png"
    } else {
        clean_ext.as_str()
    };
    format!("Screenshot-{year:04}-{month:02}-{day:02}-{hour:02}{minute:02}{second:02}.{final_ext}")
}

fn is_heading_prefix(prefix: &str) -> bool {
    let Some(hashes) = prefix.strip_suffix(' ') else {
        return false;
    };
    !hashes.is_empty() && hashes.len() <= 6 && hashes.bytes().all(|b| b == b'#')
}

fn leading_heading_prefix(line: &str) -> Option<String> {
    let mut count = 0usize;
    for ch in line.chars() {
        if ch == '#' {
            count += 1;
        } else if ch == ' ' && (1..=6).contains(&count) {
            return Some(format!("{} ", "#".repeat(count)));
        } else {
            return None;
        }
    }
    None
}

// MARK: - UniFFI Exports

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KeEditResult {
    pub text: String,
    pub selection: crate::domains::knowledge::editor::utf16::KeUtf16Range,
}

impl From<EditResult> for KeEditResult {
    fn from(r: EditResult) -> Self {
        Self {
            text: r.text,
            selection: r.selection.into(),
        }
    }
}

#[uniffi::export]
pub fn ke_formatting_wrap_or_toggle(
    text: String,
    selection: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    prefix: String,
    suffix: String,
) -> KeEditResult {
    wrap_or_toggle(&text, selection.into(), &prefix, &suffix).into()
}

#[uniffi::export]
pub fn ke_formatting_toggle_line_prefix(
    text: String,
    selection: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    prefix: String,
) -> KeEditResult {
    toggle_line_prefix(&text, selection.into(), &prefix).into()
}

#[uniffi::export]
pub fn ke_formatting_insert_block(
    text: String,
    selection: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    block: String,
) -> KeEditResult {
    insert_block(&text, selection.into(), &block).into()
}

#[uniffi::export]
pub fn ke_formatting_apply_link(
    text: String,
    selection: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    url: String,
) -> KeEditResult {
    apply_link(&text, selection.into(), &url).into()
}

#[uniffi::export]
pub fn ke_formatting_pastable_url(raw: String) -> Option<String> {
    pastable_url(&raw)
}

#[uniffi::export]
pub fn ke_formatting_paste_url_over_selection(
    text: String,
    selection: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    pasted_string: String,
) -> Option<KeEditResult> {
    paste_url_over_selection(&text, selection.into(), &pasted_string).map(KeEditResult::from)
}

#[uniffi::export]
pub fn ke_formatting_paste_library_embed(
    text: String,
    selection: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    replacement: String,
) -> Option<KeEditResult> {
    paste_library_embed(&text, selection.into(), &replacement).map(KeEditResult::from)
}

#[allow(clippy::too_many_arguments)]
#[uniffi::export]
pub fn ke_formatting_screenshot_filename(
    year: i32,
    month: i32,
    day: i32,
    hour: i32,
    minute: i32,
    second: i32,
    ext: String,
) -> String {
    screenshot_filename(year, month, day, hour, minute, second, &ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_toggle_and_headings() {
        let wrapped = wrap_or_toggle("hello world", Utf16Range::new(6, 5), "**", "**");
        assert_eq!(wrapped.text, "hello **world**");
        assert_eq!(wrapped.selection, Utf16Range::new(8, 5));

        let unwrapped = wrap_or_toggle(&wrapped.text, wrapped.selection, "**", "**");
        assert_eq!(unwrapped.text, "hello world");
        assert_eq!(unwrapped.selection, Utf16Range::new(6, 5));

        let h1 = toggle_line_prefix("Intro\nBody", Utf16Range::new(2, 0), "# ");
        assert_eq!(h1.text, "# Intro\nBody");
        assert_eq!(h1.selection, Utf16Range::new(4, 0));

        let h2 = toggle_line_prefix(&h1.text, h1.selection, "## ");
        assert_eq!(h2.text, "## Intro\nBody");
        assert_eq!(h2.selection, Utf16Range::new(5, 0));
    }

    #[test]
    fn paste_url_over_selection_and_emoji() {
        let res =
            paste_url_over_selection("🎲 docs here", Utf16Range::new(3, 4), "https://example.com")
                .unwrap();
        assert_eq!(res.text, "🎲 [docs](https://example.com) here");
        assert_eq!(res.selection, Utf16Range::new(30, 0));
    }

    #[test]
    fn screenshot_filename_formats_cleanly() {
        assert_eq!(
            screenshot_filename(2026, 11, 26, 6, 25, 0, ".PNG"),
            "Screenshot-2026-11-26-062500.png"
        );
    }
}
