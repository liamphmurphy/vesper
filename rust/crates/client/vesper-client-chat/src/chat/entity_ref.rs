//! Knowledge page entity reference extraction (`[[page:Path]]`, `[[Wiki Page]]`) and compact
//! token/cost/folder formatting (`ChatEntityRefLogic.swift`).

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;

pub const MAX_REFS_PER_MESSAGE: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatEntityRef {
    Page { ref_path: String },
}

fn wiki_bracket_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[\[([^\[\]\n]+?)\]\]").expect("valid regex"))
}

#[uniffi::export]
pub fn cc_chat_entity_ref_extract(markdown: String) -> Vec<CcChatEntityRef> {
    let mut result = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut fence_char: Option<char> = None;
    let mut fence_len: usize = 0;

    for line in markdown.split('\n') {
        if let Some((ch, len)) = fence_opener(line)
            && fence_char.is_none()
        {
            fence_char = Some(ch);
            fence_len = len;
            continue;
        }
        if let Some(fc) = fence_char {
            if is_fence_closer(line, fc, fence_len) {
                fence_char = None;
                fence_len = 0;
            }
            continue;
        }

        let sanitized = strip_inline_code_and_urls(line);
        for cap in wiki_bracket_regex().captures_iter(&sanitized) {
            if result.len() >= MAX_REFS_PER_MESSAGE {
                return result;
            }
            let raw_inner = &cap[1];
            let target_part = raw_inner.split('|').next().unwrap_or(raw_inner);
            let trimmed = target_part.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(parsed) = parse_bracket_ref(trimmed) {
                let id = match &parsed {
                    CcChatEntityRef::Page { ref_path } => {
                        format!("page:{}", ref_path.to_lowercase())
                    }
                };
                if seen.insert(id) {
                    result.push(parsed);
                }
            }
        }
    }

    result
}

#[uniffi::export]
pub fn cc_chat_entity_ref_parse_bracket(inner: String) -> Option<CcChatEntityRef> {
    parse_bracket_ref(&inner)
}

fn parse_bracket_ref(inner: &str) -> Option<CcChatEntityRef> {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((prefix_raw, value_raw)) = trimmed.split_once(':') {
        let prefix = prefix_raw.trim().to_ascii_lowercase();
        let value = value_raw.trim();
        if value.is_empty() {
            return None;
        }
        match prefix.as_str() {
            "page" | "wiki" => {
                let base = value.split('#').next().unwrap_or(value);
                if base.is_empty() {
                    return None;
                }
                return Some(CcChatEntityRef::Page {
                    ref_path: base.to_string(),
                });
            }
            "ticket" | "run" | "epic" => return None,
            _ => {}
        }
    }
    let page_target = trimmed.split('#').next().unwrap_or(trimmed).trim();
    if page_target.is_empty() {
        None
    } else {
        Some(CcChatEntityRef::Page {
            ref_path: page_target.to_string(),
        })
    }
}

#[uniffi::export]
pub fn cc_chat_entity_ref_compact_tokens(total: i64) -> String {
    if total >= 1_000_000 {
        format!("{:.1}M tok", (total as f64) / 1_000_000.0)
    } else if total >= 1_000 {
        format!("{:.1}k tok", (total as f64) / 1_000.0)
    } else {
        format!("{total} tok")
    }
}

#[uniffi::export]
pub fn cc_chat_entity_ref_compact_cost(cost: f64) -> Option<String> {
    if !cost.is_finite() || cost <= 0.0 {
        return None;
    }
    if cost < 0.01 {
        return Some("<$0.01".to_string());
    }
    Some(format!("${cost:.2}"))
}

#[uniffi::export]
pub fn cc_chat_entity_ref_folder_path(page_path: Option<String>) -> Option<String> {
    let path = page_path?;
    let slash = path.rfind('/')?;
    let folder = path[..slash].trim();
    if folder.is_empty() {
        None
    } else {
        Some(folder.to_string())
    }
}

