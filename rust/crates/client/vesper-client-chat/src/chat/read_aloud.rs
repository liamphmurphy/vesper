//! On-demand message Read Aloud playback rate steps and single-line snippet cleaning
//! (`ChatReadAloudLogic.swift`).

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatPlaybackRate {
    X1,
    X125,
    X15,
    X2,
}

#[uniffi::export]
pub fn cc_chat_playback_rate_label(rate: CcChatPlaybackRate) -> String {
    match rate {
        CcChatPlaybackRate::X1 => "1×",
        CcChatPlaybackRate::X125 => "1.25×",
        CcChatPlaybackRate::X15 => "1.5×",
        CcChatPlaybackRate::X2 => "2×",
    }
    .to_string()
}

#[uniffi::export]
pub fn cc_chat_playback_rate_next(rate: CcChatPlaybackRate) -> CcChatPlaybackRate {
    match rate {
        CcChatPlaybackRate::X1 => CcChatPlaybackRate::X125,
        CcChatPlaybackRate::X125 => CcChatPlaybackRate::X15,
        CcChatPlaybackRate::X15 => CcChatPlaybackRate::X2,
        CcChatPlaybackRate::X2 => CcChatPlaybackRate::X1,
    }
}

/// Builds a clean single-line snippet for the floating Read Aloud mini playback bar.
/// If `plain_text` has already been stripped (or raw markdown is passed), collapses whitespace,
/// strips inline markdown syntax (`**`, `*`, `` ` ``, `[label](url)`, headings), and truncates
/// to `max_length` characters with a trailing ellipsis.
#[uniffi::export]
pub fn cc_chat_read_aloud_snippet(markdown: String, max_length: i64) -> String {
    let max_len = max_length.max(1) as usize;
    let stripped = strip_inline_markdown(&markdown);
    let plain = stripped
        .replace("\r\n", " ")
        .replace('\n', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if plain.is_empty() {
        return "Message".to_string();
    }
    let char_count = plain.chars().count();
    if char_count <= max_len {
        return plain;
    }
    let take_n = max_len.saturating_sub(1);
    let prefix: String = plain.chars().take(take_n).collect();
    format!("{}\u{2026}", prefix.trim_end())
}

fn strip_inline_markdown(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for (idx, line) in input.lines().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let mut s = line.trim_start();
        // Strip leading heading markers (# ... )
        let hashes = s.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && s[hashes..].starts_with(' ') {
            s = s[hashes + 1..].trim_start();
        }
        out.push_str(&strip_inline_spans(s));
    }
    out
}

fn strip_inline_spans(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let len = chars.len();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < len {
        // Image ![alt](url) or Link [label](url)
        if (chars[i] == '!' && i + 1 < len && chars[i + 1] == '[') || chars[i] == '[' {
            let start_bracket = if chars[i] == '!' { i + 1 } else { i };
            if let Some(close_bracket) = (start_bracket + 1..len).find(|&j| chars[j] == ']')
                && close_bracket + 1 < len
                && chars[close_bracket + 1] == '('
                && let Some(close_paren) = (close_bracket + 2..len).find(|&j| chars[j] == ')')
            {
                for &c in &chars[start_bracket + 1..close_bracket] {
                    out.push(c);
                }
                i = close_paren + 1;
                continue;
            }
        }
        // Inline code `code`
        if chars[i] == '`' {
            let tick_count = chars[i..].iter().take_while(|&&c| c == '`').count();
            let mut j = i + tick_count;
            let mut found = None;
            while j + tick_count <= len {
                if chars[j..j + tick_count].iter().all(|&c| c == '`') {
                    found = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(end) = found {
                for &c in &chars[i + tick_count..end] {
                    out.push(c);
                }
                i = end + tick_count;
                continue;
            }
        }
        // Bold/italic/strikethrough delimiters (** / __ / ~~ / * / _)
        if matches!(chars[i], '*' | '_' | '~') {
            let ch = chars[i];
            if i + 1 < len && chars[i + 1] == ch {
                i += 2;
                continue;
            }
            if ch == '*' || ch == '_' {
                // Skip emphasis delimiter if adjacent to word char
                let prev_ws = i == 0 || chars[i - 1].is_whitespace();
                let next_ws = i + 1 >= len || chars[i + 1].is_whitespace();
                if prev_ws != next_ws {
                    i += 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_rate_cycles_and_labels() {
        assert_eq!(
            cc_chat_playback_rate_next(CcChatPlaybackRate::X1),
            CcChatPlaybackRate::X125
        );
        assert_eq!(
            cc_chat_playback_rate_next(CcChatPlaybackRate::X125),
            CcChatPlaybackRate::X15
        );
        assert_eq!(
            cc_chat_playback_rate_next(CcChatPlaybackRate::X15),
            CcChatPlaybackRate::X2
        );
        assert_eq!(
            cc_chat_playback_rate_next(CcChatPlaybackRate::X2),
            CcChatPlaybackRate::X1
        );
        assert_eq!(
            cc_chat_playback_rate_label(CcChatPlaybackRate::X125),
            "1.25×"
        );
    }

    #[test]
    fn snippet_strips_markdown_and_truncates() {
        let md = "### Heading\n\nHere is a **bold** summary with [a link](https://example.com) and `code`.";
        let s = cc_chat_read_aloud_snippet(md.into(), 40);
        assert!(!s.contains("**"));
        assert!(!s.contains("https://"));
        assert!(s.chars().count() <= 40);
        assert!(s.ends_with('\u{2026}'));
        assert_eq!(cc_chat_read_aloud_snippet("   ".into(), 72), "Message");
    }
}
