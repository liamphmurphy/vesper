//! Suggested follow-up prompts gating, subtitle preview, fence detection, and typography scaling
//! (`ChatSuggestedPromptsLogic.swift`).

use super::followup::{CcChatFollowupState, CcChatMessageRole};

pub const MAX_SUGGESTED_PROMPTS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatSuggestedPromptItem {
    pub label: String,
    pub prompt: String,
    pub subtitle: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatSuggestedPromptMessageInput {
    pub id: String,
    pub role: CcChatMessageRole,
    pub body_md: String,
    pub suggested_prompts: Option<Vec<CcChatSuggestedPromptItem>>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatActiveSuggestedPrompts {
    pub message_id: String,
    pub items: Vec<CcChatSuggestedPromptItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatSuggestedPromptsQuery {
    pub messages: Vec<CcChatSuggestedPromptMessageInput>,
    pub session_state: Option<CcChatFollowupState>,
    pub archived: bool,
    pub has_draft_text: bool,
    pub is_sending: bool,
    pub has_queued_followups: bool,
    pub has_live_plan: bool,
    pub dismissed_message_id: Option<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct CcChatSuggestedPromptsSizes {
    pub header_font_size: f64,
    pub title_font_size: f64,
    pub title_font_size_compact: f64,
    pub subtitle_font_size: f64,
    pub subtitle_font_size_compact: f64,
    pub action_label_font_size: f64,
    pub icon_font_size: f64,
    pub action_badge_size: f64,
    pub min_column_width: f64,
}

#[uniffi::export]
pub fn cc_chat_suggested_prompts_effective_scale(type_scale: f64, content_scale: f64) -> f64 {
    let safe_type = if type_scale.is_finite() && type_scale > 0.0 {
        type_scale
    } else {
        1.0
    };
    let safe_content = if content_scale.is_finite() && content_scale > 0.0 {
        content_scale
    } else {
        1.0
    };
    let type_custom = (safe_type - 1.0).abs() >= 0.001;
    let content_custom = (safe_content - 1.0).abs() >= 0.001;
    if !content_custom {
        return safe_type;
    }
    if !type_custom {
        return safe_content;
    }
    if safe_type < 1.0 && safe_content < 1.0 {
        safe_type.min(safe_content)
    } else {
        safe_type.max(safe_content)
    }
}

#[uniffi::export]
pub fn cc_chat_suggested_prompts_sizes(scale: f64) -> CcChatSuggestedPromptsSizes {
    let half = |base: f64| (base * scale * 2.0).round() / 2.0;
    CcChatSuggestedPromptsSizes {
        header_font_size: half(11.5),
        title_font_size: half(13.5),
        title_font_size_compact: half(13.0),
        subtitle_font_size: half(12.0),
        subtitle_font_size_compact: half(11.5),
        action_label_font_size: half(11.0),
        icon_font_size: half(11.0).max(10.0),
        action_badge_size: (24.0 * scale).round().max(22.0),
        min_column_width: (195.0 * scale.clamp(0.85, 1.35)).round(),
    }
}

#[uniffi::export]
pub fn cc_chat_suggested_prompts_active(
    query: CcChatSuggestedPromptsQuery,
) -> Option<CcChatActiveSuggestedPrompts> {
    if !query.enabled
        || query.is_sending
        || query.session_state == Some(CcChatFollowupState::Running)
        || query.session_state == Some(CcChatFollowupState::Failed)
        || query.archived
        || query.has_draft_text
        || query.has_queued_followups
        || query.has_live_plan
    {
        return None;
    }

    let latest = query
        .messages
        .iter()
        .rev()
        .find(|m| m.role != CcChatMessageRole::System)?;
    if latest.role != CcChatMessageRole::Assistant {
        return None;
    }
    if query.dismissed_message_id.as_deref() == Some(latest.id.as_str()) {
        return None;
    }
    let raw = latest.suggested_prompts.as_ref()?;
    if raw.is_empty() || has_interactive_prompt_fence(&latest.body_md) {
        return None;
    }

    let cleaned: Vec<CcChatSuggestedPromptItem> = raw
        .iter()
        .filter_map(|item| {
            let label = compact_line(&item.label);
            let prompt = item.prompt.trim().to_string();
            if label.is_empty() || prompt.is_empty() {
                return None;
            }
            let subtitle = item
                .subtitle
                .as_deref()
                .map(compact_line)
                .filter(|s| !s.is_empty());
            Some(CcChatSuggestedPromptItem {
                label,
                prompt,
                subtitle,
            })
        })
        .take(MAX_SUGGESTED_PROMPTS)
        .collect();

    if cleaned.is_empty() {
        return None;
    }
    Some(CcChatActiveSuggestedPrompts {
        message_id: latest.id.clone(),
        items: cleaned,
    })
}

#[uniffi::export]
pub fn cc_chat_suggested_prompts_subtitle_preview(
    item: CcChatSuggestedPromptItem,
) -> Option<String> {
    let label = compact_line(&item.label);
    if let Some(sub) = item.subtitle.as_deref().map(compact_line)
        && !sub.is_empty()
        && !sub.eq_ignore_ascii_case(&label)
    {
        return Some(sub);
    }
    let prompt_line = compact_line(&item.prompt);
    if !prompt_line.is_empty() && !prompt_line.eq_ignore_ascii_case(&label) {
        return Some(prompt_line);
    }
    None
}

#[uniffi::export]
pub fn cc_chat_suggested_prompts_is_followups_fence(info: Option<String>) -> bool {
    first_info_token(info.as_deref()) == "followups"
}

#[uniffi::export]
pub fn cc_chat_suggested_prompts_has_interactive_fence(markdown: String) -> bool {
    has_interactive_prompt_fence(&markdown)
}

fn has_interactive_prompt_fence(markdown: &str) -> bool {
    if !markdown.contains("```") && !markdown.contains("~~~") {
        return false;
    }
    let mut open_char: Option<char> = None;
    let mut open_len: usize = 0;
    for line in markdown.split('\n') {
        let trimmed = line.trim_start_matches([' ', '\t']);
        let Some(first) = trimmed.chars().next() else {
            continue;
        };
        if first != '`' && first != '~' {
            continue;
        }
        let run_len = trimmed.chars().take_while(|&c| c == first).count();
        if run_len < 3 {
            continue;
        }
        let rest = trimmed[run_len..].trim();
        if let Some(active) = open_char {
            if first == active && run_len >= open_len && rest.is_empty() {
                open_char = None;
                open_len = 0;
            }
        } else {
            if first == '`' && rest.contains('`') {
                continue;
            }
            let lang = first_info_token(Some(rest));
            if lang == "choices" || lang == "ask" {
                return true;
            }
            open_char = Some(first);
            open_len = run_len;
        }
    }
    false
}

fn first_info_token(info: Option<&str>) -> String {
    info.and_then(|s| s.split_whitespace().next())
        .map(|tok| tok.to_ascii_lowercase())
        .unwrap_or_default()
}

fn compact_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_scale_and_sizes() {
        assert!((cc_chat_suggested_prompts_effective_scale(1.0, 1.35) - 1.35).abs() < 0.001);
        assert!((cc_chat_suggested_prompts_effective_scale(0.92, 0.85) - 0.85).abs() < 0.001);
        let sizes = cc_chat_suggested_prompts_sizes(1.0);
        assert_eq!(sizes.title_font_size, 13.5);
        assert_eq!(sizes.subtitle_font_size, 12.0);
    }

    #[test]
    fn active_caps_to_three_and_suppresses_choices_fence() {
        let items: Vec<_> = (0..4)
            .map(|i| CcChatSuggestedPromptItem {
                label: format!("Item {i}"),
                prompt: format!("Prompt {i}"),
                subtitle: None,
            })
            .collect();
        let active = cc_chat_suggested_prompts_active(CcChatSuggestedPromptsQuery {
            messages: vec![CcChatSuggestedPromptMessageInput {
                id: "a1".into(),
                role: CcChatMessageRole::Assistant,
                body_md: "Done.".into(),
                suggested_prompts: Some(items),
            }],
            session_state: Some(CcChatFollowupState::Idle),
            archived: false,
            has_draft_text: false,
            is_sending: false,
            has_queued_followups: false,
            has_live_plan: false,
            dismissed_message_id: None,
            enabled: true,
        })
        .unwrap();
        assert_eq!(active.items.len(), 3);
        assert!(cc_chat_suggested_prompts_has_interactive_fence(
            "Pick:\n\n```choices\n- A\n```".into()
        ));
    }
}
