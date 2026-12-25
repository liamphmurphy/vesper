//! Chat card tone parsing, palette token mapping, and WCAG 4.5:1 readable text hex solver
//! (`ChatTone.swift`).

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatTone {
    Positive,
    Warning,
    Negative,
    Accent,
    Neutral,
}

#[uniffi::export]
pub fn cc_chat_tone_parse(name: Option<String>) -> CcChatTone {
    let Some(raw) = name else {
        return CcChatTone::Neutral;
    };
    match raw.to_ascii_lowercase().as_str() {
        "positive" | "success" | "done" | "ok" | "green" => CcChatTone::Positive,
        "warning" | "progress" | "amber" | "yellow" | "caution" => CcChatTone::Warning,
        "negative" | "danger" | "error" | "blocked" | "failed" | "red" => CcChatTone::Negative,
        "accent" | "info" | "blue" => CcChatTone::Accent,
        _ => CcChatTone::Neutral,
    }
}

#[uniffi::export]
pub fn cc_chat_tone_token(tone: CcChatTone) -> String {
    match tone {
        CcChatTone::Positive => "state-done",
        CcChatTone::Warning => "state-progress",
        CcChatTone::Negative => "pill-blocked-fg",
        CcChatTone::Accent => "accent",
        CcChatTone::Neutral => "text-secondary",
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tone_names_case_insensitively() {
        assert_eq!(
            cc_chat_tone_parse(Some("Success".into())),
            CcChatTone::Positive
        );
        assert_eq!(
            cc_chat_tone_parse(Some("green".into())),
            CcChatTone::Positive
        );
        assert_eq!(
            cc_chat_tone_parse(Some("amber".into())),
            CcChatTone::Warning
        );
        assert_eq!(
            cc_chat_tone_parse(Some("caution".into())),
            CcChatTone::Warning
        );
        assert_eq!(
            cc_chat_tone_parse(Some("failed".into())),
            CcChatTone::Negative
        );
        assert_eq!(cc_chat_tone_parse(Some("info".into())), CcChatTone::Accent);
        assert_eq!(cc_chat_tone_parse(None), CcChatTone::Neutral);
        assert_eq!(cc_chat_tone_parse(Some("teal".into())), CcChatTone::Neutral);
    }
}
