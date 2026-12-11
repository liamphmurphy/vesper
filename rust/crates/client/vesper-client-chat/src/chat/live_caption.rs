//! Live caption placement, unified stream blocks, and bottom diorama compaction rules
//! (`ChatLiveCaptionLogic.swift`).

use vesper_client_store::turn_activity::{TaIntentTag, ta_parse_narration};

pub const MAX_CAPTION_CHARACTERS: usize = 170;
pub const DRAFTING_RIBBON_THRESHOLD: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatLiveTextPlacement {
    Opening,
    Caption,
    Reply,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatLiveStreamBlocks {
    pub settled: Vec<String>,
    pub has_live: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatLiveVoice {
    pub settled_opening: Option<String>,
    pub settled_caption: Option<String>,
    pub settled_replies: Vec<String>,
    pub live: Option<CcChatLiveTextPlacement>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatIntentTag {
    Approach,
    Surprise,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatCaptionNarration {
    pub text: String,
    pub tag: Option<CcChatIntentTag>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatTimingPhase {
    Thinking,
    Tool,
    WritingReply,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatCompactDioramaInput {
    pub has_visible_text: bool,
    pub is_drafting_prose: bool,
    pub timing_phase: CcChatTimingPhase,
    pub is_settling: bool,
    pub is_stopping: bool,
    pub awaiting_approval: bool,
    pub has_sandbox_prep: bool,
    pub has_subagents: bool,
    pub has_active_script: bool,
    pub has_pr_gate_live: bool,
    pub has_alert_notices: bool,
    pub is_quiet_or_stuck: bool,
    pub steps_expanded_by_user: bool,
}

pub(crate) fn outgrows_caption(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.chars().count() > MAX_CAPTION_CHARACTERS {
        return true;
    }
    if trimmed.contains("\n\n") || trimmed.contains("```") || trimmed.contains("~~~") {
        return true;
    }
    trimmed.split('\n').any(starts_markdown_block)
}

#[uniffi::export]
pub fn cc_chat_live_caption_outgrows(text: String) -> bool {
    outgrows_caption(&text)
}

#[uniffi::export]
pub fn cc_chat_live_caption_voice(
    closed_segments: Vec<String>,
    live_text: String,
    confirmed_opening: Option<String>,
) -> CcChatLiveVoice {
    let confirmed = confirmed_opening.filter(|s| !s.trim().is_empty());
    let mut voice = CcChatLiveVoice {
        settled_opening: None,
        settled_caption: None,
        settled_replies: Vec::new(),
        live: None,
    };

    let mut mid_start = 0usize;
    if let Some(first) = closed_segments.first() {
        let matches_opening = match &confirmed {
            Some(c) => is_same_line(first, c),
            None => true,
        };
        if matches_opening {
            voice.settled_opening = Some(first.clone());
            mid_start = 1;
        }
    }

    for line in &closed_segments[mid_start..] {
        if outgrows_caption(line) {
            voice.settled_replies.push(line.clone());
        } else {
            voice.settled_caption = Some(line.clone());
        }
    }

    let live = live_text.trim();
    if !live.is_empty() {
        if closed_segments.is_empty() && confirmed.is_none() {
            voice.live = Some(CcChatLiveTextPlacement::Opening);
        } else if outgrows_caption(live) {
            voice.live = Some(CcChatLiveTextPlacement::Reply);
        } else {
            voice.live = Some(CcChatLiveTextPlacement::Caption);
        }
    }
    voice
}

#[uniffi::export]
pub fn cc_chat_live_caption_stream_blocks(
    closed_segments: Vec<String>,
    live_text: String,
    confirmed_opening: Option<String>,
) -> CcChatLiveStreamBlocks {
    let opening = confirmed_opening.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    });
    let live = live_text.trim();
    let mut settled: Vec<String> = closed_segments
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    if let Some(opening) = opening {
        let already_settled = settled
            .first()
            .map(|first| is_same_line(first, &opening))
            .unwrap_or(false);
        let currently_streaming_opening =
            settled.is_empty() && !live.is_empty() && is_same_line(live, &opening);
        if !already_settled && !currently_streaming_opening {
            settled.insert(0, opening);
        }
    }

    CcChatLiveStreamBlocks {
        settled,
        has_live: !live.is_empty(),
    }
}

#[uniffi::export]
pub fn cc_chat_live_caption_should_compact_diorama(input: CcChatCompactDioramaInput) -> bool {
    if !input.has_visible_text {
        return false;
    }
    let actively_drafting = input.is_settling
        || input.timing_phase == CcChatTimingPhase::WritingReply
        || (input.is_drafting_prose && input.timing_phase != CcChatTimingPhase::Tool);
    if !actively_drafting {
        return false;
    }
    !input.is_stopping
        && !input.awaiting_approval
        && !input.has_sandbox_prep
        && !input.has_subagents
        && !input.has_active_script
        && !input.has_pr_gate_live
        && !input.has_alert_notices
        && !input.is_quiet_or_stuck
        && !input.steps_expanded_by_user
}

#[uniffi::export]
pub fn cc_chat_live_caption_narration(text: String) -> Option<CcChatCaptionNarration> {
    if let Some(parsed) = ta_parse_narration(text.clone()) {
        let tag = parsed.tag.map(|t| match t {
            TaIntentTag::Approach => CcChatIntentTag::Approach,
            TaIntentTag::Surprise => CcChatIntentTag::Surprise,
        });
        return Some(CcChatCaptionNarration {
            text: parsed.text,
            tag,
        });
    }
    let collapsed = collapse_whitespace(&text);
    if collapsed.is_empty() {
        None
    } else {
        Some(CcChatCaptionNarration {
            text: collapsed,
            tag: None,
        })
    }
}

fn is_same_line(streamed: &str, event: &str) -> bool {
    let a = collapse_whitespace(streamed);
    let b = collapse_whitespace(event);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a.starts_with(&b) || b.starts_with(&a)
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn starts_markdown_block(line: &str) -> bool {
    let s = line.trim_start_matches([' ', '\t']);
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    match first {
        '#' => {
            let hashes = s.chars().take_while(|&c| c == '#').count();
            hashes <= 6 && s.chars().nth(hashes) == Some(' ')
        }
        '>' | '|' => true,
        '-' | '*' | '+' => chars.next() == Some(' '),
        '0'..='9' => {
            let rest = s.trim_start_matches(|c: char| c.is_ascii_digit());
            let mut rchars = rest.chars();
            matches!(rchars.next(), Some('.') | Some(')')) && rchars.next() == Some(' ')
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outgrows_caption_rules() {
        let at_limit = "a".repeat(MAX_CAPTION_CHARACTERS);
        assert!(!cc_chat_live_caption_outgrows(at_limit.clone()));
        assert!(cc_chat_live_caption_outgrows(format!("{at_limit}a")));
        assert!(!cc_chat_live_caption_outgrows(format!("  {at_limit}\n\n")));
        assert!(cc_chat_live_caption_outgrows("First.\n\nSecond.".into()));
        assert!(cc_chat_live_caption_outgrows(
            "Here:\n```swift\nlet x = 1".into()
        ));
        assert!(cc_chat_live_caption_outgrows(
            "Steps:\n- read\n- fix".into()
        ));
        assert!(cc_chat_live_caption_outgrows("1. Read the card".into()));
        assert!(cc_chat_live_caption_outgrows("## Plan".into()));
        assert!(cc_chat_live_caption_outgrows("| a | b |".into()));
        assert!(!cc_chat_live_caption_outgrows(
            "#123 is the culprit.".into()
        ));
        assert!(!cc_chat_live_caption_outgrows("-1 means no limit.".into()));
        assert!(!cc_chat_live_caption_outgrows(
            "2026 was a big year.".into()
        ));
    }

    #[test]
    fn stream_blocks_handles_reconnect_without_duplicating_opening() {
        let overlap = cc_chat_live_caption_stream_blocks(
            vec![],
            "Checking the code.".into(),
            Some("Checking the code.".into()),
        );
        assert_eq!(
            overlap,
            CcChatLiveStreamBlocks {
                settled: vec![],
                has_live: true
            }
        );

        let reconnected = cc_chat_live_caption_stream_blocks(
            vec![],
            "Running tests now.".into(),
            Some("Checking the code.".into()),
        );
        assert_eq!(
            reconnected,
            CcChatLiveStreamBlocks {
                settled: vec!["Checking the code.".into()],
                has_live: true
            }
        );
    }

    #[test]
    fn caption_narration_falls_back_for_bare_tag() {
        let parsed = cc_chat_live_caption_narration("Surprise: the runner resets.".into()).unwrap();
        assert_eq!(parsed.tag, Some(CcChatIntentTag::Surprise));

        let bare = cc_chat_live_caption_narration("Surprise:".into()).unwrap();
        assert_eq!(bare.tag, None);
        assert_eq!(bare.text, "Surprise:");
        assert_eq!(cc_chat_live_caption_narration(" \n ".into()), None);
    }
}
