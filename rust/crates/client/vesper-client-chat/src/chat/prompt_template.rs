//! Prompt templates: slug normalization, scope deduplication, `#trigger` parsing, and
//! `{{input}}` / `{{clipboard}}` expansion (`ChatPromptTemplateLogic.swift`).

use std::collections::HashMap;
use std::sync::OnceLock;

use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPromptTemplateSuggestion {
    pub title: String,
    pub slug: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPromptTemplateInput {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub persona_id: Option<String>,
    pub space_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatParsedHashCommand {
    pub name: String,
    pub arg: String,
}

fn input_placeholder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{\{\s*input\s*\}\}").expect("valid regex"))
}

fn clipboard_placeholder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{\{\s*clipboard\s*\}\}").expect("valid regex"))
}

#[uniffi::export]
pub fn cc_chat_prompt_template_normalize_slug(raw: String) -> String {
    let mut s = raw.trim().to_lowercase();
    while s.starts_with('/') || s.starts_with('#') {
        s.remove(0);
    }
    let mut out = String::new();
    let mut prev_hyphen = false;
    for ch in s.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            if out.is_empty() && !ch.is_ascii_lowercase() {
                continue;
            }
            out.push(ch);
            prev_hyphen = false;
        } else if !out.is_empty() && !prev_hyphen {
            out.push('-');
            prev_hyphen = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

#[uniffi::export]
pub fn cc_chat_prompt_template_suggest_from_message(
    body: String,
) -> CcChatPromptTemplateSuggestion {
    let first_line = body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Saved Prompt");
    let clean_title: String = if first_line.chars().count() > 48 {
        first_line
            .chars()
            .take(48)
            .collect::<String>()
            .trim()
            .to_string()
    } else {
        first_line.to_string()
    };
    let words: String = clean_title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(3)
        .collect::<Vec<_>>()
        .join("-");
    let slug = cc_chat_prompt_template_normalize_slug(words);
    CcChatPromptTemplateSuggestion {
        title: if clean_title.is_empty() {
            "Saved Prompt".into()
        } else {
            clean_title
        },
        slug: if slug.is_empty() {
            "saved-prompt".into()
        } else {
            slug
        },
    }
}

fn specificity_score(tpl: &CcChatPromptTemplateInput) -> u8 {
    let mut score = 0;
    if tpl.persona_id.is_some() {
        score += 1;
    }
    if tpl.space_id.is_some() {
        score += 2;
    }
    score
}

fn applicable_pool<'a>(
    templates: &'a [CcChatPromptTemplateInput],
    persona_id: Option<&str>,
    space_id: Option<&str>,
) -> Vec<&'a CcChatPromptTemplateInput> {
    let mut best: HashMap<String, &'a CcChatPromptTemplateInput> = HashMap::new();
    for tpl in templates {
        let p_match = tpl.persona_id.is_none() || tpl.persona_id.as_deref() == persona_id;
        let s_match = tpl.space_id.is_none() || tpl.space_id.as_deref() == space_id;
        if !p_match || !s_match {
            continue;
        }
        let key = tpl.slug.to_lowercase();
        match best.get(&key) {
            Some(existing) if specificity_score(tpl) <= specificity_score(existing) => {}
            _ => {
                best.insert(key, tpl);
            }
        }
    }
    let mut list: Vec<&'a CcChatPromptTemplateInput> = best.into_values().collect();
    list.sort_by(|a, b| a.slug.cmp(&b.slug).then_with(|| a.title.cmp(&b.title)));
    list
}

#[uniffi::export]
pub fn cc_chat_prompt_template_applicable_ids(
    templates: Vec<CcChatPromptTemplateInput>,
    persona_id: Option<String>,
    space_id: Option<String>,
) -> Vec<String> {
    applicable_pool(&templates, persona_id.as_deref(), space_id.as_deref())
        .into_iter()
        .map(|t| t.id.clone())
        .collect()
}

#[uniffi::export]
pub fn cc_chat_prompt_template_matching_ids(
    templates: Vec<CcChatPromptTemplateInput>,
    query: String,
    persona_id: Option<String>,
    space_id: Option<String>,
) -> Vec<String> {
    let pool = applicable_pool(&templates, persona_id.as_deref(), space_id.as_deref());
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return pool.into_iter().map(|t| t.id.clone()).collect();
    }
    let mut prefix = Vec::new();
    let mut contains = Vec::new();
    for tpl in pool {
        let slug_low = tpl.slug.to_lowercase();
        if slug_low.starts_with(&q) {
            prefix.push(tpl.id.clone());
        } else if slug_low.contains(&q)
            || tpl.title.to_lowercase().contains(&q)
            || tpl.description.to_lowercase().contains(&q)
        {
            contains.push(tpl.id.clone());
        }
    }
    prefix.extend(contains);
    prefix
}

