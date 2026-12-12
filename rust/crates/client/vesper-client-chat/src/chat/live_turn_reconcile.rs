//! Live-turn stream reconciliation shared between macOS (`ChatTranscriptView.swift`)
//! and iOS (`ChatDetailView.swift`).
//!
//! Keeps the live turn identity anchored across the brief handoff window where `getChat`
//! flips `state == .idle` before `listChatMessages` finishes delivering the persisted reply.

use vesper_client_store::chat_stream::stream_store::cs_should_keep_live_turn_mounted;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ChHeldLiveTurn {
    pub chat_id: String,
    pub run_id: Option<String>,
    pub since: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ChQueryFreshness {
    pub has_data: bool,
    pub is_from_cache: bool,
    pub is_invalidated: bool,
    pub is_fetching: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ChLiveTurnIdentity {
    pub effective_live_run_id: Option<String>,
    pub effective_live_since: Option<String>,
    pub was_showing_live_turn: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ChLiveTurnReconcileInput {
    pub chat_id: String,
    pub is_running: bool,
    pub session_run_id: Option<String>,
    pub session_message_count: i64,
    pub loaded_message_count: i64,
    pub messages_has_more: bool,
    pub live_since: Option<String>,
    pub session_freshness: ChQueryFreshness,
    pub messages_freshness: ChQueryFreshness,
    pub held: Option<ChHeldLiveTurn>,
    pub active_stream_run_id: Option<String>,
    pub has_active_stream: bool,
    pub stream_superseded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ChLiveTurnReconcileResult {
    pub session_authoritative: bool,
    pub messages_authoritative: bool,
    pub effective_live_run_id: Option<String>,
    pub effective_live_since: Option<String>,
    pub has_matching_stream: bool,
    pub show_live_turn: bool,
    pub next_held: Option<ChHeldLiveTurn>,
}

fn is_fresh_authoritative(f: ChQueryFreshness) -> bool {
    f.has_data && !f.is_from_cache && !f.is_invalidated && !f.is_fetching
}

/// Resolves the effective live turn `run_id` and `since` timestamp from the current session
/// and any held live turn anchor for `chat_id`.
#[uniffi::export]
pub fn ch_resolve_live_turn_identity(
    chat_id: String,
    is_running: bool,
    session_run_id: Option<String>,
    live_since: Option<String>,
    held: Option<ChHeldLiveTurn>,
) -> ChLiveTurnIdentity {
    let held_matches = held.as_ref().is_some_and(|h| h.chat_id == chat_id);
    let effective_live_run_id = if is_running {
        session_run_id
    } else if held_matches {
        held.as_ref()
            .and_then(|h| h.run_id.clone())
            .or(session_run_id)
    } else {
        session_run_id
    };
    let effective_live_since = if is_running {
        live_since
    } else if held_matches {
        held.as_ref().and_then(|h| h.since.clone()).or(live_since)
    } else {
        live_since
    };
    ChLiveTurnIdentity {
        effective_live_run_id,
        effective_live_since,
        was_showing_live_turn: held_matches,
    }
}

/// Reconciles live-turn visibility, query authoritativeness, stream matching, and the next
/// `ChHeldLiveTurn` anchor in a single coarse FFI call.
#[uniffi::export]
pub fn ch_reconcile_live_turn(input: ChLiveTurnReconcileInput) -> ChLiveTurnReconcileResult {
    let session_authoritative = is_fresh_authoritative(input.session_freshness);
    let messages_authoritative = is_fresh_authoritative(input.messages_freshness)
        && (input.messages_has_more || input.session_message_count <= input.loaded_message_count);

    let identity = ch_resolve_live_turn_identity(
        input.chat_id.clone(),
        input.is_running,
        input.session_run_id.clone(),
        input.live_since.clone(),
        input.held.clone(),
    );

    let has_matching_stream = if !input.has_active_stream {
        false
    } else {
        match (
            identity.effective_live_run_id.as_deref(),
            input.active_stream_run_id.as_deref(),
        ) {
            (Some(eff), Some(stream)) if !eff.is_empty() && !stream.is_empty() => eff == stream,
            _ => true,
        }
    };

    let show_live_turn = if input.is_running {
        true
    } else {
        cs_should_keep_live_turn_mounted(
            false,
            identity.was_showing_live_turn,
            has_matching_stream,
            input.stream_superseded,
            messages_authoritative,
        )
    };

    let next_held = if input.is_running {
        Some(ChHeldLiveTurn {
            chat_id: input.chat_id,
            run_id: input.session_run_id,
            since: input.live_since,
        })
    } else if !show_live_turn {
        None
    } else {
        input.held
    };

    ChLiveTurnReconcileResult {
        session_authoritative,
        messages_authoritative,
        effective_live_run_id: identity.effective_live_run_id,
        effective_live_since: identity.effective_live_since,
        has_matching_stream,
        show_live_turn,
        next_held,
    }
}

/// Builds a stable change-detection key for SwiftUI `.onChange` live-turn reconciliation.
#[allow(clippy::too_many_arguments)]
#[uniffi::export]
pub fn ch_live_turn_reconcile_key(
    chat_id: String,
    session_state: String,
    run_id: String,
    message_count: i64,
    last_message_id: String,
    last_message_body_len: i64,
    show_live_turn: bool,
    session_authoritative: bool,
    messages_authoritative: bool,
) -> String {
    format!(
        "{chat_id}|{session_state}|{run_id}|{message_count}|{last_message_id}|{last_message_body_len}|{show_live_turn}|{session_authoritative}|{messages_authoritative}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> ChQueryFreshness {
        ChQueryFreshness {
            has_data: true,
            is_from_cache: false,
            is_invalidated: false,
            is_fetching: false,
        }
    }

    fn stale() -> ChQueryFreshness {
        ChQueryFreshness {
            has_data: true,
            is_from_cache: false,
            is_invalidated: true,
            is_fetching: false,
        }
    }

    #[test]
    fn running_turn_anchors_held_live_turn_and_mounts() {
        let res = ch_reconcile_live_turn(ChLiveTurnReconcileInput {
            chat_id: "c1".into(),
            is_running: true,
            session_run_id: Some("r1".into()),
            session_message_count: 5,
            loaded_message_count: 5,
            messages_has_more: false,
            live_since: Some("2026-01-01T00:00:00Z".into()),
            session_freshness: fresh(),
            messages_freshness: fresh(),
            held: None,
            active_stream_run_id: None,
            has_active_stream: false,
            stream_superseded: false,
        });
        assert!(res.show_live_turn);
        assert!(res.session_authoritative);
        assert!(res.messages_authoritative);
        assert_eq!(res.effective_live_run_id.as_deref(), Some("r1"));
        assert_eq!(
            res.next_held,
            Some(ChHeldLiveTurn {
                chat_id: "c1".into(),
                run_id: Some("r1".into()),
                since: Some("2026-01-01T00:00:00Z".into()),
            })
        );
    }

    #[test]
    fn idle_handoff_keeps_live_turn_mounted_until_messages_authoritative() {
        let held = Some(ChHeldLiveTurn {
            chat_id: "c1".into(),
            run_id: Some("r1".into()),
            since: Some("t0".into()),
        });
        // Session flipped idle, messages still fetching/stale -> keep mounted and keep held.
        let res = ch_reconcile_live_turn(ChLiveTurnReconcileInput {
            chat_id: "c1".into(),
            is_running: false,
            session_run_id: None,
            session_message_count: 6,
            loaded_message_count: 5,
            messages_has_more: false,
            live_since: None,
            session_freshness: fresh(),
            messages_freshness: stale(),
            held: held.clone(),
            active_stream_run_id: Some("r1".into()),
            has_active_stream: true,
            stream_superseded: false,
        });
        assert!(!res.messages_authoritative);
        assert!(res.has_matching_stream);
        assert!(res.show_live_turn);
        assert_eq!(res.effective_live_run_id.as_deref(), Some("r1"));
        assert_eq!(res.effective_live_since.as_deref(), Some("t0"));
        assert_eq!(res.next_held, held);
    }

    #[test]
    fn idle_handoff_unmounts_and_clears_held_when_superseded() {
        let held = Some(ChHeldLiveTurn {
            chat_id: "c1".into(),
            run_id: Some("r1".into()),
            since: Some("t0".into()),
        });
        let res = ch_reconcile_live_turn(ChLiveTurnReconcileInput {
            chat_id: "c1".into(),
            is_running: false,
            session_run_id: None,
            session_message_count: 6,
            loaded_message_count: 6,
            messages_has_more: false,
            live_since: None,
            session_freshness: fresh(),
            messages_freshness: fresh(),
            held,
            active_stream_run_id: Some("r1".into()),
            has_active_stream: true,
            stream_superseded: true,
        });
        assert!(res.messages_authoritative);
        assert!(!res.show_live_turn);
        assert_eq!(res.next_held, None);
    }

    #[test]
    fn mismatched_stream_run_id_is_not_matching() {
        let res = ch_reconcile_live_turn(ChLiveTurnReconcileInput {
            chat_id: "c1".into(),
            is_running: false,
            session_run_id: Some("r2".into()),
            session_message_count: 6,
            loaded_message_count: 6,
            messages_has_more: false,
            live_since: None,
            session_freshness: fresh(),
            messages_freshness: fresh(),
            held: None,
            active_stream_run_id: Some("r1".into()),
            has_active_stream: true,
            stream_superseded: false,
        });
        assert!(!res.has_matching_stream);
        assert!(!res.show_live_turn);
    }

    #[test]
    fn reconcile_key_formats_deterministically() {
        let key = ch_live_turn_reconcile_key(
            "c1".into(),
            "idle".into(),
            "r1".into(),
            10,
            "m10".into(),
            42,
            false,
            true,
            true,
        );
        assert_eq!(key, "c1|idle|r1|10|m10|42|false|true|true");
    }
}
