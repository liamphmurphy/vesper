//! UTF-16 offset, range, line-splitting, and search helpers matching Foundation's `NSString` / `NSRange`.

use serde::{Deserialize, Serialize};

/// UTF-16 code-unit range matching Foundation's `NSRange`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Utf16Range {
    pub location: usize,
    pub length: usize,
}

/// UniFFI-exported UTF-16 range (`NSRange` equivalent).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, uniffi::Record)]
pub struct KeUtf16Range {
    pub location: i64,
    pub length: i64,
}

impl From<Utf16Range> for KeUtf16Range {
    fn from(r: Utf16Range) -> Self {
        Self {
            location: r.location as i64,
            length: r.length as i64,
        }
    }
}

impl From<KeUtf16Range> for Utf16Range {
    fn from(r: KeUtf16Range) -> Self {
        Self {
            location: r.location.max(0) as usize,
            length: r.length.max(0) as usize,
        }
    }
}

impl Utf16Range {
    pub const fn new(location: usize, length: usize) -> Self {
        Self { location, length }
    }

    pub const fn end(self) -> usize {
        self.location + self.length
    }

    pub const fn overlaps(self, other: Self) -> bool {
        let start = if self.location > other.location {
            self.location
        } else {
            other.location
        };
        let end = if self.end() < other.end() {
            self.end()
        } else {
            other.end()
        };
        end > start
    }
}

/// Returns the number of UTF-16 code units in `s` (`(s as NSString).length`).
pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Converts a UTF-8 byte index in `s` to a UTF-16 code-unit offset.
pub fn byte_to_utf16(s: &str, byte_idx: usize) -> usize {
    let clamped = byte_idx.min(s.len());
    // Ensure we don't slice mid-character if a caller passes a non-boundary index.
    let mut end = clamped;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].encode_utf16().count()
}

/// Converts a UTF-16 code-unit offset in `s` to a UTF-8 byte index.
/// If `utf16_off` lands inside a surrogate pair, snaps to the start of that character.
/// If `utf16_off >= utf16_len(s)`, returns `s.len()`.
pub fn utf16_to_byte(s: &str, utf16_off: usize) -> usize {
    let mut acc = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        let w = ch.len_utf16();
        if acc + w > utf16_off {
            return byte_idx;
        }
        acc += w;
        if acc == utf16_off {
            return byte_idx + ch.len_utf8();
        }
    }
    s.len()
}

/// Slices `s` by a UTF-16 `range`, clamping bounds safely.
pub fn utf16_slice(s: &str, range: Utf16Range) -> &str {
    let total = utf16_len(s);
    let start_u16 = range.location.min(total);
    let end_u16 = (range.location.saturating_add(range.length)).min(total);
    let start_b = utf16_to_byte(s, start_u16);
    let end_b = utf16_to_byte(s, end_u16);
    if start_b <= end_b {
        &s[start_b..end_b]
    } else {
        ""
    }
}

/// Slices `s` from UTF-16 `start` to UTF-16 `end`, clamping safely.
pub fn utf16_substring(s: &str, start: usize, end: usize) -> &str {
    let total = utf16_len(s);
    let clamped_start = start.min(total);
    let clamped_end = end.min(total).max(clamped_start);
    utf16_slice(
        s,
        Utf16Range::new(clamped_start, clamped_end - clamped_start),
    )
}

/// Replaces UTF-16 `range` in `s` with `replacement`. Returns `None` if out of bounds.
pub fn utf16_replace(s: &str, range: Utf16Range, replacement: &str) -> Option<String> {
    let total = utf16_len(s);
    let end_u16 = range.location.checked_add(range.length)?;
    if end_u16 > total {
        return None;
    }
    let start_b = utf16_to_byte(s, range.location);
    let end_b = utf16_to_byte(s, end_u16);
    let mut out = String::with_capacity(s.len() - (end_b - start_b) + replacement.len());
    out.push_str(&s[..start_b]);
    out.push_str(replacement);
    out.push_str(&s[end_b..]);
    Some(out)
}