#[uniffi::export]
pub fn cc_chat_prompt_template_parse_hash_trigger(text: String) -> Option<CcChatParsedHashCommand> {
    let trimmed = text.trim();
    if !trimmed.starts_with('#') || trimmed.starts_with("##") || trimmed.contains('\n') {
        return None;
    }
    let rest = &trimmed[1..];
    let first = rest.chars().next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    let mut end = 0usize;
    for (idx, ch) in rest.char_indices() {
        if ch.is_ascii_alphanumeric() || ch == '-' {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    let name = rest[..end].to_ascii_lowercase();
    if name.is_empty() {
        return None;
    }
    if end == rest.len() {
        return Some(CcChatParsedHashCommand {
            name,
            arg: String::new(),
        });
    }
    let sep = rest[end..].chars().next()?;
    if sep != ' ' && sep != '\t' {
        return None;
    }
    let arg = rest[end..].trim().to_string();
    Some(CcChatParsedHashCommand { name, arg })
}

#[uniffi::export]
pub fn cc_chat_prompt_template_hash_menu_query(text: String) -> Option<String> {
    if !text.starts_with('#') || text.starts_with("##") || text.contains('\n') {
        return None;
    }
    let rest = &text[1..];
    if rest.chars().any(|c| c == ' ' || c == '\t') {
        return None;
    }
    if rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        Some(rest.to_string())
    } else {
        None
    }
}

#[uniffi::export]
pub fn cc_chat_prompt_template_has_input_placeholder(body: String) -> bool {
    input_placeholder_re().is_match(&body)
}

#[uniffi::export]
pub fn cc_chat_prompt_template_expand(
    body: String,
    input: String,
    clipboard: Option<String>,
) -> String {
    let clean_input = input.trim();
    let clean_clipboard = clipboard.as_deref().unwrap_or("").trim();
    let had_input = input_placeholder_re().is_match(&body);

    let after_input = input_placeholder_re().replace_all(&body, clean_input);
    let mut result = clipboard_placeholder_re()
        .replace_all(&after_input, clean_clipboard)
        .into_owned();
    if !had_input && !clean_input.is_empty() {
        result = format!("{}\n\n{clean_input}", result.trim());
    }
    result.trim().to_string()
}

#[uniffi::export]
pub fn cc_chat_prompt_template_scope_label(
    persona_name: Option<String>,
    space_name: Option<String>,
) -> String {
    match (persona_name, space_name) {
        (Some(p), Some(s)) => format!("{p} · {s}"),
        (Some(p), None) => p,
        (None, Some(s)) => s,
        (None, None) => "Personal".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_slugs_and_parses_hash_triggers() {
        assert_eq!(
            cc_chat_prompt_template_normalize_slug("/Code Review!".into()),
            "code-review"
        );
        assert_eq!(
            cc_chat_prompt_template_normalize_slug("#123_my_macro".into()),
            "my-macro"
        );
        assert_eq!(
            cc_chat_prompt_template_hash_menu_query("#rev".into()),
            Some("rev".into())
        );
        assert_eq!(
            cc_chat_prompt_template_hash_menu_query("## heading".into()),
            None
        );
        assert_eq!(
            cc_chat_prompt_template_parse_hash_trigger("#review check locks".into()),
            Some(CcChatParsedHashCommand {
                name: "review".into(),
                arg: "check locks".into(),
            })
        );
    }

    #[test]
    fn expands_placeholders_and_appends_trailing_input() {
        assert_eq!(
            cc_chat_prompt_template_expand(
                "Review {{ clipboard }} focusing on {{input}}".into(),
                "race conditions".into(),
                Some("func foo() {}".into())
            ),
            "Review func foo() {} focusing on race conditions"
        );
        assert_eq!(
            cc_chat_prompt_template_expand(
                "Explain this concisely:".into(),
                "Raft consensus".into(),
                None
            ),
            "Explain this concisely:\n\nRaft consensus"
        );
    }
}
