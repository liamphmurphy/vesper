//! Shared pure string and path helpers for `domains/personal/agents`.

/// Percent-encodes a single URL path segment using RFC 3986 unreserved characters
/// (`A-Z a-z 0-9 - . _ ~`), matching Swift `APIPath.escape`.
pub(crate) fn percent_encode_path_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Capitalizes the first character of each alphanumeric word and lowercases
/// subsequent characters in the word, matching Swift's `String.capitalized` for
/// standard status/kind identifiers.
pub(crate) fn capitalize_words(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_word = false;
    for ch in raw.chars() {
        if ch.is_alphanumeric() {
            if !in_word {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                in_word = true;
            } else {
                for low in ch.to_lowercase() {
                    out.push(low);
                }
            }
        } else {
            out.push(ch);
            in_word = false;
        }
    }
    out
}

/// Trims leading/trailing whitespace and returns `None` if empty.
pub(crate) fn non_empty_trimmed(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_path_segments() {
        assert_eq!(percent_encode_path_segment("abc-123_4.5~"), "abc-123_4.5~");
        assert_eq!(percent_encode_path_segment("prov/1"), "prov%2F1");
        assert_eq!(percent_encode_path_segment("a b"), "a%20b");
    }

    #[test]
    fn capitalizes_words() {
        assert_eq!(capitalize_words("custom check"), "Custom Check");
        assert_eq!(capitalize_words("FOO BAR"), "Foo Bar");
        assert_eq!(capitalize_words(""), "");
    }
}
