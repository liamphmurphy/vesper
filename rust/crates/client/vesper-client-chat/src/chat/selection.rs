//! Floating text-selection popover actions and excerpt/prompt formatting
//! (`ChatSelectionLogic.swift`).

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatSelectionAction {
    Quote,
    Thread,
    Explain,
    ClipToKnowledge,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatSelectionActionMeta {
    pub label: String,
    pub menu_title: String,
    pub system_image: String,
}

pub const SELECTION_MIN_CHARS: usize = 2;
pub const SELECTION_MAX_EXCERPT_CHARS: usize = 1500;

#[uniffi::export]
pub fn cc_chat_selection_action_meta(action: CcChatSelectionAction) -> CcChatSelectionActionMeta {
    match action {
        CcChatSelectionAction::Quote => CcChatSelectionActionMeta {
            label: "Quote".into(),
            menu_title: "Quote selection in composer".into(),
            system_image: "arrowshape.turn.up.left".into(),
        },
        CcChatSelectionAction::Thread => CcChatSelectionActionMeta {
            label: "Thread".into(),
            menu_title: "Ask in thread about selection".into(),
            system_image: "bubble.left.and.bubble.right".into(),
        },
        CcChatSelectionAction::Explain => CcChatSelectionActionMeta {
            label: "Explain".into(),
            menu_title: "Explain selection".into(),
            system_image: "sparkles".into(),
        },
        CcChatSelectionAction::ClipToKnowledge => CcChatSelectionActionMeta {
            label: "Clip".into(),
            menu_title: "Clip selection to Knowledge…".into(),
            system_image: "book".into(),
        },
    }
}

#[uniffi::export]
pub fn cc_chat_selection_clean(raw: String) -> Option<String> {
    let trimmed = raw.trim();
    let count = trimmed.chars().count();
    if count < SELECTION_MIN_CHARS {
        return None;
    }
    if count <= SELECTION_MAX_EXCERPT_CHARS {
        return Some(trimmed.to_string());
    }
    Some(trimmed.chars().take(SELECTION_MAX_EXCERPT_CHARS).collect())
}

fn quote_for_composer(body: &str, mention: Option<&str>) -> String {
    let trimmed = body.trim();
    let clipped: String = if trimmed.chars().count() > SELECTION_MAX_EXCERPT_CHARS {
        trimmed.chars().take(SELECTION_MAX_EXCERPT_CHARS).collect()
    } else {
        trimmed.to_string()
    };
    let normalized = clipped.replace("\r\n", "\n");
    let quoted = normalized
        .split('\n')
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    if let Some(m) = mention.map(str::trim).filter(|m| !m.is_empty()) {
        format!("@{m} \n\n{quoted}\n\n")
    } else {
        format!("{quoted}\n\n")
    }
}

#[uniffi::export]
pub fn cc_chat_selection_quote_prompt(
    selection: String,
    speaker_name: Option<String>,
    host_name: Option<String>,
) -> String {
    let mention = match (&speaker_name, &host_name) {
        (Some(speaker), Some(host)) if speaker != host => Some(speaker.as_str()),
        (Some(speaker), None) => Some(speaker.as_str()),
        _ => None,
    };
    quote_for_composer(&selection, mention)
}

#[uniffi::export]
pub fn cc_chat_selection_thread_prefill(selection: String) -> String {
    quote_for_composer(&selection, None)
}

#[uniffi::export]
pub fn cc_chat_selection_explain_prompt(selection: String) -> String {
    let quoted = quote_for_composer(&selection, None);
    let quoted_trimmed = quoted.trim();
    format!("Explain this part in more detail:\n\n{quoted_trimmed}\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_selection_filters_short_and_trims() {
        assert_eq!(cc_chat_selection_clean("   ".into()), None);
        assert_eq!(cc_chat_selection_clean("a".into()), None);
        assert_eq!(
            cc_chat_selection_clean("  hello world  ".into()),
            Some("hello world".into())
        );
    }

    #[test]
    fn selection_prompts_format_blockquotes_and_mentions() {
        let quoted = cc_chat_selection_quote_prompt(
            "line 1\nline 2".into(),
            Some("Tech Lead".into()),
            Some("Judy".into()),
        );
        assert!(quoted.starts_with("@Tech Lead"));
        assert!(quoted.contains("> line 1\n> line 2"));

        let same_host = cc_chat_selection_quote_prompt(
            "key point".into(),
            Some("Judy".into()),
            Some("Judy".into()),
        );
        assert!(!same_host.starts_with('@'));
        assert_eq!(same_host, "> key point\n\n");

        let explain = cc_chat_selection_explain_prompt("CAS loop".into());
        assert!(explain.contains("Explain this part"));
        assert!(explain.contains("> CAS loop"));

        let thread = cc_chat_selection_thread_prefill("edge case".into());
        assert_eq!(thread, "> edge case\n\n");
    }
}
