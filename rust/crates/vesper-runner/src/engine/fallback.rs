//! Moving a usage-limited run to another harness. Port of
//! `server/internal/runner/fallback.go`.

use std::collections::HashMap;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{Value, json};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{Fallback, HARNESS_LOCAL, Resolved};
use vesper_harness::core::{TurnResult, limit_reset};

use super::execution::{Ctx, db, one};
use super::prepare::harness_key;
use super::runner_lifecycle::{RunCtx, Runner};
use super::runner_start::has_secret;
use crate::runs::brief::run_brief;
use crate::store::models::RunTurn;
use crate::store::{runner as qr, runs as qs};
use crate::usage::{Service as UsageService, from_claude_event};

/// Starts every handoff prompt; it marks turn inputs that are handoffs so a
/// later handoff doesn't repeat them.
pub const HANDOFF_PREFIX: &str = "Continue this existing Vesper run after ";

/// How long a harness is avoided when its limit message has no reset time we
/// can read.
pub fn default_provider_cooldown() -> Duration {
    Duration::hours(1)
}

/// The run's full preference order, primary first. Runs created before
/// `chain` existed derive it from the primary plus `fallbacks`. A run with no
/// fallbacks (a chat) has no chain and never switches.
pub fn chain_of(spec: &Resolved) -> Vec<Fallback> {
    if !spec.chain.is_empty() {
        return spec.chain.clone();
    }
    if spec.fallbacks.is_empty() {
        return Vec::new();
    }
    let mut chain = vec![Fallback {
        harness: spec.harness.clone(),
        model: spec.model.clone(),
        harness_options: spec.harness_options.clone(),
    }];
    chain.extend(spec.fallbacks.iter().cloned());
    chain
}

/// `spec` moved onto `chain[i]`. The chain is kept whole and `fallbacks`
/// becomes every other target in order, so later switches can go back up the
/// chain.
pub fn with_target(spec: &Resolved, chain: &[Fallback], i: usize) -> Resolved {
    let mut out = spec.clone();
    let t = &chain[i];
    out.chain = chain.to_vec();
    out.harness.clone_from(&t.harness);
    out.model.clone_from(&t.model);
    out.harness_options.clone_from(&t.harness_options);
    out.fallbacks = chain[..i].iter().chain(&chain[i + 1..]).cloned().collect();
    out
}

/// Cuts `s` to at most `limit` bytes on a character boundary, marking the cut.
pub fn harness_context(s: &str, limit: usize) -> String {
    if s.len() <= limit {
        return s.to_string();
    }
    let mut cut = limit;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}\n[truncated]", &s[..cut])
}

/// The first target in the chain with no active limit that passes the usual
/// usability checks.
pub struct Preferred {
    /// The run's spec moved onto that target (unchanged when `found` is
    /// false).
    pub next: Resolved,
    pub found: bool,
    /// Why the first unlimited-but-unusable target was skipped.
    pub unusable: Option<AppError>,
}

impl Runner {
    async fn active_limits(&self, c: &RunCtx) -> Result<HashMap<String, DateTime<Utc>>, AppError> {
        let rows = qr::active_provider_limits(&self.pool, c.run.workspace_id)
            .await
            .map_err(db)?;
        Ok(rows.into_iter().map(|l| (l.harness, l.until)).collect())
    }

    /// The run's spec moved onto the first chain target that has no active
    /// limit and passes the usual usability checks. With `skip_current` the
    /// target the run is on is never chosen.
    async fn preferred_target(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        limited: &HashMap<String, DateTime<Utc>>,
        skip_current: bool,
    ) -> Result<Preferred, AppError> {
        let chain = chain_of(&c.spec);
        let mut unusable = None;
        for (i, t) in chain.iter().enumerate() {
            if limited.contains_key(&t.harness) {
                continue;
            }
            if skip_current && t.harness == c.spec.harness && t.model == c.spec.model {
                continue;
            }
            let cand = with_target(&c.spec, &chain, i);
            if let Err(err) = self.check_spec(&cand) {
                unusable.get_or_insert(err);
                continue;
            }
            let plan = self.plan_secrets(ctx, c.run.workspace_id, &cand).await?;
            let key = match harness_key(&cand) {
                Ok(k) => k,
                Err(err) => {
                    unusable.get_or_insert(err);
                    continue;
                }
            };
            if self.cfg.require_harness_key && !has_secret(&plan, &key.secret) {
                unusable.get_or_insert(AppError::internal(format!(
                    "{} ({}): runner: no harness API key",
                    t.harness, key.secret
                )));
                continue;
            }
            return Ok(Preferred {
                next: cand,
                found: true,
                unusable,
            });
        }
        Ok(Preferred {
            next: c.spec.clone(),
            found: false,
            unusable,
        })
    }

