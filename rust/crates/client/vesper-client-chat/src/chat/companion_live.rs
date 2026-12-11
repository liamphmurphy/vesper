//! Companion live-turn fallback polling and run-scoped stream resolution
//! (`CompanionChatLiveLogic.swift`).

use super::live_caption::{
    CcChatLiveStreamBlocks, CcChatLiveVoice, cc_chat_live_caption_stream_blocks,
    cc_chat_live_caption_voice,
};

#[uniffi::export]
pub fn cc_chat_companion_needs_fallback_refresh(
    is_running: bool,
    stream_attached: bool,
    last_event_at_secs: Option<f64>,
    now_secs: f64,
    quiet_after_secs: f64,
) -> bool {
    if !is_running {
        return false;
    }
    if !stream_attached {
        return true;
    }
    let Some(last) = last_event_at_secs else {
        return true;
    };
    (now_secs - last) >= quiet_after_secs
}

fn stream_matches_run(stream_run_id: &str, expected_run_id: Option<&str>) -> bool {
    if let Some(expected) = expected_run_id
        && !expected.is_empty()
        && !stream_run_id.is_empty()
        && stream_run_id != expected
    {
        return false;
    }
    true
}

#[uniffi::export]
pub fn cc_chat_companion_live_voice(
    has_stream: bool,
    stream_run_id: String,
    closed_segments: Vec<String>,
    live_text: String,
    run_id: Option<String>,
    confirmed_opening: Option<String>,
) -> CcChatLiveVoice {
    if !has_stream || !stream_matches_run(&stream_run_id, run_id.as_deref()) {
        return CcChatLiveVoice {
            settled_opening: None,
            settled_caption: None,
            settled_replies: Vec::new(),
            live: None,
        };
    }
    cc_chat_live_caption_voice(closed_segments, live_text, confirmed_opening)
}

#[uniffi::export]
pub fn cc_chat_companion_live_stream_blocks(
    has_stream: bool,
    stream_run_id: String,
    closed_segments: Vec<String>,
    live_text: String,
    run_id: Option<String>,
    confirmed_opening: Option<String>,
) -> CcChatLiveStreamBlocks {
    if !has_stream || !stream_matches_run(&stream_run_id, run_id.as_deref()) {
        return cc_chat_live_caption_stream_blocks(Vec::new(), String::new(), confirmed_opening);
    }
    cc_chat_live_caption_stream_blocks(closed_segments, live_text, confirmed_opening)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_refresh_checks_running_attached_and_quiet_window() {
        assert!(!cc_chat_companion_needs_fallback_refresh(
            false, false, None, 1000.0, 15.0
        ));
        assert!(cc_chat_companion_needs_fallback_refresh(
            true,
            false,
            Some(1000.0),
            1000.0,
            15.0
        ));
        assert!(!cc_chat_companion_needs_fallback_refresh(
            true,
            true,
            Some(997.0),
            1000.0,
            15.0
        ));
        assert!(cc_chat_companion_needs_fallback_refresh(
            true,
            true,
            Some(980.0),
            1000.0,
            15.0
        ));
    }

    #[test]
    fn ignores_stream_from_another_run() {
        let stale = cc_chat_companion_live_voice(
            true,
            "r-old".into(),
            vec![],
            "Old line".into(),
            Some("r-new".into()),
            None,
        );
        assert_eq!(stale.live, None);

        let blocks = cc_chat_companion_live_stream_blocks(
            true,
            "r-old".into(),
            vec![],
            "Old line".into(),
            Some("r-new".into()),
            Some("New opening".into()),
        );
        assert_eq!(blocks.settled, vec!["New opening"]);
        assert!(!blocks.has_live);
    }
}
