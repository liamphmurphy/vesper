//! Listing a plan login's models through a runner.
//!
//! The API queues a request in `harness_model_listings`; a runner answers by
//! running the harness CLI in a throwaway container. Results are cached per
//! login (the secret's version), so only a new login or an old listing asks
//! again. Queries go through the listing's own pool, never a caller's
//! transaction: a request inside an uncommitted transaction would be
//! invisible to the runner, and waiting would hold the transaction's locks.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use tokio::time::{Instant, MissedTickBehavior};

use super::catalog::{PlanModelsFn, PlanQuery};
use super::store::{self, HarnessModelListing};
use super::{DiscoverError, LISTING_UNAVAILABLE_MESSAGE, Model, key_secret};

/// Default TTL for cached plan-login model listings (1 hour).
pub const DEFAULT_LISTING_TTL: Duration = Duration::from_secs(3600);

/// Lists plan-login models through a runner. Zero
/// durations take the defaults: wait 20s, TTL 1h, poll 250ms, failure
/// backoff 1m.
#[derive(Clone, Debug)]
pub struct QueuedListings {
    pub pool: PgPool,
    /// How long a waiting call waits for the runner before falling back to
    /// older models or an error.
    pub wait: Duration,
    /// How long a listing stays fresh.
    pub ttl: Duration,
    /// How often a wait checks for the answer.
    pub poll: Duration,
    /// How long a failure is reported without asking again.
    pub fail_backoff: Duration,
}

fn or_default(d: Duration, default: Duration) -> Duration {
    if d.is_zero() { default } else { d }
}

fn unavailable() -> DiscoverError {
    DiscoverError::msg(LISTING_UNAVAILABLE_MESSAGE)
}

fn to_chrono(d: Duration) -> chrono::Duration {
    chrono::Duration::from_std(d).unwrap_or(chrono::Duration::MAX)
}

fn elapsed(t: DateTime<Utc>) -> chrono::Duration {
    Utc::now().signed_duration_since(t)
}

/// Whether at least `d` has passed since `t`.
fn older_than(t: DateTime<Utc>, d: Duration) -> bool {
    elapsed(t) >= to_chrono(d)
}

impl QueuedListings {
    pub fn new(pool: PgPool) -> QueuedListings {
        QueuedListings {
            pool,
            wait: Duration::ZERO,
            ttl: Duration::ZERO,
            poll: Duration::ZERO,
            fail_backoff: Duration::ZERO,
        }
    }

    /// This listing as a [`super::Catalog::plan_models`].
    pub fn plan_models_fn(self: Arc<Self>) -> PlanModelsFn {
        Arc::new(move |q| {
            let l = self.clone();
            Box::pin(async move { l.models(&q).await })
        })
    }