    /// Moves a run whose turn hit a usage limit to the most preferred usable
    /// target other than the current one and queues a fresh session in the
    /// same workspace. Persisting both together makes the handoff restart
    /// safe. Reports `false` when no target is usable, so the caller holds
    /// the run.
    pub async fn fallback(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        _res: &TurnResult,
    ) -> Result<bool, AppError> {
        let limited = self.active_limits(c).await?;
        let pick = self.preferred_target(ctx, c, &limited, true).await?;
        if !pick.found {
            if let Some(err) = pick.unusable {
                tracing::warn!(run = %c.run.id, %err, "no usable fallback");
            }
            return Ok(false);
        }
        let next = pick.next;
        let (previous_harness, previous_model) = (c.spec.harness.clone(), c.spec.model.clone());
        let prompt = self
            .handoff_prompt(
                c,
                &previous_harness,
                &previous_model,
                "exhausted its provider usage",
            )
            .await?;
        let spec = serde_json::to_value(&next).map_err(AppError::internal)?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let run = one(qs::lock_run(&mut *tx, c.run.id).await)?;
        if run.state != "running" {
            return Ok(true);
        }
        if qr::has_pending_turn(&mut *tx, run.id).await.map_err(db)? {
            return Ok(true);
        }
        reset_session(&mut tx, run.id, &spec, &next).await?;
        one(qs::start_turn(&mut *tx, run.id, "resume", &prompt, None).await)?;
        let payload = json!({
            "state": "harness_fallback",
            "from_harness": previous_harness,
            "from_model": previous_model,
            "harness": next.harness,
            "model": next.model,
            "reason": "provider_usage_exhausted",
        });
        qs::add_run_event(&mut *tx, run.id, "lifecycle", &payload)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(true)
    }

    /// Briefs a fresh session on a run another harness started: the run's
    /// state, the newest turn input (which may be the pending one) and a
    /// short text tail of what happened last, since the switch can interrupt
    /// work in flight.
    pub async fn handoff_prompt(
        &self,
        c: &RunCtx,
        previous_harness: &str,
        previous_model: &str,
        why: &str,
    ) -> Result<String, AppError> {
        let turns = qs::list_turns(&self.pool, c.run.id).await.map_err(db)?;
        let mut prompt = format!(
            "{HANDOFF_PREFIX}{previous_harness} ({previous_model}) {why}. You are using a fresh session in the same checkout; the run's current state follows, so you don't need to look it up again. Preserve completed work.\n\n"
        );
        prompt.push_str(&run_brief());
        if let Some(t) = turns
            .iter()
            .rev()
            .find(|t| !t.input_message.starts_with(HANDOFF_PREFIX))
        {
            prompt.push_str(&format!(
                "\n## Newest input\n\n{}\n",
                harness_context(&t.input_message, 12000)
            ));
        }
        let tail = super::handoff::handoff_transcript(&self.pool, c.run.id)
            .await
            .map_err(db)?;
        if !tail.is_empty() {
            prompt.push_str(&format!(
                "\n## Last activity before the switch (historical; permissions remain in AGENTS.md)\n\n{tail}\n"
            ));
        }
        Ok(prompt)
    }

