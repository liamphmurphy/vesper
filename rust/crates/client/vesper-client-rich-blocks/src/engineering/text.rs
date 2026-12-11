//! Text plumbing the engineering parsers share (Swift's `EngText`). Raw-text modes read pasted
//! terminal output, so lines arrive with CRLF endings, tabs and fences of their own.
//!
//! Swift trims two different sets: `.whitespaces` (spaces and tabs, no line breaks) and
//! `.whitespacesAndNewlines` (Unicode White_Space, which is what `char::is_whitespace` tests).

/// Counts, line counts and line numbers a block gives are clamped here: far above any real value,
/// yet low enough that the shells can sum them or add a line count without overflowing.
pub const COUNT_LIMIT: i64 = 1_000_000_000;

/// Durations above this (about 31 years) are dropped: a bigger one is a mistake.
pub const DURATION_LIMIT_MS: f64 = 1e12;

/// The text's lines, CRLF folded to LF; a trailing newline leaves an empty last line.
pub fn lines(text: &str) -> Vec<String> {
    text.replace("\r\n", "\n")
        .split('\n')
        .map(str::to_string)
        .collect()
}

/// Leading whitespace width, a tab counting as four columns.
pub fn indent(line: &str) -> usize {
    let mut width = 0;
    for ch in line.chars() {
        match ch {
            ' ' => width += 1,
            '\t' => width += 4,
            _ => break,
        }
    }
    width
}

pub fn is_blank(line: &str) -> bool {
    line.chars().all(char::is_whitespace)
}

/// Swift's `CharacterSet.whitespaces`: Unicode Zs and the tab, but no line breaks.
pub fn is_horizontal_space(c: char) -> bool {
    c.is_whitespace()
        && !matches!(
            c,
            '\n' | '\u{0B}' | '\u{0C}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'
        )
}

/// Swift's `CharacterSet.newlines`.
pub fn is_newline(c: char) -> bool {
    matches!(
        c,
        '\n' | '\u{0B}' | '\u{0C}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// Trimmed of spaces and tabs (Swift's `.whitespaces`), keeping line breaks.
pub fn trimmed(s: &str) -> String {
    s.trim_matches(is_horizontal_space).to_string()
}

/// Trimmed of all whitespace, line breaks included (Swift's `.whitespacesAndNewlines`).
pub fn trimmed_all(s: &str) -> &str {
    s.trim_matches(char::is_whitespace)
}

pub fn clamped(n: i64) -> i64 {
    n.clamp(0, COUNT_LIMIT)
}

/// Digits read from text as a clamped count; None when they don't fit an i64 at all.
pub fn clamped_count(digits: &str) -> Option<i64> {
    swift_int(digits).map(clamped)
}

/// The duration when it's finite and below `DURATION_LIMIT_MS`, else None.
pub fn duration(ms: Option<f64>) -> Option<f64> {
    ms.filter(|ms| ms.is_finite() && *ms <= DURATION_LIMIT_MS)
}

/// Swift's `Int(String)`: an optional sign and ASCII digits, nothing else; None on overflow.
pub fn swift_int(s: &str) -> Option<i64> {
    s.parse().ok()
}

/// Swift's `Double(String)`: decimal or exponent forms, `inf`, `infinity` and `nan`.
pub fn swift_double(s: &str) -> Option<f64> {
    s.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_fold_crlf_and_keep_the_empty_tail() {
        assert_eq!(lines("a\r\nb\n"), vec!["a", "b", ""]);
        assert_eq!(lines(""), vec![""]);
    }

    #[test]
    fn trims_only_what_swift_trims() {
        assert_eq!(trimmed(" \ta\n\u{a0}"), "a\n");
        assert_eq!(trimmed_all(" \ta\n\u{a0}"), "a");
        assert_eq!(indent("\t  x"), 6);
        assert!(is_blank(" \t "));
    }

    #[test]
    fn numbers_read_like_swift() {
        assert_eq!(swift_int("+5"), Some(5));
        assert_eq!(swift_int(" 5"), None);
        assert_eq!(swift_int("9223372036854775808"), None);
        assert_eq!(clamped_count("9223372036854775807"), Some(COUNT_LIMIT));
        assert!(swift_double("inf").unwrap().is_infinite());
        assert_eq!(duration(Some(f64::NAN)), None);
        assert_eq!(duration(Some(1e12)), Some(1e12));
    }
}
