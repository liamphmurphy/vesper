//! Pre-voicing a Live Voice turn's reply. Partial port of
//! `server/internal/runner/presynth.go`.
//!
//! Go's `preSynthesizeReply` starts voicing a spoken turn's reply through
//! the speech broker as soon as it is stored, so the client's speech
//! request (made once it sees the reply) joins audio already on its way.
//! Ported here: its own checks (a spoken turn with a speaking persona).
//! Left behind the [`ReplyVoicer`] stand-in on `Runner::reply_voicer`
//! (declared in `chat.rs`, which calls this): reading the persona's voice
//! settings, `speech.Speakable`, resolving the speech provider
//! (`media.Service.ResolveSpeech`) and `speech.Broker.Start`, because the
//! speech and media domains aren't ported to Rust. Without a voicer a
//! spoken reply is voiced when the client asks, as in Go without a broker.

use uuid::Uuid;

use super::chat::ReplyVoicer;
use crate::store::models::RunTurn;

/// Starts voicing the stored reply `body` of `turn` when it was spoken and
/// has a speaking persona (Go `preSynthesizeReply`). It runs inside the
/// turn's transaction, so the voicer only starts the work. Typed turns are
/// left alone: they're voiced, if at all, when someone asks.
pub fn pre_synthesize_reply(
    voicer: Option<&dyn ReplyVoicer>,
    turn: &RunTurn,
    speaker: Option<Uuid>,
    workspace_id: Uuid,
    user_id: Uuid,
    body: &str,
) {
    let Some(voicer) = voicer else { return };
    if !turn.spoken {
        return;
    }
    let Some(persona) = speaker else { return };
    voicer.pre_synthesize(workspace_id, user_id, persona, body);
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct Spy(Mutex<Vec<(Uuid, String)>>);

    impl ReplyVoicer for Spy {
        fn pre_synthesize(&self, _ws: Uuid, _user: Uuid, persona: Uuid, body: &str) {
            self.0.lock().unwrap().push((persona, body.to_string()));
        }
    }

    fn turn(spoken: bool) -> RunTurn {
        RunTurn {
            id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            seq: 1,
            trigger: "message".into(),
            input_message: String::new(),
            started_at: chrono::Utc::now(),
            ended_at: None,
            exit_code: None,
            status: "running".into(),
            process_started_at: None,
            log_key: None,
            usage: serde_json::json!({}),
            effort: None,
            effort_level: None,
            effort_reasons: Vec::new(),
            execution_token: None,
            execution_expires_at: None,
            spoken,
        }
    }

    // Go TestOnlySpokenTurnsPreSynthesizeTheirWholeReply, at the voicer's
    // boundary: only a spoken turn with a speaker starts voicing, with its
    // whole reply.
    #[test]
    fn only_spoken_turns_with_a_speaker_are_voiced() {
        let spy = Spy::default();
        let (ws, user, persona) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let reply = "First sentence. Second sentence.";
        pre_synthesize_reply(Some(&spy), &turn(false), Some(persona), ws, user, reply);
        pre_synthesize_reply(Some(&spy), &turn(true), None, ws, user, reply);
        pre_synthesize_reply(None, &turn(true), Some(persona), ws, user, reply);
        assert!(spy.0.lock().unwrap().is_empty());
        pre_synthesize_reply(Some(&spy), &turn(true), Some(persona), ws, user, reply);
        assert_eq!(*spy.0.lock().unwrap(), vec![(persona, reply.to_string())]);
    }
}
