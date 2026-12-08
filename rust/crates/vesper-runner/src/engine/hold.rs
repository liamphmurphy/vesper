//! Holding a run at a provider usage limit until it resets. Port of
//! `server/internal/runner/hold.go`.

use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::json;
use uuid::Uuid;
use vesper_harness::core::limit_reset;

use vesper_core::error::AppError;

use super::execution::{Ctx, cancellable, db, is_no_rows, one};
use super::runner_lifecycle::{RunCtx, Runner};
use crate::runs::{self, VERB_RUN_FAILED};
use crate::store::{runner as qr, runs as qs};

/// How long a run may wait for provider usage to reset.
pub const DEFAULT_MAX_HOLD: Duration = Duration::from_secs(24 * 3600);
/// Consecutive limited turns of a held run.
pub const DEFAULT_MAX_HOLD_ATTEMPTS: i32 = 12;
/// The first wait when the limit message has no reset time; it doubles on
/// each attempt up to `MAX_HOLD_BACKOFF`.
pub const DEFAULT_HOLD_BACKOFF: Duration = Duration::from_secs(5 * 60);
const MAX_HOLD_BACKOFF: Duration = Duration::from_secs(3600);
/// Added to a parsed reset: the CLIs report it to the minute, and resuming
/// early would read the same time as tomorrow's reset.
const HOLD_RESET_GRACE: chrono::Duration = chrono::Duration::minutes(1);

/// Continues a held run's session once its limit has reset.
pub const QUOTA_RESUME_MESSAGE: &str = "Your provider usage limit has reset. Continue where you left off, in the same checkout and following the same plan.";

fn or_default<T: PartialEq + Default>(v: T, d: T) -> T {
    if v == T::default() { d } else { v }
}

/// Go's `time.Duration.String`, e.g. "24h0m0s" or "1.5s".
pub fn go_duration(d: Duration) -> String {
    fn frac(v: u128, div: u128) -> String {
        let (w, f) = (v / div, v % div);
        if f == 0 {
            return w.to_string();
        }
        let digits = div.to_string().len() - 1;
        let mut fs = format!("{f:0digits$}");
        while fs.ends_with('0') {
            fs.pop();
        }
        format!("{w}.{fs}")
    }
    let ns = d.as_nanos();
    if ns == 0 {
        return "0s".into();
    }
    if ns < 1_000_000_000 {
        let (unit, div) = match ns {
            0..1_000 => ("ns", 1),
            1_000..1_000_000 => ("µs", 1_000),
            _ => ("ms", 1_000_000),
        };
        return format!("{}{unit}", frac(ns, div));
    }
    let (h, rem) = (ns / 3_600_000_000_000, ns % 3_600_000_000_000);
    let (m, s) = (rem / 60_000_000_000, rem % 60_000_000_000);
    let mut out = String::new();
    if h > 0 {
        out.push_str(&format!("{h}h"));
    }
    if h > 0 || m > 0 {
        out.push_str(&format!("{m}m"));
    }
    out.push_str(&format!("{}s", frac(s, 1_000_000_000)));
    out
}

impl Runner {
    pub(crate) fn max_hold(&self) -> Duration {
        or_default(self.cfg.max_hold, DEFAULT_MAX_HOLD)
    }

    /// When a held run should next try, given its message and how many
    /// times it has already been held.
    pub fn hold_wait(&self, msg: &str, attempts: i32, now: DateTime<Utc>) -> (DateTime<Utc>, bool) {
        if let Some(reset) = limit_reset(msg, &now) {
            return (reset.with_timezone(&Utc) + HOLD_RESET_GRACE, true);
        }
        let mut wait = or_default(self.cfg.hold_backoff, DEFAULT_HOLD_BACKOFF);
        let mut i = 0;
        while i < attempts && wait < MAX_HOLD_BACKOFF {
            wait *= 2;
            i += 1;
        }
        let wait = wait.min(MAX_HOLD_BACKOFF);
        (
            now + chrono::Duration::from_std(wait).unwrap_or_default(),
            false,
        )
    }

