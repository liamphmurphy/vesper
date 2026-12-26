//! The change-driven background indexer (Phase 4 of Knowledge:
//! *Architecture/Unified search engine (Tantivy) implementation plan*).
//!
//! Instead of re-diffing every workspace every 25 seconds, the semantic index
//! listens to the keyword index's change feed ([`vesper_search::Change`]): the
//! same trigger-fed `search_outbox` that keeps Tantivy current now tells this
//! indexer which workspaces changed, and only those are re-indexed.
//!
//! - **Debounce.** Changes collect until the feed has been quiet for
//!   [`IndexerConfig::quiet`] (1.5 s), but never longer than
//!   [`IndexerConfig::max_delay`] after the first one, so a streaming chat
//!   reply is embedded once it settles without starving the rest.
//! - **Power.** While throttled (battery, Low Power Mode, thermal pressure)
//!   changes batch for [`IndexerConfig::quiet_throttled`] and each pass
//!   embeds at most [`IndexerConfig::budget_throttled`] chunks instead of
//!   [`IndexerConfig::budget`].
//! - **Catch-up.** A pass that spends its whole budget (the first index, a
//!   new embedder model) runs again after [`IndexerConfig::catch_up`] (2 s;
//!   3 minutes while throttled) until the backlog is gone.
//! - **Safety.** A full pass runs at startup, every [`IndexerConfig::sweep`]
//!   (12 minutes), and whenever the feed lagged and dropped changes. Without
//!   a feed (the search index failed to open) it falls back to a full pass
//!   every [`IndexerConfig::retry`] and keeps trying to subscribe.
//!
//! A change whose row is gone carries no workspace; the workspace whose
//! cached embeddings hold that source id is re-indexed (which drops its
//! orphaned chunks). Deletes the cache can't place (a single deleted chat
//! message, whose chat is the semantic source) wait for the sweep.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::broadcast::{self, error::RecvError};
use tokio::time::Instant;
use uuid::Uuid;
use vesper_search::Change;

use super::service::Service;

/// Outbox kinds that feed a semantic source; the rest (personas, workflows,
/// cached mail messages…) don't change what this index embeds. Mail here is
/// the Mail Butler's triage log (`mail_triage`), not the keyword index's
/// `mail`.
const SEMANTIC_KINDS: [&str; 10] = [
    "artifact",
    "memory",
    "chat",
    "message",
    "library",
    "recording",
    "calendar",
    "annotation",
    "sheet",
    "mail_triage",
];

type Feed = broadcast::Receiver<Arc<Vec<Change>>>;

/// How a pass ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pass {
    Done,
    /// The budget ran out with work left.
    More,
    Failed,
}

/// Timing and budgets of [`Service::run_change_indexer_with`].
#[derive(Debug, Clone, Copy)]
pub struct IndexerConfig {
    /// Wait before the first pass so app boot and migrations settle.
    pub startup_delay: Duration,
    /// How long the feed must be quiet before changed workspaces are indexed.
    pub quiet: Duration,
    /// The longest a change waits for quiet.
    pub max_delay: Duration,
    /// The batching window while throttled.
    pub quiet_throttled: Duration,
    /// Chunks embedded per pass.
    pub budget: usize,
    /// Chunks embedded per pass while throttled.
    pub budget_throttled: usize,
    /// Pause before the next pass when a pass spent its whole budget.
    pub catch_up: Duration,
    /// The same while throttled.
    pub catch_up_throttled: Duration,
    /// How often a full pass runs anyway.
    pub sweep: Duration,
    /// Full-pass interval (and resubscribe attempts) without a change feed.
    pub retry: Duration,
}

impl Default for IndexerConfig {
    fn default() -> Self {
        Self {
            startup_delay: Duration::from_secs(3),
            quiet: Duration::from_millis(1500),
            max_delay: Duration::from_secs(10),
            quiet_throttled: Duration::from_secs(30),
            budget: 48,
            budget_throttled: 6,
            catch_up: Duration::from_secs(2),
            catch_up_throttled: Duration::from_secs(3 * 60),
            sweep: Duration::from_secs(12 * 60),
            retry: Duration::from_secs(25),
        }
    }
}

