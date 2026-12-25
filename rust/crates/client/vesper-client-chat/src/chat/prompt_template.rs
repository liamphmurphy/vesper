//! Prompt templates: slug normalization, scope deduplication, `#trigger` parsing, and
//! `{{input}}` / `{{clipboard}}` expansion (`ChatPromptTemplateLogic.swift`).

use std::collections::HashMap;
use std::sync::OnceLock;

use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPromptTemplateInput {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub persona_id: Option<String>,
    pub space_id: Option<String>,
}

fn input_placeholder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{\{\s*input\s*\}\}").expect("valid regex"))
}

fn clipboard_placeholder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{\{\s*clipboard\s*\}\}").expect("valid regex"))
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
