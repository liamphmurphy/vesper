//! Work note vs reply classification, decision-tag stripping, and stored work-note grouping
//! (`ChatWorkNoteLogic.swift`).

use super::live_caption::outgrows_caption;
use vesper_client_store::turn_activity::{TaIntentTag, TaTurnTimingPhase};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatTaggedWorkNote {
    pub tag: Option<TaIntentTag>,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatWorkNoteMessageInput {
    pub id: String,
    pub is_assistant: bool,
    pub run_id: Option<String>,
    pub turn_seq: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatWorkNoteGroup {
    pub reply_id: String,
    pub note_ids: Vec<String>,
}

#[uniffi::export]
pub fn cc_chat_work_note_live_reads_as_reply(
    live_text: String,
    is_settling: bool,
    timing_phase: TaTurnTimingPhase,
) -> bool {
    is_settling || timing_phase == TaTurnTimingPhase::WritingReply || outgrows_caption(&live_text)
}

#[uniffi::export]
pub fn cc_chat_work_note_tagged(markdown: String) -> CcChatTaggedWorkNote {
    let rest = markdown.trim_start();
    let lower = rest.to_ascii_lowercase();
    for (tag, prefix) in [
        (TaIntentTag::Approach, "new approach:"),
        (TaIntentTag::Surprise, "surprise:"),
    ] {
        if lower.starts_with(prefix) {
            let body = rest[prefix.len()..].trim_start_matches([' ', '\t']);
            if !body.trim().is_empty() {
                return CcChatTaggedWorkNote {
                    tag: Some(tag),
                    body: body.to_string(),
                };
            }
            break;
        }
    }
    CcChatTaggedWorkNote {
        tag: None,
        body: markdown,
    }
}

#[uniffi::export]
pub fn cc_chat_work_note_group_by_reply(
    messages: Vec<CcChatWorkNoteMessageInput>,
) -> Vec<CcChatWorkNoteGroup> {
    let turn_key = |m: &CcChatWorkNoteMessageInput| -> Option<String> {
        if !m.is_assistant {
            return None;
        }
        let run_id = m.run_id.as_deref().filter(|s| !s.is_empty())?;
        let seq = m.turn_seq?;
        Some(format!("{run_id}:{seq}"))
    };

    let mut out = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    for (i, message) in messages.iter().enumerate() {
        let Some(key) = turn_key(message) else {
            pending.clear();
            continue;
        };
        let next_key = messages.get(i + 1).and_then(turn_key);
        if next_key.as_deref() == Some(key.as_str()) {
            pending.push(message.id.clone());
        } else {
            if !pending.is_empty() {
                out.push(CcChatWorkNoteGroup {
                    reply_id: message.id.clone(),
                    note_ids: std::mem::take(&mut pending),
                });
            } else {
                pending.clear();
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tagged_strips_prefix_and_keeps_markdown() {
        let surprise = cc_chat_work_note_tagged("Surprise: it fails on `main` too.".into());
        assert_eq!(surprise.tag, Some(TaIntentTag::Surprise));
        assert_eq!(surprise.body, "it fails on `main` too.");

        let approach = cc_chat_work_note_tagged("  new approach: read the **runner** logs".into());
        assert_eq!(approach.tag, Some(TaIntentTag::Approach));
        assert_eq!(approach.body, "read the **runner** logs");

        let bare = cc_chat_work_note_tagged("Surprise: ".into());
        assert_eq!(bare.tag, None);
        assert_eq!(bare.body, "Surprise: ");
    }

    #[test]
    fn groups_opening_lines_under_same_run_turn_reply() {
        let msgs = vec![
            CcChatWorkNoteMessageInput {
                id: "u1".into(),
                is_assistant: false,
                run_id: None,
                turn_seq: None,
            },
            CcChatWorkNoteMessageInput {
                id: "open1".into(),
                is_assistant: true,
                run_id: Some("r1".into()),
                turn_seq: Some(1),
            },
            CcChatWorkNoteMessageInput {
                id: "reply1".into(),
                is_assistant: true,
                run_id: Some("r1".into()),
                turn_seq: Some(1),
            },
        ];
        let groups = cc_chat_work_note_group_by_reply(msgs);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].reply_id, "reply1");
        assert_eq!(groups[0].note_ids, vec!["open1"]);
    }
}
