//! Decisions shared by the live helper protocol and the chat observer.
use serde_json::Value;
use std::time::Duration;
use vesper_client_chat::companion::{live_voice::*, live_voice_engine::*};

// A busy session is expected only after our own successful submit, while
// the helper is closed. A refresh is neither ready nor busy.
pub(super) fn session_allows(ready: bool, busy: bool, waiting: bool, blocked: bool) -> bool {
    !blocked && ((ready && !busy) || (waiting && busy))
}

pub(super) fn finish_revision(tick: &Value) -> Option<Option<u64>> {
    let silence = tick["silence"].as_str()?.parse::<f64>().ok()?;
    let revision = tick["revision"].as_str()?.parse().ok()?;
    let settled = tick["settled"].as_str()?.parse().ok()?;
    if !silence.is_finite() || silence < 0.0 {
        return None;
    }
    let action = lv_tick_decision(
        CcCompLiveVoicePhase::Listening,
        tick["tick"].as_str()?.into(),
        0.,
        silence,
        settled,
        0.,
        0.,
        false,
    )
    .action;
    Some((action == LvTickAction::EndUtterance).then_some(revision))
}

// A busy-to-idle transition alone can also mean cancellation or rejection.
// Require the exact new user turn and a fresh answer before reopening.
pub(super) fn reopen(
    previous: Option<&str>,
    spoken: &str,
    messages: &[vesper_app_core::ChatMessageItem],
) -> Option<Duration> {
    let [user, reply] = messages else { return None };
    if user.role != "user"
        || user.body_md != spoken
        || reply.role != "assistant"
        || reply.body_md.trim().is_empty()
        || reply.id.is_empty()
        || Some(reply.id.as_str()) == previous
    {
        return None;
    }
    let waiting = cc_comp_live_voice_turn_sent(cc_comp_live_voice_turn_send(
        cc_comp_live_voice_turn_new(),
        previous.map(str::to_owned),
    ));
    let phase = waiting.phase;
    let next = cc_comp_live_voice_turn_update(waiting, false, Some(reply.id.clone()), false, false);
    let decision = lv_reopen_decision(phase, next.phase, next.resume_cooldown, false, false);
    (decision.action == LvReopenAction::Schedule)
        .then(|| Duration::from_secs_f64(decision.delay_secs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn busy_or_blocked_sessions_never_capture() {
        assert!(session_allows(true, false, false, false));
        assert!(session_allows(false, true, true, false));
        assert!(!session_allows(false, true, false, false));
        assert!(!session_allows(false, false, true, false));
        assert!(!session_allows(true, false, false, true));
        assert!(!session_allows(false, true, true, true));
    }

    #[test]
    fn only_current_nonempty_speech_can_finish() {
        let mut tick = json!({"tick":"hello","revision":"17","silence":"0.8","settled":"true"});
        assert_eq!(finish_revision(&tick), Some(Some(17)));
        tick["settled"] = json!("false");
        assert_eq!(finish_revision(&tick), Some(None));
        tick["silence"] = json!("1.3");
        assert_eq!(finish_revision(&tick), Some(Some(17)));
        tick["tick"] = json!(" ");
        assert_eq!(finish_revision(&tick), Some(None));
        tick["silence"] = json!("NaN");
        assert_eq!(finish_revision(&tick), None);
        assert_eq!(finish_revision(&json!({"text":"late"})), None);
    }
    #[test]
    fn no_reopen_after_unanswered_replaced_or_intervening_turn() {
        let mut messages: Vec<vesper_app_core::ChatMessageItem> = serde_json::from_value(json!([
            {"id":"u","role":"user","body_md":"hello","created_at":""},
            {"id":"a","role":"assistant","body_md":"hi","created_at":""}
        ]))
        .unwrap();
        assert!(reopen(None, "hello", &messages).is_some());
        assert!(reopen(Some("a"), "hello", &messages).is_none());
        assert!(reopen(None, "hello", &messages[..1]).is_none());
        assert!(reopen(None, "other", &messages).is_none());
        messages.push(messages[0].clone());
        assert!(reopen(None, "hello", &messages).is_none());
    }
}
