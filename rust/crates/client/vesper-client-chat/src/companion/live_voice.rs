//! Full-duplex Live Voice barge-in detection and turn-taking state machine
//! (`LiveVoiceBargeIn.swift` and `LiveVoiceTurn.swift`).

pub const BARGE_IN_MINIMUM_WORDS: i64 = 2;
pub const BARGE_IN_MINIMUM_LEVEL: f32 = 0.35;

pub const END_OF_SETTLED_UTTERANCE_SECS: f64 = 0.7;
pub const END_OF_UTTERANCE_SECS: f64 = 1.2;
pub const SPEAKER_ECHO_COOLDOWN_SECS: f64 = 0.35;
pub const IDLE_TURN_COOLDOWN_SECS: f64 = 0.45;
pub const SILENT_REPLY_COOLDOWN_SECS: f64 = 0.15;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompLiveVoicePhase {
    Listening,
    Sending,
    Waiting,
    Replying,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcCompLiveVoiceTurnState {
    pub phase: CcCompLiveVoicePhase,
    pub resume_cooldown: f64,
    pub reply_at_send: Option<String>,
    pub latest_reply_id: Option<String>,
    pub interrupted_reply_id: Option<String>,
    pub saw_busy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompLiveVoiceRevealSlice {
    pub text: String,
    pub done: bool,
}

// MARK: - Barge-In

#[uniffi::export]
pub fn cc_comp_live_voice_barge_in_words(transcript: String) -> i64 {
    transcript
        .split(|c: char| c.is_whitespace())
        .filter(|tok| tok.chars().any(|c| c.is_alphanumeric()))
        .count() as i64
}

#[uniffi::export]
pub fn cc_comp_live_voice_barge_in_should_interrupt(transcript: String, peak_level: f32) -> bool {
    if peak_level < BARGE_IN_MINIMUM_LEVEL {
        return false;
    }
    cc_comp_live_voice_barge_in_words(transcript) >= BARGE_IN_MINIMUM_WORDS
}

// MARK: - Turn-Taking

#[uniffi::export]
pub fn cc_comp_live_voice_utterance_ended(
    transcript: String,
    last_change_epoch_secs: f64,
    now_epoch_secs: f64,
    settled: bool,
) -> bool {
    let silence = if settled {
        END_OF_SETTLED_UTTERANCE_SECS
    } else {
        END_OF_UTTERANCE_SECS
    };
    !transcript.trim().is_empty() && (now_epoch_secs - last_change_epoch_secs) >= silence
}

#[uniffi::export]
pub fn cc_comp_live_voice_reveal_slice(text: String, words: i64) -> CcCompLiveVoiceRevealSlice {
    let mut remaining = words.max(0);
    let mut byte_idx = 0usize;
    let mut in_word = false;

    for (idx, ch) in text.char_indices() {
        let space = ch.is_whitespace();
        if space && in_word {
            remaining -= 1;
            in_word = false;
            if remaining < 0 {
                byte_idx = idx;
                break;
            }
        } else if !space && !in_word {
            if remaining == 0 {
                byte_idx = idx;
                break;
            }
            in_word = true;
        }
        byte_idx = idx + ch.len_utf8();
    }

    if byte_idx >= text.len() || text[byte_idx..].chars().all(|c| c.is_whitespace()) {
        CcCompLiveVoiceRevealSlice { text, done: true }
    } else {
        CcCompLiveVoiceRevealSlice {
            text: text[..byte_idx].to_string(),
            done: false,
        }
    }
}

#[uniffi::export]
pub fn cc_comp_live_voice_turn_new() -> CcCompLiveVoiceTurnState {
    CcCompLiveVoiceTurnState {
        phase: CcCompLiveVoicePhase::Listening,
        resume_cooldown: 0.0,
        reply_at_send: None,
        latest_reply_id: None,
        interrupted_reply_id: None,
        saw_busy: false,
    }
}

#[uniffi::export]
pub fn cc_comp_live_voice_turn_send(
    mut state: CcCompLiveVoiceTurnState,
    last_reply_id: Option<String>,
) -> CcCompLiveVoiceTurnState {
    if state.phase != CcCompLiveVoicePhase::Listening {
        return state;
    }
    state.phase = CcCompLiveVoicePhase::Sending;
    state.resume_cooldown = 0.0;
    state.reply_at_send = last_reply_id.clone();
    state.latest_reply_id = last_reply_id;
    state.interrupted_reply_id = None;
    state.saw_busy = false;
    state
}

#[uniffi::export]
pub fn cc_comp_live_voice_turn_sent(
    mut state: CcCompLiveVoiceTurnState,
) -> CcCompLiveVoiceTurnState {
    if state.phase != CcCompLiveVoicePhase::Sending {
        return state;
    }
    state.phase = CcCompLiveVoicePhase::Waiting;
    state
}

#[uniffi::export]
pub fn cc_comp_live_voice_turn_send_failed(
    mut state: CcCompLiveVoiceTurnState,
) -> CcCompLiveVoiceTurnState {
    if state.phase != CcCompLiveVoicePhase::Sending {
        return state;
    }
    state.resume_cooldown = 0.0;
    state.phase = CcCompLiveVoicePhase::Listening;
    state
}

#[uniffi::export]
pub fn cc_comp_live_voice_turn_interrupt(
    mut state: CcCompLiveVoiceTurnState,
) -> CcCompLiveVoiceTurnState {
    state.resume_cooldown = 0.0;
    state.interrupted_reply_id = state.latest_reply_id.clone();
    state.phase = CcCompLiveVoicePhase::Listening;
    state
}

#[uniffi::export]
pub fn cc_comp_live_voice_turn_update(
    mut state: CcCompLiveVoiceTurnState,
    turn_running: bool,
    last_reply_id: Option<String>,
    revealing: bool,
    speaking: bool,
) -> CcCompLiveVoiceTurnState {
    state.latest_reply_id = last_reply_id.clone();
    if state.phase == CcCompLiveVoicePhase::Listening {
        if (revealing || speaking) && last_reply_id != state.interrupted_reply_id {
            state.resume_cooldown = 0.0;
            state.saw_busy = true;
            state.phase = CcCompLiveVoicePhase::Replying;
        }
        return state;
    }
    if state.phase != CcCompLiveVoicePhase::Waiting && state.phase != CcCompLiveVoicePhase::Replying
    {
        return state;
    }
    let prev = state.phase;
    if turn_running || revealing || speaking {
        state.saw_busy = true;
    }
    let answered = last_reply_id.is_some() && last_reply_id != state.reply_at_send;
    if !turn_running && !revealing && !speaking && (answered || state.saw_busy) {
        if prev == CcCompLiveVoicePhase::Replying {
            state.resume_cooldown = SPEAKER_ECHO_COOLDOWN_SECS;
        } else if answered {
            state.resume_cooldown = SILENT_REPLY_COOLDOWN_SECS;
        } else {
            state.resume_cooldown = IDLE_TURN_COOLDOWN_SECS;
        }
        state.phase = CcCompLiveVoicePhase::Listening;
    } else {
        state.resume_cooldown = 0.0;
        state.phase = if revealing || speaking {
            CcCompLiveVoicePhase::Replying
        } else {
            CcCompLiveVoicePhase::Waiting
        };
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn barge_in_requires_two_words_and_minimum_level() {
        assert!(cc_comp_live_voice_barge_in_should_interrupt(
            "wait, stop".to_string(),
            0.6
        ));
        assert!(!cc_comp_live_voice_barge_in_should_interrupt(
            "the".to_string(),
            0.9
        ));
        assert!(!cc_comp_live_voice_barge_in_should_interrupt(
            "hold on there".to_string(),
            BARGE_IN_MINIMUM_LEVEL - 0.01
        ));
        assert!(cc_comp_live_voice_barge_in_should_interrupt(
            "hold on there".to_string(),
            BARGE_IN_MINIMUM_LEVEL
        ));
        assert_eq!(
            cc_comp_live_voice_barge_in_words("  um …  -  ".to_string()),
            1
        );
        assert_eq!(
            cc_comp_live_voice_barge_in_words("set 2 timers".to_string()),
            3
        );
    }

    #[test]
    fn utterance_ended_and_reveal_slice() {
        assert!(!cc_comp_live_voice_utterance_ended(
            "  ".to_string(),
            1000.0,
            1010.0,
            true
        ));
        assert!(cc_comp_live_voice_utterance_ended(
            "hello".to_string(),
            1000.0,
            1000.0 + END_OF_SETTLED_UTTERANCE_SECS,
            true
        ));
        let between = 1000.0 + (END_OF_SETTLED_UTTERANCE_SECS + END_OF_UTTERANCE_SECS) / 2.0;
        assert!(cc_comp_live_voice_utterance_ended(
            "I think".to_string(),
            1000.0,
            between,
            true
        ));
        assert!(!cc_comp_live_voice_utterance_ended(
            "I think".to_string(),
            1000.0,
            between,
            false
        ));

        let text = "One two three four five.".to_string();
        assert_eq!(
            cc_comp_live_voice_reveal_slice(text.clone(), -1),
            CcCompLiveVoiceRevealSlice {
                text: String::new(),
                done: false
            }
        );
        assert_eq!(
            cc_comp_live_voice_reveal_slice(text.clone(), 2),
            CcCompLiveVoiceRevealSlice {
                text: "One two ".to_string(),
                done: false
            }
        );
        assert_eq!(
            cc_comp_live_voice_reveal_slice(text.clone(), 5),
            CcCompLiveVoiceRevealSlice { text, done: true }
        );
    }

    #[test]
    fn turn_state_machine_handles_reply_interrupt_and_cooldowns() {
        let mut s = cc_comp_live_voice_turn_new();
        s = cc_comp_live_voice_turn_send(s, Some("r1".to_string()));
        assert_eq!(s.phase, CcCompLiveVoicePhase::Sending);
        s = cc_comp_live_voice_turn_sent(s);
        assert_eq!(s.phase, CcCompLiveVoicePhase::Waiting);

        // Simulated race: new reply arrives before reveal starts -> silentReplyCooldown.
        s = cc_comp_live_voice_turn_update(s, false, Some("r2".to_string()), false, false);
        assert_eq!(s.phase, CcCompLiveVoicePhase::Listening);
        assert_eq!(s.resume_cooldown, SILENT_REPLY_COOLDOWN_SECS);

        // Reveal/speech starts -> snaps back to Replying.
        s = cc_comp_live_voice_turn_update(s, false, Some("r2".to_string()), true, true);
        assert_eq!(s.phase, CcCompLiveVoicePhase::Replying);

        // Speech ends -> speakerEchoCooldown.
        s = cc_comp_live_voice_turn_update(s, false, Some("r2".to_string()), false, false);
        assert_eq!(s.phase, CcCompLiveVoicePhase::Listening);
        assert_eq!(s.resume_cooldown, SPEAKER_ECHO_COOLDOWN_SECS);

        // Interrupt stays listening for interrupted reply, but closes mic for a newer reply.
        s = cc_comp_live_voice_turn_send(s, Some("r2".to_string()));
        s = cc_comp_live_voice_turn_sent(s);
        s = cc_comp_live_voice_turn_update(s, false, Some("r3".to_string()), true, true);
        s = cc_comp_live_voice_turn_interrupt(s);
        assert_eq!(s.phase, CcCompLiveVoicePhase::Listening);
        assert_eq!(s.resume_cooldown, 0.0);
        s = cc_comp_live_voice_turn_update(s, false, Some("r3".to_string()), true, false);
        assert_eq!(s.phase, CcCompLiveVoicePhase::Listening);
        s = cc_comp_live_voice_turn_update(s, false, Some("r4".to_string()), true, true);
        assert_eq!(s.phase, CcCompLiveVoicePhase::Replying);
    }

    #[test]
    fn idle_turn_uses_idle_cooldown() {
        let mut s = cc_comp_live_voice_turn_new();
        s = cc_comp_live_voice_turn_send(s, Some("r1".to_string()));
        s = cc_comp_live_voice_turn_sent(s);
        s = cc_comp_live_voice_turn_update(s, true, Some("r1".to_string()), false, false);
        s = cc_comp_live_voice_turn_update(s, false, Some("r1".to_string()), false, false);
        assert_eq!(s.phase, CcCompLiveVoicePhase::Listening);
        assert_eq!(s.resume_cooldown, IDLE_TURN_COOLDOWN_SECS);
    }
}