    /// Parks a run whose turn hit a usage limit with no fallback left. It
    /// holds no slot and only harness time counts against max_runtime. Past
    /// the configured bounds the run fails instead.
    pub async fn hold(&self, ctx: &Ctx, c: &RunCtx, msg: &str) {
        let max_attempts = or_default(self.cfg.max_hold_attempts, DEFAULT_MAX_HOLD_ATTEMPTS);
        if c.run.hold_attempts >= max_attempts {
            let outcome = format!(
                "Provider usage exhausted: still limited after {max_attempts} resume attempts."
            );
            self.end(ctx, c, "failed", &outcome, VERB_RUN_FAILED).await;
            return;
        }
        let (until, known) = self.hold_wait(msg, c.run.hold_attempts, Utc::now());
        let held = cancellable(ctx, async {
            let mut tx = self.pool.begin().await.map_err(db)?;
            let run = one(qs::lock_run(&mut *tx, c.run.id).await)?;
            if run.state != "running" || qr::has_pending_turn(&mut *tx, run.id).await.map_err(db)? {
                return tx.commit().await.map_err(db);
            }
            let held = one(qr::hold_run(&mut *tx, Some(until), known, run.id).await)?;
            qs::add_run_event(
                &mut *tx,
                run.id,
                "lifecycle",
                &json!({
                    "state": "waiting_for_quota",
                    "harness": run.harness,
                    "until": until.to_rfc3339_opts(SecondsFormat::Secs, true),
                    "reset_known": known,
                    "attempt": held.hold_attempts,
                }),
            )
            .await
            .map_err(db)?;
            runs::recompute_agent_status(&mut tx, run.agent_id)
                .await
                .map_err(db)?;
            tx.commit().await.map_err(db)
        });
        if let Err(err) = held.await {
            let outcome = format!("Provider usage exhausted, and the run could not be held: {err}");
            self.end(ctx, c, "failed", &outcome, VERB_RUN_FAILED).await;
        }
    }

    /// Wakes held runs whose wait is over and fails those held too long.
    /// Runs on every tick and takes no slot.
    pub async fn resume_held(&self, ctx: &Ctx) {
        let limit = self.max_hold();
        let before = Utc::now() - chrono::Duration::from_std(limit).unwrap_or_default();
        let ids = match cancellable(ctx, async {
            qr::due_held_runs(&self.pool, before).await.map_err(db)
        })
        .await
        {
            Ok(ids) => ids,
            Err(err) => {
                if !ctx.is_cancelled() {
                    tracing::error!(%err, "list held runs");
                }
                return;
            }
        };
        for id in ids {
            if let Err(err) = self.resume_run(ctx, id, limit).await
                && !ctx.is_cancelled()
                && !is_no_rows(&err)
            {
                tracing::error!(run = %id, %err, "resume held run");
            }
        }
    }

    async fn resume_run(&self, ctx: &Ctx, id: Uuid, limit: Duration) -> Result<(), AppError> {
        let c = self.load(id).await?;
        if c.run.state != "waiting_for_quota" {
            return Ok(());
        }
        if let Some(started) = c.run.hold_started_at
            && (Utc::now() - started).to_std().unwrap_or_default() >= limit
        {
            let outcome = format!(
                "Provider usage exhausted: still limited after being held for {}.",
                go_duration(limit)
            );
            self.end(ctx, &c, "failed", &outcome, VERB_RUN_FAILED).await;
            return Ok(());
        }
        cancellable(ctx, async {
            let mut tx = self.pool.begin().await.map_err(db)?;
            let run = one(qs::lock_run(&mut *tx, id).await)?;
            if run.state != "waiting_for_quota" {
                return tx.commit().await.map_err(db);
            }
            let mut msg = QUOTA_RESUME_MESSAGE.to_string();
            if run.harness_session_id.is_none() {
                // The limit struck before a session existed, so nothing
                // remembers the turn's input: send it again.
                let turns = qs::list_turns(&mut *tx, id).await.map_err(db)?;
                if let Some(last) = turns.last() {
                    msg = last.input_message.clone();
                }
            }
            one(qs::set_run_state(&mut *tx, id, "running", None, None).await)?;
            one(qs::start_turn(&mut *tx, id, "resume", &msg, None).await)?;
            qs::add_run_event(
                &mut *tx,
                id,
                "lifecycle",
                &json!({"state": "quota_resumed", "harness": run.harness, "attempt": run.hold_attempts}),
            )
            .await
            .map_err(db)?;
            runs::recompute_agent_status(&mut tx, run.agent_id)
                .await
                .map_err(db)?;
            tx.commit().await.map_err(db)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_duration_matches_go() {
        assert_eq!(go_duration(Duration::from_secs(24 * 3600)), "24h0m0s");
        assert_eq!(go_duration(Duration::from_secs(90)), "1m30s");
        assert_eq!(go_duration(Duration::from_millis(1500)), "1.5s");
        assert_eq!(go_duration(Duration::from_millis(100)), "100ms");
        assert_eq!(go_duration(Duration::ZERO), "0s");
    }
}