/// What the next pass has to do.
#[derive(Debug, Default)]
struct Pending {
    /// Index every workspace.
    full: bool,
    /// Workspaces with changes (or budget leftovers).
    dirty: BTreeSet<Uuid>,
    /// Source ids of changes whose row is gone.
    gone: BTreeSet<Uuid>,
    /// When the first and latest unhandled change arrived.
    first: Option<Instant>,
    last: Option<Instant>,
    /// The last pass spent its budget: run again, but not before this.
    catch_up_at: Option<Instant>,
}

impl Pending {
    fn note(&mut self, changes: &[Change]) {
        let mut any = false;
        for c in changes {
            if !SEMANTIC_KINDS.contains(&c.kind.as_str()) {
                continue;
            }
            match c.workspace_id {
                Some(ws) => self.dirty.insert(ws),
                None => self.gone.insert(c.id),
            };
            any = true;
        }
        if any {
            let now = Instant::now();
            self.first.get_or_insert(now);
            self.last = Some(now);
        }
    }

    /// When the next pass should run, if anything is pending. A backlog is
    /// due at `now`, the caller's clock reading: reading the clock again here
    /// would put it after `now`, and a loop comparing the two (where clock
    /// ticks are finer than the gap, as on Linux) would never run it.
    fn run_at(&self, cfg: &IndexerConfig, throttled: bool, now: Instant) -> Option<Instant> {
        let changes = self.first.map(|first| {
            if throttled {
                first + cfg.quiet_throttled
            } else {
                (self.last.unwrap_or(first) + cfg.quiet).min(first + cfg.max_delay)
            }
        });
        let backlog = (self.full || self.catch_up_at.is_some()).then_some(now);
        let at = match (changes, backlog) {
            (Some(a), Some(b)) => a.min(b),
            (a, b) => a.or(b)?,
        };
        Some(self.catch_up_at.map_or(at, |c| at.max(c)))
    }
}

impl Service {
    /// Keeps the semantic index current from the search outbox's change feed,
    /// forever (run it under `tokio::select!` with the shutdown signal). See
    /// the module docs for the schedule.
    pub async fn run_change_indexer(&self) {
        self.run_change_indexer_with(IndexerConfig::default()).await;
    }

    /// [`Self::run_change_indexer`] with explicit timing (tests).
    pub async fn run_change_indexer_with(&self, cfg: IndexerConfig) {
        tokio::time::sleep(cfg.startup_delay).await;
        // Subscribe before the first full pass so nothing slips between.
        let mut feed = self.subscribe_changes().await;
        let mut st = Pending {
            full: true,
            ..Pending::default()
        };
        let sweep_every = |has_feed: bool| if has_feed { cfg.sweep } else { cfg.retry };
        let mut next_sweep = Instant::now() + sweep_every(feed.is_some());
        loop {
            let throttled = self.is_throttled();
            let now = Instant::now();
            if now >= next_sweep {
                if feed.is_none() {
                    feed = self.subscribe_changes().await;
                }
                st.full = true;
                next_sweep = now + sweep_every(feed.is_some());
            }
            let run_at = st.run_at(&cfg, throttled, now);
            if run_at.is_some_and(|at| at <= now) {
                let was_full = st.full;
                let budget = if throttled {
                    cfg.budget_throttled
                } else {
                    cfg.budget
                };
                let pause = if throttled {
                    cfg.catch_up_throttled
                } else {
                    cfg.catch_up
                };
                let outcome = self.change_pass(&mut st, budget.max(1)).await;
                let done = Instant::now();
                st.catch_up_at = match outcome {
                    Pass::Done => None,
                    Pass::More => Some(done + pause),
                    // A failed pass (a pool timeout, Postgres restarting)
                    // keeps its work and tries again soon, not at the sweep.
                    Pass::Failed => Some(done + cfg.retry.min(pause.max(Duration::from_secs(5)))),
                };
                if was_full && !st.full {
                    next_sweep = done + sweep_every(feed.is_some());
                }
                continue;
            }
            let wake = run_at.map_or(next_sweep, |at| at.min(next_sweep));
            let mut closed = false;
            match feed.as_mut() {
                Some(rx) => tokio::select! {
                    msg = rx.recv() => match msg {
                        Ok(changes) => st.note(&changes),
                        Err(RecvError::Lagged(missed)) => {
                            tracing::debug!(missed, "semantic indexer lagged the change feed; full pass");
                            st.full = true;
                        }
                        Err(RecvError::Closed) => closed = true,
                    },
                    () = tokio::time::sleep_until(wake) => {}
                },
                None => tokio::time::sleep_until(wake).await,
            }
            if closed {
                feed = None;
                st.full = true;
                next_sweep = Instant::now() + cfg.retry;
            }
        }
    }