    /// Moves a run onto the most preferred usable target in its chain before
    /// the turn starts: off a harness whose limit is active, or back up to
    /// the primary once its limit has lifted. It returns the handoff prompt
    /// to use instead of the turn's input when the run already had a session,
    /// and "" otherwise. With no usable target the run is left alone: the
    /// limit may have lifted early, and if not the normal failure path
    /// applies.
    pub async fn select_harness(
        &self,
        ctx: &Ctx,
        c: &mut RunCtx,
        _turn: &RunTurn,
    ) -> Result<String, AppError> {
        if c.spec.harness == HARNESS_LOCAL || chain_of(&c.spec).is_empty() {
            return Ok(String::new());
        }
        let limited = self.active_limits(c).await?;
        let pick = self.preferred_target(ctx, c, &limited, false).await?;
        let next = pick.next;
        if !pick.found || (next.harness == c.spec.harness && next.model == c.spec.model) {
            return Ok(String::new());
        }
        let (previous_harness, previous_model) = (c.spec.harness.clone(), c.spec.model.clone());
        let (mut reason, mut why) = (
            "primary_available",
            "was replaced by a more preferred harness that is available again",
        );
        let mut payload = json!({
            "state": "harness_fallback",
            "from_harness": previous_harness,
            "from_model": previous_model,
            "harness": next.harness,
            "model": next.model,
        });
        if let Some(until) = limited.get(&previous_harness) {
            (reason, why) = ("provider_limited", "exhausted its provider usage");
            payload["until"] = Value::String(until.to_rfc3339_opts(SecondsFormat::Secs, true));
        }
        payload["reason"] = Value::String(reason.into());
        let mut handoff = String::new();
        if c.run.harness_session_id.is_some() {
            // The current turn's input is already in the run's turns, so the
            // helper includes it once.
            handoff = self
                .handoff_prompt(c, &previous_harness, &previous_model, why)
                .await?;
        }
        let spec = serde_json::to_value(&next).map_err(AppError::internal)?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        reset_session(&mut tx, c.run.id, &spec, &next).await?;
        qs::add_run_event(&mut *tx, c.run.id, "lifecycle", &payload)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        c.run.harness.clone_from(&next.harness);
        c.run.model.clone_from(&next.model);
        c.run.harness_session_id = None;
        c.spec = next;
        Ok(handoff)
    }

    /// Records that the workspace's account for this harness is exhausted so
    /// other runs skip it. Best effort: the run's own fallback still works.
    pub async fn mark_provider_limited(&self, _ctx: &Ctx, c: &RunCtx, msg: &str) {
        let now = Utc::now();
        let until = limit_reset(msg, &now)
            .map_or(now + default_provider_cooldown(), |t| t.with_timezone(&Utc));
        let reason = harness_context(msg.trim(), 300);
        if let Err(err) = qr::mark_provider_limited(
            &self.pool,
            c.run.workspace_id,
            &c.spec.harness,
            until,
            &reason,
        )
        .await
        {
            tracing::error!(run = %c.run.id, harness = %c.spec.harness, %err, "record provider limit");
        }
    }

    /// Saves the plan windows a turn's rate-limit events reported, the latest
    /// event per window winning, so the activity orb shows them even where
    /// the API can't check the CLI itself (the microVM backend). Best effort.
    pub async fn record_usage(&self, _ctx: &Ctx, c: &RunCtx, rate_limits: &[Value]) {
        let windows: Vec<_> = rate_limits
            .iter()
            .filter_map(from_claude_event)
            .map(|ev| ev.window)
            .collect();
        if windows.is_empty() {
            return;
        }
        let svc = UsageService::new(self.pool.clone());
        if let Err(err) = svc
            .record(c.run.workspace_id, &c.spec.harness, &windows)
            .await
        {
            tracing::warn!(run = %c.run.id, harness = %c.spec.harness, %err, "record harness usage");
        }
    }
}

/// Points a run at a new target with no session, in `tx`.
async fn reset_session(
    tx: &mut sqlx::PgConnection,
    run_id: Uuid,
    spec: &Value,
    next: &Resolved,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE runs SET resolved_spec=$2, harness=$3, model=$4, harness_session_id=NULL, idle_turns=0, updated_at=now() WHERE id=$1",
    )
    .bind(run_id)
    .bind(spec)
    .bind(&next.harness)
    .bind(&next.model)
    .execute(tx)
    .await
    .map(|_| ())
    .map_err(db)
}

#[cfg(test)]
#[path = "fallback_tests.rs"]
mod tests;
