//! iOS Companion chat filter, mid-turn send mode metadata, and search snippet cleaning
//! (`CompanionChatFilterLogic.swift`).

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatMidTurnSendMode {
    Queue,
    Steer,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatMidTurnSendModeMeta {
    pub label: String,
    pub placeholder: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatFilterableSession {
    pub id: String,
    pub title: String,
    pub persona_name: Option<String>,
    pub agent_name: String,
    pub space_name: Option<String>,
    pub preview: Option<String>,
}

#[uniffi::export]
pub fn cc_chat_companion_mid_turn_mode_meta(
    mode: CcChatMidTurnSendMode,
) -> CcChatMidTurnSendModeMeta {
    match mode {
        CcChatMidTurnSendMode::Queue => CcChatMidTurnSendModeMeta {
            label: "Queue".into(),
            placeholder: "Queue follow-up for after this turn…".into(),
        },
        CcChatMidTurnSendMode::Steer => CcChatMidTurnSendModeMeta {
            label: "Steer".into(),
            placeholder: "Steer this reply mid-turn…".into(),
        },
    }
}

#[uniffi::export]
pub fn cc_chat_companion_filter_session_ids(
    sessions: Vec<CcChatFilterableSession>,
    query: String,
) -> Vec<String> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return sessions.into_iter().map(|s| s.id).collect();
    }
    sessions
        .into_iter()
        .filter(|s| {
            s.title.to_ascii_lowercase().contains(&q)
                || s.persona_name
                    .as_deref()
                    .map(|p| p.to_ascii_lowercase().contains(&q))
                    .unwrap_or(false)
                || s.agent_name.to_ascii_lowercase().contains(&q)
                || s.space_name
                    .as_deref()
                    .map(|sp| sp.to_ascii_lowercase().contains(&q))
                    .unwrap_or(false)
                || s.preview
                    .as_deref()
                    .map(|pr| pr.to_ascii_lowercase().contains(&q))
                    .unwrap_or(false)
        })
        .map(|s| s.id)
        .collect()
}

#[uniffi::export]
pub fn cc_chat_companion_clean_search_snippet(raw: String) -> String {
    raw.replace(['\u{E000}', '\u{E001}'], "")
        .replace("\r\n", " ")
        .replace('\n', " ")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_sessions_across_fields_and_cleans_snippets() {
        let sessions = vec![
            CcChatFilterableSession {
                id: "c1".into(),
                title: "Release checklist".into(),
                persona_name: Some("Judy".into()),
                agent_name: "judy".into(),
                space_name: Some("Work".into()),
                preview: Some("Ship v2".into()),
            },
            CcChatFilterableSession {
                id: "c2".into(),
                title: "Lunch ideas".into(),
                persona_name: None,
                agent_name: "chef".into(),
                space_name: None,
                preview: None,
            },
        ];
        assert_eq!(
            cc_chat_companion_filter_session_ids(sessions.clone(), "judy".into()),
            vec!["c1"]
        );
        assert_eq!(
            cc_chat_companion_filter_session_ids(sessions, "   ".into()),
            vec!["c1", "c2"]
        );
        assert_eq!(
            cc_chat_companion_clean_search_snippet(" \u{E000}hit\u{E001}\nnext ".into()),
            "hit next"
        );
    }
}
