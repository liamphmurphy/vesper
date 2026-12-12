//! Local-runner lease coordinator for `vesper serve` <-> `vesper-tui --local`.
//!
//! Lives in `vesper-realtime` (Layer 1) so `vesper-http` can bridge WebSocket
//! sessions without touching `vesper-runner` while Phase 1 wraps up. Once
//! Phase 3b wires `vesper-runner`'s microVM claim loop, it checks
//! [`LocalLeaseCoordinator::has_active_lease`] before claiming a queued turn.
//!
//! Invariants enforced here (from `Architecture/Go server to Rust migration plan`):
//! 1. **Exclusive per-chat lease:** at most one active local runner holds a
//!    chat's lease at a time; expired leases are evicted before granting a new one.
//! 2. **Atomic turn binding:** [`LocalLeaseCoordinator::accept_turn`] binds a
//!    `turn_id` to one active `lease_id` so no two runners can execute it.
//! 3. **Idempotent event ingestion:** [`LocalLeaseCoordinator::record_turn_events`]
//!    tracks the highest accepted `seq` per turn; duplicate/replayed batches are
//!    acknowledged without double-publishing to [`Hub`].
//! 4. **Clean disconnect / TTL expiry:** dropping or expiring a lease releases
//!    the chat and reports any orphaned active turns so callers can mark them
//!    interrupted.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use serde_json::value::RawValue;
use tokio::sync::mpsc;
use uuid::Uuid;
use vesper_proto::events::{CHAT_DELTA_TYPE, ChatDeltaEvent, RUN_EVENT_TYPE, RunEventPush};
use vesper_proto::local_runner::{
    DEFAULT_LEASE_TTL_SECS, RunnerTurnEvent, RunnerTurnUsage, ServerFrame, TurnOfferPayload,
};

use crate::hub::Hub;

/// Metadata supplied by a local runner on registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalRunnerInfo {
    pub runner_id: String,
    pub cwd: String,
    pub git_root: Option<String>,
    pub hostname: String,
    pub backends: Vec<String>,
}

/// Snapshot of an active lease for inspection/API status responses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseSnapshot {
    pub lease_id: String,
    pub chat_id: Uuid,
    pub info: LocalRunnerInfo,
    pub ttl_sec: u64,
    pub active_turns: Vec<String>,
}

/// Result of registering a local runner for a chat.
pub struct LeaseHandle {
    pub lease_id: String,
    pub ttl_sec: u64,
    pub rx: mpsc::Receiver<ServerFrame>,
}

/// Outcome of recording a `TurnEvents` batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventsIngestOutcome {
    pub accepted: bool,
    pub seq: u64,
}

/// Outcome of completing a turn.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnCompletion {
    pub chat_id: Uuid,
    pub turn_id: String,
    pub session_id: Option<String>,
    pub usage: RunnerTurnUsage,
    pub final_text: String,
    pub error: Option<String>,
}

/// Errors returned by [`LocalLeaseCoordinator`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LeaseError {
    #[error("chat {0} already has an active local runner lease")]
    AlreadyLeased(Uuid),
    #[error("lease {0} is unknown or expired")]
    InvalidLease(String),
    #[error("no active local runner lease for chat {0}")]
    NoActiveLease(Uuid),
    #[error("turn {0} is already claimed by another runner")]
    TurnAlreadyClaimed(String),
    #[error("local runner channel closed for chat {0}")]
    ChannelClosed(Uuid),
}

struct LeaseEntry {
    lease_id: String,
    info: LocalRunnerInfo,
    expires_at: Instant,
    tx: mpsc::Sender<ServerFrame>,
    /// Turns offered or accepted under this lease -> highest accepted seq (0 = none yet).
    turns: HashMap<String, TurnSlot>,
}

#[derive(Debug, Clone)]
struct TurnSlot {
    accepted: bool,
    last_seq: u64,
}

#[derive(Default)]
struct State {
    leases: HashMap<Uuid, LeaseEntry>,
    /// Global turn -> owning lease_id map so two leases can never double-claim a turn.
    turn_owners: HashMap<String, (Uuid, String)>,
}

/// Thread-safe, lock-disciplined coordinator for attached `vesper-tui --local`
/// sessions. Never holds its mutex across `.await`.
#[derive(Clone)]
pub struct LocalLeaseCoordinator {
    state: Arc<Mutex<State>>,
    ttl: Duration,
}

impl Default for LocalLeaseCoordinator {
    fn default() -> Self {
        Self::new(Duration::from_secs(DEFAULT_LEASE_TTL_SECS))
    }
}

