//! Find-in-page query normalization, UTF-16 selection extraction, and wrapping search (`FindLogic.swift`).

const MAX_SELECTION_LENGTH: usize = 200;

/// Extracts the first non-empty trimmed line from a selection, capped to 200 characters.
#[uniffi::export]
pub fn sh_nav_find_normalize_selection(raw: Option<String>) -> Option<String> {
    let raw = raw?;
    for line in raw.split(['\n', '\r', '\u{0085}', '\u{2028}', '\u{2029}']) {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            let capped: String = trimmed.chars().take(MAX_SELECTION_LENGTH).collect();
            return Some(capped);
        }
    }
    None
}

/// Whether `query` is non-empty and should trigger a search.
#[uniffi::export]
pub fn sh_nav_find_should_search(query: String) -> bool {
    !query.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_selection() {
        assert_eq!(sh_nav_find_normalize_selection(None), None);
        assert_eq!(
            sh_nav_find_normalize_selection(Some("   \n  \t  ".into())),
            None
        );
        assert_eq!(
            sh_nav_find_normalize_selection(Some("\n  hello world  \nsecond".into())),
            Some("hello world".into())
        );
    }
}