/// Converts a UTF-16 range in `s` to a UTF-8 byte `(start, end)` range.
pub fn utf16_range_to_byte_range(s: &str, range: Utf16Range) -> (usize, usize) {
    let total = utf16_len(s);
    let start_u16 = range.location.min(total);
    let end_u16 = range.location.saturating_add(range.length).min(total);
    (utf16_to_byte(s, start_u16), utf16_to_byte(s, end_u16))
}

/// One line slice with exact UTF-16 and UTF-8 offsets, matching `KnowledgeMarkdownSyntax.splitLines`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineSlice {
    pub text: String,
    pub utf16_offset: usize,
    pub content_utf16_len: usize,
    pub total_utf16_len: usize,
    pub byte_offset: usize,
    pub content_byte_len: usize,
    pub total_byte_len: usize,
}

/// Splits `markdown` into lines matching `KnowledgeMarkdownSyntax.splitLines`.
/// An empty string returns a single empty `LineSlice`.
pub fn split_lines(markdown: &str) -> Vec<LineSlice> {
    if markdown.is_empty() {
        return vec![LineSlice {
            text: String::new(),
            utf16_offset: 0,
            content_utf16_len: 0,
            total_utf16_len: 0,
            byte_offset: 0,
            content_byte_len: 0,
            total_byte_len: 0,
        }];
    }

    let bytes = markdown.as_bytes();
    let total_bytes = bytes.len();
    let mut lines = Vec::new();
    let mut byte_pos = 0usize;
    let mut utf16_pos = 0usize;

    while byte_pos < total_bytes {
        let mut end = byte_pos;
        while end < total_bytes && bytes[end] != b'\n' {
            end += 1;
        }
        let has_lf = end < total_bytes && bytes[end] == b'\n';
        let has_cr = end > byte_pos && bytes[end - 1] == b'\r';
        let content_end = if has_cr { end - 1 } else { end };
        let line_end = if has_lf { end + 1 } else { end };

        let content = &markdown[byte_pos..content_end];
        let content_u16 = utf16_len(content);
        let ending_u16 = (if has_cr { 1 } else { 0 }) + (if has_lf { 1 } else { 0 });
        let total_u16 = content_u16 + ending_u16;

        lines.push(LineSlice {
            text: content.to_string(),
            utf16_offset: utf16_pos,
            content_utf16_len: content_u16,
            total_utf16_len: total_u16,
            byte_offset: byte_pos,
            content_byte_len: content_end - byte_pos,
            total_byte_len: line_end - byte_pos,
        });

        byte_pos = line_end;
        utf16_pos += total_u16;
    }

    lines
}

/// Returns the UTF-16 range of the line content (excluding `\r\n` / `\n`) containing `utf16_offset`.
pub fn line_content_range(text: &str, utf16_offset: usize) -> Utf16Range {
    let units: Vec<u16> = text.encode_utf16().collect();
    let len = units.len();
    let clamped = utf16_offset.min(len);
    let mut start = clamped;
    while start > 0 && units[start - 1] != 0x0A {
        start -= 1;
    }
    let mut end = clamped;
    while end < len && units[end] != 0x0A && units[end] != 0x0D {
        end += 1;
    }
    Utf16Range::new(start, end - start)
}

/// Returns the UTF-16 range of the line (including trailing `\n` / `\r\n`) containing `utf16_offset`,
/// matching Foundation's `NSString.lineRange(for: NSRange(location: loc, length: 0))`.
pub fn ns_line_range(text: &str, utf16_offset: usize) -> Utf16Range {
    let units: Vec<u16> = text.encode_utf16().collect();
    let len = units.len();
    let clamped = utf16_offset.min(len);
    let mut start = clamped;
    while start > 0 && units[start - 1] != 0x0A {
        start -= 1;
    }
    let mut end = clamped;
    while end < len {
        let ch = units[end];
        end += 1;
        if ch == 0x0A {
            break;
        }
    }
    Utf16Range::new(start, end - start)
}

