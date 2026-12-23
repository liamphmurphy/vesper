//! Callout headers, blockquote prefix stripping, and GFM checklist task-line parsing
//! (`ChatCalloutBlock` and `ChatChecklistBlock` in `ChatCalloutAndChecklistLogic.swift`).

use super::fence::trim_whitespaces;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbCalloutKind {
    Note,
    Tip,
    Warning,
    Caveat,
    Conflict,
}

impl RbCalloutKind {
    fn from_raw_type(raw_type: &str) -> Self {
        match raw_type.to_lowercase().as_str() {
            "note" | "info" => Self::Note,
            "tip" | "hint" | "important" => Self::Tip,
            "warning" | "caution" | "attention" => Self::Warning,
            "caveat" => Self::Caveat,
            "conflict" | "contradiction" | "danger" => Self::Conflict,
            _ => Self::Note,
        }
    }

    /// The title a callout shows when its header line names none.
    pub fn default_title(self) -> &'static str {
        match self {
            Self::Note => "Note",
            Self::Tip => "Tip",
            Self::Warning => "Warning",
            Self::Caveat => "Caveat",
            Self::Conflict => "Conflict",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbCalloutHeader {
    pub kind: RbCalloutKind,
    pub raw_type: String,
    pub title: String,
    pub collapsible: bool,
    pub default_collapsed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbChecklistTaskLine {
    pub indent_level: u32,
    pub checked: bool,
    pub text: String,
}

/// Strips a leading `>` (with up to 3 leading spaces and an optional single space after `>`)
/// from a blockquote line.
#[uniffi::export]
pub fn rb_strip_blockquote_prefix(line: String) -> Option<String> {
    strip_blockquote_prefix_ref(&line).map(str::to_string)
}

fn strip_blockquote_prefix_ref(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i] == b' ' && i < 3 {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'>' {
        return None;
    }
    i += 1;
    if i < bytes.len() && bytes[i] == b' ' {
        i += 1;
    }
    Some(&line[i..])
}

/// Parses a callout header line such as `> [!warning]- Careful here`.
/// Returns `None` for ordinary blockquotes.
#[uniffi::export]
pub fn parse_rb_callout_header(line: String) -> Option<RbCalloutHeader> {
    let stripped = strip_blockquote_prefix_ref(&line)?;
    let trimmed = trim_whitespaces(stripped);
    let after_open = trimmed.strip_prefix("[!")?;
    let (raw_type_slice, mut rest) = after_open.split_once(']')?;
    let raw_type = trim_whitespaces(raw_type_slice);
    if raw_type.is_empty()
        || !raw_type
            .chars()
            .all(|c| c.is_alphabetic() || c.is_numeric() || c == '-' || c == '_')
    {
        return None;
    }

    let mut collapsible = false;
    let mut default_collapsed = false;
    if let Some(after_sign) = rest.strip_prefix('-') {
        collapsible = true;
        default_collapsed = true;
        rest = after_sign;
    } else if let Some(after_sign) = rest.strip_prefix('+') {
        collapsible = true;
        default_collapsed = false;
        rest = after_sign;
    }

    let custom_title = trim_whitespaces(rest);
    let kind = RbCalloutKind::from_raw_type(raw_type);
    let title = if custom_title.is_empty() {
        kind.default_title().to_string()
    } else {
        custom_title.to_string()
    };

    Some(RbCalloutHeader {
        kind,
        raw_type: raw_type.to_lowercase(),
        title,
        collapsible,
        default_collapsed,
    })
}

/// Matches a GFM task-list line such as `- [ ] Do thing`, `  * [x] Done`, `1. [ ] Step`.
#[uniffi::export]
pub fn parse_rb_checklist_task_line(line: String) -> Option<RbChecklistTaskLine> {
    let mut spaces: usize = 0;
    let mut rest = line.as_str();
    while let Some(ch) = rest.chars().next() {
        if ch == ' ' {
            spaces += 1;
            rest = &rest[1..];
        } else if ch == '\t' {
            spaces += 2;
            rest = &rest[1..];
        } else {
            break;
        }
    }

    let first = rest.chars().next()?;
    if matches!(first, '-' | '*' | '+') {
        rest = &rest[1..];
    } else if first.is_numeric() {
        let mut chars = rest.char_indices();
        let mut after_digits = rest.len();
        for (idx, ch) in chars.by_ref() {
            if !ch.is_numeric() {
                after_digits = idx;
                break;
            }
        }
        rest = rest[after_digits..].strip_prefix('.')?;
    } else {
        return None;
    }

    // At least one space or tab after bullet or number.
    let before_space_len = rest.len();
    rest = rest.trim_start_matches([' ', '\t']);
    if rest.len() == before_space_len {
        return None;
    }

    // Must have `[ ]`, `[x]`, or `[X]` followed by space or tab.
    let (checked, after_box) = if let Some(r) = rest.strip_prefix("[ ]") {
        (false, r)
    } else {
        let r = rest
            .strip_prefix("[x]")
            .or_else(|| rest.strip_prefix("[X]"))?;
        (true, r)
    };

    if !after_box.starts_with([' ', '\t']) {
        return None;
    }

    let text = trim_whitespaces(after_box);
    if text.is_empty() {
        return None;
    }

    Some(RbChecklistTaskLine {
        indent_level: (spaces / 2).min(4) as u32,
        checked,
        text: text.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_blockquote_prefix() {
        assert_eq!(
            rb_strip_blockquote_prefix("> hello".into()).as_deref(),
            Some("hello")
        );
        assert_eq!(
            rb_strip_blockquote_prefix("   >  two".into()).as_deref(),
            Some(" two")
        );
        assert_eq!(
            rb_strip_blockquote_prefix(">no space".into()).as_deref(),
            Some("no space")
        );
        assert_eq!(rb_strip_blockquote_prefix("    > four spaces".into()), None);
        assert_eq!(rb_strip_blockquote_prefix("plain".into()), None);
    }

    #[test]
    fn parses_callout_headers_and_aliases() {
        let h = parse_rb_callout_header("> [!warning]- Careful here".into()).unwrap();
        assert_eq!(
            h,
            RbCalloutHeader {
                kind: RbCalloutKind::Warning,
                raw_type: "warning".into(),
                title: "Careful here".into(),
                collapsible: true,
                default_collapsed: true,
            }
        );

        let tip = parse_rb_callout_header("> [!IMPORTANT]+".into()).unwrap();
        assert_eq!(tip.kind, RbCalloutKind::Tip);
        assert_eq!(tip.raw_type, "important");
        assert_eq!(tip.title, "Tip");
        assert!(tip.collapsible);
        assert!(!tip.default_collapsed);

        let unknown = parse_rb_callout_header("> [!mystery] Unknown Type".into()).unwrap();
        assert_eq!(unknown.kind, RbCalloutKind::Note);
        assert_eq!(unknown.raw_type, "mystery");
        assert_eq!(unknown.title, "Unknown Type");

        assert!(parse_rb_callout_header("> Ordinary blockquote".into()).is_none());
        assert!(parse_rb_callout_header("> [!bad type] nope".into()).is_none());
        assert!(parse_rb_callout_header("> [!] empty".into()).is_none());
    }

    #[test]
    fn parses_checklist_task_lines() {
        assert_eq!(
            parse_rb_checklist_task_line("- [ ] First item".into()),
            Some(RbChecklistTaskLine {
                indent_level: 0,
                checked: false,
                text: "First item".into(),
            })
        );
        assert_eq!(
            parse_rb_checklist_task_line("  * [x] Second".into()),
            Some(RbChecklistTaskLine {
                indent_level: 1,
                checked: true,
                text: "Second".into(),
            })
        );
        assert_eq!(
            parse_rb_checklist_task_line("12. [X]\tFourth".into()),
            Some(RbChecklistTaskLine {
                indent_level: 0,
                checked: true,
                text: "Fourth".into(),
            })
        );
        assert_eq!(
            parse_rb_checklist_task_line("\t\t\t\t\t+ [ ] Deep".into())
                .unwrap()
                .indent_level,
            4
        );

        assert!(parse_rb_checklist_task_line("- [ ]   ".into()).is_none());
        assert!(parse_rb_checklist_task_line("- [?] Invalid".into()).is_none());
        assert!(parse_rb_checklist_task_line("-[ ] No space".into()).is_none());
        assert!(parse_rb_checklist_task_line("- [ ]No space after".into()).is_none());
        assert!(parse_rb_checklist_task_line("1 [ ] No dot".into()).is_none());
    }
}