impl LocalLeaseCoordinator {
    pub fn new(ttl: Duration) -> Self {
        Self {
            state: Arc::new(Mutex::new(State::default())),
            ttl,
        }
    }

    pub fn ttl_secs(&self) -> u64 {
        self.ttl.as_secs().max(1)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        match self.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Evicts any expired leases and returns `(chat_id, orphaned_turn_ids)`.
    pub fn reap_expired(&self) -> Vec<(Uuid, Vec<String>)> {
        let now = Instant::now();
        let mut guard = self.lock();
        let expired: Vec<Uuid> = guard
            .leases
            .iter()
            .filter_map(|(chat_id, entry)| (entry.expires_at <= now).then_some(*chat_id))
            .collect();
        let mut orphaned = Vec::new();
        for chat_id in expired {
            if let Some(entry) = guard.leases.remove(&chat_id) {
                let turns: Vec<String> = entry.turns.into_keys().collect();
                for t in &turns {
                    guard.turn_owners.remove(t);
                }
                orphaned.push((chat_id, turns));
            }
        }
        orphaned
    }

    /// Grants an exclusive lease for `chat_id`. If an expired lease exists, it
    /// is evicted first. If the same `runner_id` reconnects, its previous lease
    /// is replaced cleanly.
    pub fn register(
        &self,
        chat_id: Uuid,
        info: LocalRunnerInfo,
    ) -> Result<LeaseHandle, LeaseError> {
        let now = Instant::now();
        let mut guard = self.lock();
        if let Some(existing) = guard.leases.get(&chat_id) {
            if existing.expires_at > now && existing.info.runner_id != info.runner_id {
                return Err(LeaseError::AlreadyLeased(chat_id));
            }
            if let Some(old) = guard.leases.remove(&chat_id) {
                for t in old.turns.keys() {
                    guard.turn_owners.remove(t);
                }
            }
        }

        let lease_id = format!("lease_{}", Uuid::now_v7());
        let (tx, rx) = mpsc::channel(64);
        let ttl_sec = self.ttl_secs();
        guard.leases.insert(
            chat_id,
            LeaseEntry {
                lease_id: lease_id.clone(),
                info,
                expires_at: now + self.ttl,
                tx,
                turns: HashMap::new(),
            },
        );
        Ok(LeaseHandle {
            lease_id,
            ttl_sec,
            rx,
        })
    }

    /// Renews a lease's TTL.
    pub fn heartbeat(&self, chat_id: Uuid, lease_id: &str) -> Result<u64, LeaseError> {
        let now = Instant::now();
        let mut guard = self.lock();
        let Some(entry) = guard.leases.get_mut(&chat_id) else {
            return Err(LeaseError::InvalidLease(lease_id.to_owned()));
        };
        if entry.lease_id != lease_id || entry.expires_at <= now {
            return Err(LeaseError::InvalidLease(lease_id.to_owned()));
        }
        entry.expires_at = now + self.ttl;
        Ok(self.ttl_secs())
    }

    /// Releases a lease on clean disconnect and returns any in-flight turns
    /// that were still open under it.
    pub fn unregister(&self, chat_id: Uuid, lease_id: &str) -> Vec<String> {
        let mut guard = self.lock();
        let matches = guard
            .leases
            .get(&chat_id)
            .is_some_and(|e| e.lease_id == lease_id);
        if !matches {
            return Vec::new();
        }
        if let Some(entry) = guard.leases.remove(&chat_id) {
            let turns: Vec<String> = entry.turns.into_keys().collect();
            for t in &turns {
                guard.turn_owners.remove(t);
            }
            turns
        } else {
            Vec::new()
        }
    }

    /// Returns whether `chat_id` currently has a non-expired local runner lease.
    pub fn has_active_lease(&self, chat_id: Uuid) -> bool {
        let now = Instant::now();
        let guard = self.lock();
        guard
            .leases
            .get(&chat_id)
            .is_some_and(|e| e.expires_at > now)
    }

    /// Snapshot of the active lease for `chat_id`, if any.
    pub fn snapshot(&self, chat_id: Uuid) -> Option<LeaseSnapshot> {
        let now = Instant::now();
        let guard = self.lock();
        let entry = guard.leases.get(&chat_id)?;
        if entry.expires_at <= now {
            return None;
        }
        Some(LeaseSnapshot {
            lease_id: entry.lease_id.clone(),
            chat_id,
            info: entry.info.clone(),
            ttl_sec: self.ttl_secs(),
            active_turns: entry.turns.keys().cloned().collect(),
        })
    }

    /// Sends a [`ServerFrame::TurnOffer`] to the active local runner for `chat_id`.
    pub async fn offer_turn(
        &self,
        chat_id: Uuid,
        offer: TurnOfferPayload,
    ) -> Result<(), LeaseError> {
        let tx = {
            let now = Instant::now();
            let mut guard = self.lock();
            if guard.turn_owners.contains_key(&offer.turn_id) {
                return Err(LeaseError::TurnAlreadyClaimed(offer.turn_id));
            }
            let Some(entry) = guard.leases.get_mut(&chat_id) else {
                return Err(LeaseError::NoActiveLease(chat_id));
            };
            if entry.expires_at <= now {
                return Err(LeaseError::NoActiveLease(chat_id));
            }
            entry.turns.insert(
                offer.turn_id.clone(),
                TurnSlot {
                    accepted: false,
                    last_seq: 0,
                },
            );
            let tx = entry.tx.clone();
            let lease_id = entry.lease_id.clone();
            guard
                .turn_owners
                .insert(offer.turn_id.clone(), (chat_id, lease_id));
            tx
        };
        tx.send(ServerFrame::TurnOffer(offer))
            .await
            .map_err(|_| LeaseError::ChannelClosed(chat_id))
    }

    /// Atomically transitions a turn to accepted under `lease_id`.
    pub fn accept_turn(
        &self,
        chat_id: Uuid,
        lease_id: &str,
        turn_id: &str,
    ) -> Result<(), LeaseError> {
        let now = Instant::now();
        let mut guard = self.lock();
        if let Some((owner_chat, owner_lease)) = guard.turn_owners.get(turn_id)
            && (*owner_chat != chat_id || owner_lease != lease_id)
        {
            return Err(LeaseError::TurnAlreadyClaimed(turn_id.to_owned()));
        }
        let Some(entry) = guard.leases.get_mut(&chat_id) else {
            return Err(LeaseError::InvalidLease(lease_id.to_owned()));
        };
        if entry.lease_id != lease_id || entry.expires_at <= now {
            return Err(LeaseError::InvalidLease(lease_id.to_owned()));
        }
        entry.expires_at = now + self.ttl;
        let slot = entry.turns.entry(turn_id.to_owned()).or_insert(TurnSlot {
            accepted: true,
            last_seq: 0,
        });
        slot.accepted = true;
        guard
            .turn_owners
            .insert(turn_id.to_owned(), (chat_id, lease_id.to_owned()));
        Ok(())
    }

    /// Releases a turn that the local runner rejected so another runner may pick it up.
    pub fn reject_turn(
        &self,
        chat_id: Uuid,
        lease_id: &str,
        turn_id: &str,
    ) -> Result<(), LeaseError> {
        let mut guard = self.lock();
        let Some(entry) = guard.leases.get_mut(&chat_id) else {
            return Err(LeaseError::InvalidLease(lease_id.to_owned()));
        };
        if entry.lease_id != lease_id {
            return Err(LeaseError::InvalidLease(lease_id.to_owned()));
        }
        entry.turns.remove(turn_id);
        guard.turn_owners.remove(turn_id);
        Ok(())
    }

    /// Records a monotonic `TurnEvents` batch idempotently and publishes newly
    /// accepted events onto `hub` so macOS/iOS/other TUI clients stay in sync.
    pub fn record_turn_events(
        &self,
        chat_id: Uuid,
        lease_id: &str,
        turn_id: &str,
        seq: u64,
        events: &[RunnerTurnEvent],
        hub: Option<&Hub>,
    ) -> Result<EventsIngestOutcome, LeaseError> {
        let now = Instant::now();
        let accepted = {
            let mut guard = self.lock();
            let Some(entry) = guard.leases.get_mut(&chat_id) else {
                return Err(LeaseError::InvalidLease(lease_id.to_owned()));
            };
            if entry.lease_id != lease_id || entry.expires_at <= now {
                return Err(LeaseError::InvalidLease(lease_id.to_owned()));
            }
            entry.expires_at = now + self.ttl;
            let slot = entry.turns.entry(turn_id.to_owned()).or_insert(TurnSlot {
                accepted: true,
                last_seq: 0,
            });
            if seq == 0 || seq <= slot.last_seq {
                false
            } else {
                slot.last_seq = seq;
                true
            }
        };

        if accepted && let Some(hub) = hub {
            let chat_str = chat_id.to_string();
            let now_rfc = chrono::Utc::now()
                .format("%Y-%m-%dT%H:%M:%S%.6fZ")
                .to_string();
            for ev in events {
                match ev {
                    RunnerTurnEvent::TextDelta { delta } => {
                        hub.publish_ephemeral(&ChatDeltaEvent {
                            r#type: CHAT_DELTA_TYPE.to_owned(),
                            ids: vec![chat_str.clone()],
                            chat_id: chat_str.clone(),
                            run_id: turn_id.to_owned(),
                            turn_id: turn_id.to_owned(),
                            seq: i64::try_from(seq).unwrap_or(i64::MAX),
                            delta: delta.clone(),
                            reset: false,
                            done: false,
                        });
                    }
                    other => {
                        let raw_str =
                            serde_json::to_string(other).unwrap_or_else(|_| "{}".to_owned());
                        if let Ok(payload) = RawValue::from_string(raw_str) {
                            hub.publish_ephemeral(&RunEventPush {
                                r#type: RUN_EVENT_TYPE.to_owned(),
                                ids: vec![turn_id.to_owned()],
                                run_id: turn_id.to_owned(),
                                chat_id: chat_str.clone(),
                                event_type: "local_runner_event".to_owned(),
                                at: now_rfc.clone(),
                                payload,
                            });
                        }
                    }
                }
            }
        }

        Ok(EventsIngestOutcome { accepted, seq })
    }

    /// Marks a turn complete under `lease_id`, releasing its turn slot and
    /// broadcasting a completion event on `hub`.
    pub fn complete_turn(
        &self,
        chat_id: Uuid,
        lease_id: &str,
        completion: TurnCompletion,
        hub: Option<&Hub>,
    ) -> Result<(), LeaseError> {
        {
            let mut guard = self.lock();
            let Some(entry) = guard.leases.get_mut(&chat_id) else {
                return Err(LeaseError::InvalidLease(lease_id.to_owned()));
            };
            if entry.lease_id != lease_id {
                return Err(LeaseError::InvalidLease(lease_id.to_owned()));
            }
            entry.turns.remove(&completion.turn_id);
            guard.turn_owners.remove(&completion.turn_id);
        }

        if let Some(hub) = hub {
            let chat_str = chat_id.to_string();
            let now_rfc = chrono::Utc::now()
                .format("%Y-%m-%dT%H:%M:%S%.6fZ")
                .to_string();
            hub.publish_ephemeral(&ChatDeltaEvent {
                r#type: CHAT_DELTA_TYPE.to_owned(),
                ids: vec![chat_str.clone()],
                chat_id: chat_str.clone(),
                run_id: completion.turn_id.clone(),
                turn_id: completion.turn_id.clone(),
                seq: 0,
                delta: String::new(),
                reset: false,
                done: true,
            });
            let body = json!({
                "turn_id": completion.turn_id,
                "session_id": completion.session_id,
                "usage": completion.usage,
                "final_text": completion.final_text,
                "error": completion.error,
            });
            if let Ok(raw_str) = serde_json::to_string(&body)
                && let Ok(payload) = RawValue::from_string(raw_str)
            {
                hub.publish_ephemeral(&RunEventPush {
                    r#type: RUN_EVENT_TYPE.to_owned(),
                    ids: vec![completion.turn_id],
                    run_id: String::new(),
                    chat_id: chat_str,
                    event_type: "local_runner_turn_complete".to_owned(),
                    at: now_rfc,
                    payload,
                });
            }
        }

        Ok(())
    }

    /// Forwards a mid-turn steer message to the leased runner.
    pub async fn steer_turn(
        &self,
        chat_id: Uuid,
        turn_id: String,
        message: String,
    ) -> Result<(), LeaseError> {
        let tx = {
            let now = Instant::now();
            let guard = self.lock();
            let Some(entry) = guard.leases.get(&chat_id) else {
                return Err(LeaseError::NoActiveLease(chat_id));
            };
            if entry.expires_at <= now {
                return Err(LeaseError::NoActiveLease(chat_id));
            }
            entry.tx.clone()
        };
        tx.send(ServerFrame::Steer { turn_id, message })
            .await
            .map_err(|_| LeaseError::ChannelClosed(chat_id))
    }

    /// Forwards an interrupt signal to the leased runner.
    pub async fn interrupt_turn(&self, chat_id: Uuid, turn_id: String) -> Result<(), LeaseError> {
        let tx = {
            let now = Instant::now();
            let guard = self.lock();
            let Some(entry) = guard.leases.get(&chat_id) else {
                return Err(LeaseError::NoActiveLease(chat_id));
            };
            if entry.expires_at <= now {
                return Err(LeaseError::NoActiveLease(chat_id));
            }
            entry.tx.clone()
        };
        tx.send(ServerFrame::Interrupt { turn_id })
            .await
            .map_err(|_| LeaseError::ChannelClosed(chat_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use vesper_proto::local_runner::RunnerPolicyMode;

    fn sample_info(runner_id: &str) -> LocalRunnerInfo {
        LocalRunnerInfo {
            runner_id: runner_id.into(),
            cwd: "/workspace".into(),
            git_root: Some("/workspace".into()),
            hostname: "devbox".into(),
            backends: vec!["claude".into(), "codex".into()],
        }
    }

    #[tokio::test]
    async fn exclusive_lease_offer_accept_idempotent_events_and_complete() {
        let coord = LocalLeaseCoordinator::new(Duration::from_secs(30));
        let chat_id = Uuid::now_v7();
        let hub = Hub::new();
        let mut sub = hub.subscribe().unwrap();
        // First SSE frame is always the reset hint.
        let initial = sub.next().await.unwrap();
        assert!(initial.contains("\"reset\""));

        let mut handle = coord.register(chat_id, sample_info("r1")).unwrap();
        assert!(coord.has_active_lease(chat_id));

        // Second distinct runner is rejected while lease is active.
        assert_eq!(
            coord.register(chat_id, sample_info("r2")).err(),
            Some(LeaseError::AlreadyLeased(chat_id))
        );

        // Offer a turn and verify frame arrives.
        let offer = TurnOfferPayload {
            turn_id: "turn-1".into(),
            run_id: "run-1".into(),
            backend: "claude".into(),
            model: None,
            prompt: "hello".into(),
            system_append: None,
            mcp_url: None,
            mcp_token: None,
            scopes: vec![],
            resume_session_id: None,
            policy_mode: RunnerPolicyMode::InteractivePrompt,
        };
        coord.offer_turn(chat_id, offer.clone()).await.unwrap();
        let frame = handle.rx.recv().await.unwrap();
        assert_eq!(frame, ServerFrame::TurnOffer(offer));

        coord
            .accept_turn(chat_id, &handle.lease_id, "turn-1")
            .unwrap();

        // First seq=1 accepted and broadcast; duplicate seq=1 ignored idempotently.
        let evs = vec![RunnerTurnEvent::TextDelta { delta: "hi".into() }];
        let first = coord
            .record_turn_events(chat_id, &handle.lease_id, "turn-1", 1, &evs, Some(&hub))
            .unwrap();
        assert!(first.accepted);
        let dup = coord
            .record_turn_events(chat_id, &handle.lease_id, "turn-1", 1, &evs, Some(&hub))
            .unwrap();
        assert!(!dup.accepted);

        // Verify ephemeral chat.delta event arrived on Hub.
        let emitted = sub.next().await.unwrap();
        assert!(emitted.contains("\"chat.delta\""));
        assert!(emitted.contains(&chat_id.to_string()));

        coord
            .complete_turn(
                chat_id,
                &handle.lease_id,
                TurnCompletion {
                    chat_id,
                    turn_id: "turn-1".into(),
                    session_id: Some("sess-1".into()),
                    usage: RunnerTurnUsage::default(),
                    final_text: "hi".into(),
                    error: None,
                },
                Some(&hub),
            )
            .unwrap();

        let done_delta = sub.next().await.unwrap();
        assert!(done_delta.contains("\"done\":true"));
        let done_ev = sub.next().await.unwrap();
        assert!(done_ev.contains("local_runner_turn_complete"));

        let orphaned = coord.unregister(chat_id, &handle.lease_id);
        assert!(orphaned.is_empty());
        assert!(!coord.has_active_lease(chat_id));
    }

    #[tokio::test]
    async fn expired_lease_reaps_orphaned_turns() {
        let coord = LocalLeaseCoordinator::new(Duration::from_millis(20));
        let chat_id = Uuid::now_v7();
        let handle = coord.register(chat_id, sample_info("r1")).unwrap();
        coord
            .accept_turn(chat_id, &handle.lease_id, "turn-orphan")
            .unwrap();
        tokio::time::sleep(Duration::from_millis(35)).await;
        assert!(!coord.has_active_lease(chat_id));
        let reaped = coord.reap_expired();
        assert_eq!(reaped, vec![(chat_id, vec!["turn-orphan".to_owned()])]);
    }
}