/// Strips common combining diacritics / maps accented Latin characters to base lowercase for
/// diacritic-insensitive matching when `case_sensitive == false`.
fn fold_char(ch: char, case_sensitive: bool) -> Vec<char> {
    if case_sensitive {
        return vec![ch];
    }
    let lower: Vec<char> = ch.to_lowercase().collect();
    let mut out = Vec::with_capacity(lower.len());
    for c in lower {
        // Strip Unicode combining marks (U+0300..=U+036F).
        if ('\u{0300}'..='\u{036F}').contains(&c) {
            continue;
        }
        let base = match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            'ý' | 'ÿ' => 'y',
            _ => c,
        };
        out.push(base);
    }
    out
}

/// Finds all non-overlapping occurrences of `query` in `text`, returning exact UTF-16 ranges.
pub fn find_ranges_utf16(query: &str, text: &str, case_sensitive: bool) -> Vec<Utf16Range> {
    if query.is_empty() || text.is_empty() {
        return Vec::new();
    }

    if case_sensitive {
        let mut out = Vec::new();
        let mut search_from = 0usize;
        while search_from < text.len() {
            if let Some(rel) = text[search_from..].find(query) {
                let byte_start = search_from + rel;
                let byte_end = byte_start + query.len();
                let u16_start = byte_to_utf16(text, byte_start);
                let u16_len = utf16_len(&text[byte_start..byte_end]);
                out.push(Utf16Range::new(u16_start, u16_len));
                search_from = byte_end;
            } else {
                break;
            }
        }
        return out;
    }

    // Build folded char arrays with UTF-16 start/end mapping back to `text`.
    let q_folded: Vec<char> = query.chars().flat_map(|c| fold_char(c, false)).collect();
    if q_folded.is_empty() {
        return Vec::new();
    }

    let mut t_folded: Vec<char> = Vec::new();
    let mut t_u16_starts: Vec<usize> = Vec::new();
    let mut t_u16_ends: Vec<usize> = Vec::new();

    let mut u16_pos = 0usize;
    for ch in text.chars() {
        let w = ch.len_utf16();
        let folded = fold_char(ch, false);
        if folded.is_empty() {
            // Combining mark attached to previous folded char: extend its end.
            if let Some(last_end) = t_u16_ends.last_mut() {
                *last_end = u16_pos + w;
            }
        } else {
            for fc in folded {
                t_folded.push(fc);
                t_u16_starts.push(u16_pos);
                t_u16_ends.push(u16_pos + w);
            }
        }
        u16_pos += w;
    }

    let mut out = Vec::new();
    let q_len = q_folded.len();
    let mut i = 0usize;
    while i + q_len <= t_folded.len() {
        if t_folded[i..i + q_len] == q_folded[..] {
            let start = t_u16_starts[i];
            let end = t_u16_ends[i + q_len - 1];
            out.push(Utf16Range::new(start, end - start));
            i += q_len;
        } else {
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_emoji_roundtrip() {
        let s = "🎲 Café 🧪";
        // '🎲' = 2, ' ' = 1, 'C' = 1, 'a' = 1, 'f' = 1, 'é' = 1, ' ' = 1, '🧪' = 2 => 10
        assert_eq!(utf16_len(s), 10);
        assert_eq!(utf16_slice(s, Utf16Range::new(3, 4)), "Café");
        assert_eq!(
            utf16_replace(s, Utf16Range::new(3, 4), "Tea").as_deref(),
            Some("🎲 Tea 🧪")
        );
    }

    #[test]
    fn find_ranges_case_and_diacritic_insensitive() {
        let text = "🎲 Café and cafe";
        let ranges = find_ranges_utf16("cafe", text, false);
        assert_eq!(ranges, vec![Utf16Range::new(3, 4), Utf16Range::new(12, 4)]);
        let cs = find_ranges_utf16("cafe", text, true);
        assert_eq!(cs, vec![Utf16Range::new(12, 4)]);
    }
}