    /// The models of `q.harness`'s plan login. Errors are public-safe.
    /// Without `q.wait` it only queues the request and answers from what is
    /// cached.
    pub async fn models(&self, q: &PlanQuery) -> Result<Vec<Model>, DiscoverError> {
        let wait_for = or_default(self.wait, Duration::from_secs(20));
        let ttl = or_default(self.ttl, DEFAULT_LISTING_TTL);
        let poll = or_default(self.poll, Duration::from_millis(250));
        let backoff = or_default(self.fail_backoff, Duration::from_secs(60));
        let strict = q.current_login_only;
        let force = q.force_refresh;
        let (ws, harness) = (q.ws, q.harness.as_str());

        let sv = match store::secret_version(&self.pool, ws, key_secret(harness)).await {
            Ok(Some(sv)) => sv,
            Ok(None) => {
                tracing::warn!(workspace = %ws, harness, "plan models: read login version: no secret");
                return Err(unavailable());
            }
            Err(err) => {
                tracing::warn!(workspace = %ws, harness, %err, "plan models: read login version");
                return Err(unavailable());
            }
        };
        let mut row = match store::get_model_listing(&self.pool, ws, harness).await {
            Ok(row) => row,
            Err(err) => {
                tracing::warn!(workspace = %ws, harness, %err, "plan models: read listing");
                return Err(unavailable());
            }
        };
        if !force && let Some(r) = &row {
            let models = listed_models(r);
            if !models.is_empty()
                && current(r, &sv)
                && r.listed_at.is_some_and(|t| !older_than(t, ttl))
            {
                return Ok(models);
            }
            if r.status == "failed"
                && r.login_version == sv
                && r.finished_at.is_some_and(|t| !older_than(t, backoff))
            {
                return if strict {
                    Err(failure(&r.error))
                } else {
                    listing_failure(r)
                };
            }
        }
        let in_flight = row.as_ref().is_some_and(|r| {
            r.login_version == sv && (r.status == "pending" || r.status == "running")
        });
        if !in_flight
            && let Err(err) = store::request_model_listing(&self.pool, ws, harness, &sv).await
        {
            tracing::warn!(workspace = %ws, harness, %err, "plan models: request listing");
            return Err(unavailable());
        }
        // Expired or older-login models are served at once while the runner
        // refreshes them: only a login with nothing listed yet (or an explicit
        // manual refresh) waits.
        if !force && let Some(r) = &row {
            let models = listed_models(r);
            if !models.is_empty() && (!strict || current(r, &sv)) {
                return Ok(models);
            }
        }
        // A request nobody has answered for longer than a wait means the
        // runner isn't there; waiting again would only repeat the delay.
        let stale_request = in_flight
            && row
                .as_ref()
                .is_some_and(|r| elapsed(r.requested_at) > to_chrono(wait_for));
        if !q.wait || stale_request {
            return Err(DiscoverError::StillChecking);
        }

        let timeout = tokio::time::sleep(wait_for);
        tokio::pin!(timeout);
        let mut tick = tokio::time::interval_at(Instant::now() + poll, poll);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let expired = tokio::select! {
                () = &mut timeout => true, // one last look: the answer may have landed between polls
                _ = tick.tick() => false,
            };
            if let Ok(Some(r)) = store::get_model_listing(&self.pool, ws, harness).await {
                if r.status == "done" && current(&r, &sv) {
                    let models = listed_models(&r);
                    if !models.is_empty() {
                        return Ok(models);
                    }
                }
                if r.status == "failed" && r.login_version == sv {
                    return if strict {
                        Err(failure(&r.error))
                    } else {
                        listing_failure(&r)
                    };
                }
                row = Some(r);
            }
            if expired {
                if strict && !row.as_ref().is_some_and(|r| current(r, &sv)) {
                    return Err(DiscoverError::StillChecking);
                }
                return fallback(row.as_ref());
            }
        }
    }
}

/// A refresh failure must not hide the last successful listing; the failure
/// and its backoff stay on the row so serving cached models doesn't retry
/// in a loop.
fn listing_failure(row: &HarnessModelListing) -> Result<Vec<Model>, DiscoverError> {
    let models = listed_models(row);
    if models.is_empty() {
        Err(failure(&row.error))
    } else {
        Ok(models)
    }
}

fn failure(msg: &str) -> DiscoverError {
    if msg.is_empty() {
        unavailable()
    } else {
        DiscoverError::msg(msg)
    }
}

/// What a wait that ran out returns: older models beat none.
fn fallback(row: Option<&HarnessModelListing>) -> Result<Vec<Model>, DiscoverError> {
    match row.map(listed_models) {
        Some(models) if !models.is_empty() => Ok(models),
        _ => Err(DiscoverError::StillChecking),
    }
}

fn listed_models(row: &HarnessModelListing) -> Vec<Model> {
    serde_json::from_value::<Option<Vec<Model>>>(row.models.clone())
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Whether `row`'s models were listed for login version `sv`.
fn current(row: &HarnessModelListing, sv: &str) -> bool {
    row.models_version.as_deref() == Some(sv)
}