    async fn subscribe_changes(&self) -> Option<Feed> {
        match vesper_search::index(&self.pool).await {
            Ok(idx) => Some(idx.subscribe()),
            Err(err) => {
                tracing::warn!(%err, "search index unavailable; semantic indexer falls back to polling");
                None
            }
        }
    }

    /// Runs one budgeted pass over what `st` holds. Work left over (a spent
    /// budget, or a failure) stays in `st`.
    async fn change_pass(&self, st: &mut Pending, budget: usize) -> Pass {
        st.first = None;
        st.last = None;
        if !st.gone.is_empty() {
            let gone = std::mem::take(&mut st.gone);
            st.dirty.extend(self.cached_workspaces_of(&gone));
        }
        if st.full {
            st.full = false;
            st.dirty.clear();
            return match self.index_all_workspaces(budget).await {
                Ok(embedded) if embedded >= budget => {
                    st.full = true;
                    Pass::More
                }
                Ok(_) => Pass::Done,
                Err(err) => {
                    tracing::warn!(%err, "semantic indexer pass failed; retrying");
                    st.full = true;
                    Pass::Failed
                }
            };
        }
        let mut remaining = budget;
        let todo: Vec<Uuid> = st.dirty.iter().copied().collect();
        for ws in todo {
            if remaining == 0 {
                return Pass::More;
            }
            match self.index_workspace(ws, remaining).await {
                // The workspace may have more to embed: it stays dirty.
                Ok(stats) if stats.embedded >= remaining => return Pass::More,
                Ok(stats) => {
                    remaining -= stats.embedded;
                    st.dirty.remove(&ws);
                }
                Err(err) => {
                    tracing::warn!(%err, workspace = %ws, "semantic indexer pass failed; retrying");
                    return Pass::Failed;
                }
            }
        }
        Pass::Done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(kind: &str, ws: Option<Uuid>) -> Change {
        Change {
            kind: kind.to_owned(),
            id: Uuid::new_v4(),
            workspace_id: ws,
        }
    }

    #[test]
    fn pending_collects_semantic_kinds_and_debounces() {
        let cfg = IndexerConfig::default();
        let ws = Uuid::new_v4();
        let mut st = Pending::default();
        let now = Instant::now();
        assert!(st.run_at(&cfg, false, now).is_none(), "nothing pending");

        st.note(&[change("persona", Some(ws)), change("mail", Some(ws))]);
        assert!(st.dirty.is_empty() && st.run_at(&cfg, false, now).is_none());

        let gone = change("calendar", None);
        st.note(&[change("memory", Some(ws)), gone.clone()]);
        assert_eq!(st.dirty.iter().copied().collect::<Vec<_>>(), vec![ws]);
        assert!(st.gone.contains(&gone.id));
        let first = st.first.unwrap();
        assert_eq!(st.run_at(&cfg, false, now), Some(first + cfg.quiet));
        assert_eq!(
            st.run_at(&cfg, true, now),
            Some(first + cfg.quiet_throttled)
        );

        // A steady stream still runs by `max_delay` after the first change.
        st.last = Some(first + cfg.max_delay);
        assert_eq!(st.run_at(&cfg, false, now), Some(first + cfg.max_delay));

        // A spent budget holds the next pass back until the catch-up time.
        let later = first + Duration::from_secs(60);
        st.catch_up_at = Some(later);
        assert_eq!(st.run_at(&cfg, false, now), Some(later));
    }

    #[test]
    fn a_backlog_is_due_at_the_loops_clock_reading() {
        let cfg = IndexerConfig::default();
        let mut st = Pending {
            full: true,
            ..Pending::default()
        };
        // The loop reads the clock once and runs whatever is due by then; a
        // full pass must be due at that reading, not at a later one.
        let now = Instant::now();
        assert_eq!(st.run_at(&cfg, false, now), Some(now));

        // A catch-up whose pause is over runs now; one still pausing waits.
        st.full = false;
        st.catch_up_at = Some(now - Duration::from_millis(1));
        assert_eq!(st.run_at(&cfg, false, now), Some(now));
        let later = now + cfg.catch_up;
        st.catch_up_at = Some(later);
        assert_eq!(st.run_at(&cfg, false, now), Some(later));
    }
}