fn strip_inline_code_and_urls(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let len = chars.len();
    let mut out = chars.clone();
    let mut i = 0;
    while i < len {
        if chars[i] == '`' {
            let mut ticks = 0;
            while i + ticks < len && chars[i + ticks] == '`' {
                ticks += 1;
            }
            let mut j = i + ticks;
            let mut found_end = None;
            while j < len {
                if chars[j] == '`' {
                    let mut close_ticks = 0;
                    while j + close_ticks < len && chars[j + close_ticks] == '`' {
                        close_ticks += 1;
                    }
                    if close_ticks == ticks {
                        found_end = Some(j + close_ticks);
                        break;
                    }
                    j += close_ticks;
                } else {
                    j += 1;
                }
            }
            let end = found_end.unwrap_or(len);
            for slot in &mut out[i..end] {
                *slot = ' ';
            }
            i = end;
            continue;
        }
        if i + 1 < len && chars[i] == ']' && chars[i + 1] == '(' {
            let mut depth = 1usize;
            let mut j = i + 2;
            while j < len && depth > 0 {
                if chars[j] == '(' {
                    depth += 1;
                } else if chars[j] == ')' {
                    depth -= 1;
                }
                j += 1;
            }
            for slot in &mut out[i + 1..j] {
                *slot = ' ';
            }
            i = j;
            continue;
        }
        if starts_with_chars(&chars[i..], "http://") || starts_with_chars(&chars[i..], "https://") {
            let mut j = i;
            while j < len && !chars[j].is_whitespace() && chars[j] != ')' && chars[j] != ']' {
                out[j] = ' ';
                j += 1;
            }
            i = j;
            continue;
        }
        i += 1;
    }
    out.into_iter().collect()
}

fn starts_with_chars(slice: &[char], prefix: &str) -> bool {
    let mut it = slice.iter();
    for expected in prefix.chars() {
        if it.next() != Some(&expected) {
            return false;
        }
    }
    true
}

fn fence_opener(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let len = trimmed.chars().take_while(|&c| c == first).count();
    if len >= 3 { Some((first, len)) } else { None }
}

fn is_fence_closer(line: &str, ch: char, min_len: usize) -> bool {
    let trimmed = line.trim();
    trimmed.len() >= min_len && trimmed.chars().all(|c| c == ch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_knowledge_page_refs_and_skips_code_and_legacy() {
        let md = "\
See [[page:Architecture/Chat#Segments]] and [[Runbook/Deploy|Deploy guide]].
Duplicate [[page:Architecture/Chat]] should only appear once.
Legacy [[ticket:PAY-42]], [[run:01a20488]], and [[epic:Work]] are ignored.
Inline `[[Hidden/Page]]` and [link](https://example.com/wiki/Foo).
```
[[Fenced/Page]]
```
Real ref: [[Visible/Page]].";
        let refs = cc_chat_entity_ref_extract(md.into());
        assert_eq!(
            refs,
            vec![
                CcChatEntityRef::Page {
                    ref_path: "Architecture/Chat".into()
                },
                CcChatEntityRef::Page {
                    ref_path: "Runbook/Deploy".into()
                },
                CcChatEntityRef::Page {
                    ref_path: "Visible/Page".into()
                },
            ]
        );
    }

    #[test]
    fn formats_tokens_cost_and_folder_path() {
        assert_eq!(cc_chat_entity_ref_compact_tokens(14_200), "14.2k tok");
        assert_eq!(
            cc_chat_entity_ref_compact_cost(0.004),
            Some("<$0.01".into())
        );
        assert_eq!(cc_chat_entity_ref_compact_cost(0.045), Some("$0.04".into()));
        assert_eq!(
            cc_chat_entity_ref_folder_path(Some("Architecture/ADR/Chat".into())),
            Some("Architecture/ADR".into())
        );
        assert_eq!(
            cc_chat_entity_ref_folder_path(Some("Overview".into())),
            None
        );
    }
}
