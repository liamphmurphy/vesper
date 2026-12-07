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

/// Extracts and normalizes text from a UTF-16 `(location, length)` range inside `full_text`.
#[uniffi::export]
pub fn sh_nav_find_extract_selected_text(
    full_text: String,
    utf16_location: i64,
    utf16_length: i64,
) -> Option<String> {
    if utf16_location < 0 || utf16_length <= 0 {
        return None;
    }
    let start_u16 = utf16_location as usize;
    let end_u16 = start_u16.checked_add(utf16_length as usize)?;

    let mut cur_u16 = 0usize;
    let mut start_byte: Option<usize> = None;
    let mut end_byte: Option<usize> = None;

    for (byte_idx, ch) in full_text.char_indices() {
        if cur_u16 == start_u16 {
            start_byte = Some(byte_idx);
        }
        if cur_u16 == end_u16 {
            end_byte = Some(byte_idx);
            break;
        }
        cur_u16 += ch.len_utf16();
    }
    if cur_u16 == end_u16 && end_byte.is_none() {
        end_byte = Some(full_text.len());
    }

    let (sb, eb) = (start_byte?, end_byte?);
    if sb > eb || eb > full_text.len() {
        return None;
    }
    sh_nav_find_normalize_selection(Some(full_text[sb..eb].to_string()))
}

/// Whether `query` is non-empty and should trigger a search.
#[uniffi::export]
pub fn sh_nav_find_should_search(query: String) -> bool {
    !query.is_empty()
}

/// Returns `"No matches"` when a non-empty search returned no hit, else `None`.
#[uniffi::export]
pub fn sh_nav_find_status_text(
    query: String,
    has_result: bool,
    match_found: bool,
) -> Option<String> {
    if !query.is_empty() && has_result && !match_found {
        Some("No matches".to_string())
    } else {
        None
    }
}

fn fold_diacritic(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'è' | 'é' | 'ê' | 'ë' | 'ē' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ī' => 'i',
        'ñ' | 'ń' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' => 'o',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' => 'u',
        'ý' | 'ÿ' => 'y',
        'ž' | 'ź' | 'ż' => 'z',
        'š' | 'ś' => 's',
        other => other,
    }
}

fn fold_for_search(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| !('\u{0300}'..='\u{036F}').contains(c))
        .map(fold_diacritic)
        .collect()
}

/// Finds the next (or previous when `backwards`) matching index in `texts`, wrapping around.
#[uniffi::export]
pub fn sh_nav_find_next_match(
    texts: Vec<String>,
    query: String,
    case_sensitive: bool,
    current: Option<i64>,
    backwards: bool,
) -> Option<u32> {
    if query.is_empty() {
        return None;
    }
    let needle = if case_sensitive {
        query
    } else {
        fold_for_search(&query)
    };
    let matches: Vec<usize> = texts
        .iter()
        .enumerate()
        .filter_map(|(i, text)| {
            let hit = if case_sensitive {
                text.contains(&needle)
            } else {
                fold_for_search(text).contains(&needle)
            };
            hit.then_some(i)
        })
        .collect();

    if matches.is_empty() {
        return None;
    }
    let Some(cur) = current else {
        return (if backwards {
            matches.last().copied()
        } else {
            matches.first().copied()
        })
        .map(|i| i as u32);
    };
    let picked = if backwards {
        matches
            .iter()
            .rev()
            .find(|&&i| (i as i64) < cur)
            .copied()
            .or_else(|| matches.last().copied())
    } else {
        matches
            .iter()
            .find(|&&i| (i as i64) > cur)
            .copied()
            .or_else(|| matches.first().copied())
    };
    picked.map(|i| i as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_extract_utf16() {
        assert_eq!(sh_nav_find_normalize_selection(None), None);
        assert_eq!(
            sh_nav_find_normalize_selection(Some("   \n  \t  ".into())),
            None
        );
        assert_eq!(
            sh_nav_find_normalize_selection(Some("\n  hello world  \nsecond".into())),
            Some("hello world".into())
        );
        let text = "Hello 🚀 world\nsecond line".to_string();
        // "Hello " is 6 UTF-16 code units; "🚀 world\nsecond" is 2 + 1 + 5 + 1 + 6 = 15
        assert_eq!(
            sh_nav_find_extract_selected_text(text, 6, 15),
            Some("🚀 world".into())
        );
    }

    #[test]
    fn next_match_wraps_and_folds_diacritics() {
        let texts = vec!["Alpha".into(), "Café".into(), "Beta".into()];
        assert_eq!(
            sh_nav_find_next_match(texts.clone(), "cafe".into(), false, None, false),
            Some(1)
        );
        assert_eq!(
            sh_nav_find_next_match(texts.clone(), "a".into(), false, Some(1), false),
            Some(2)
        );
        assert_eq!(
            sh_nav_find_next_match(texts, "a".into(), false, Some(0), true),
            Some(2)
        );
    }
}
