//! Answering the API's queued plan-login model listings. Port of
//! `server/internal/runner/model_listings.go`.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use futures_util::future::BoxFuture;
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CODEX};

use super::execution::Ctx;
use super::prepare::codex_auth_scope;
use super::runner_lifecycle::Runner;
use crate::chatmodels::store::{self as qm, HarnessModelListing};
use crate::chatmodels::{
    Model, claude_plan_login, key_secret, parse_antigravity_auth, parse_codex_auth,
};
use crate::store::runner as qr;

/// Lists the models a plan login offers (the API image has no harness CLI,
/// so the runner does it). `claim` names the listing's container; `login`
/// is the saved harness secret; `codex_scope` is where a refreshed Codex
/// login is stored ([`codex_auth_scope`](super::prepare::codex_auth_scope)).
pub trait ModelLister: Send + Sync {
    fn list_models<'a>(
        &'a self,
        ctx: &'a Ctx,
        claim: &'a str,
        harness: &'a str,
        login: &'a str,
        codex_scope: &'a str,
    ) -> BoxFuture<'a, Result<Vec<Model>, String>>;
}

/// Caps the throwaway containers listing at once.
const MAX_CONCURRENT_LISTINGS: i32 = 4;
/// Each write recording an outcome gets its own deadline.
const RECORD_TIMEOUT: Duration = Duration::from_secs(10);

/// Joins a CLI's stderr into one line: each line's last carriage-return
/// segment, trimmed, blank lines dropped.
pub fn clean_cli_stderr(raw: &str) -> String {
    raw.split('\n')
        .map(|line| match line.rfind('\r') {
            Some(i) => &line[i + 1..],
            None => line,
        })
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("; ")
}

impl Runner {
    /// Marks every saved model listing as due, so the next picker load
    /// queues a new one: a starting runner may bring a different CLI whose
    /// aliases resolve to newer models. Failure only delays the refresh.
    pub async fn expire_model_listings(&self, ctx: &Ctx) {
        if self.caps.model_lister.is_none() {
            return;
        }
        if let Err(err) = qr::expire_model_listings(&self.pool).await
            && !ctx.is_cancelled()
        {
            tracing::warn!(%err, "expire model listings");
        }
    }

    /// Answers the model-listing requests the API queued for plan logins.
    /// Like sign-ins they take no run slot.
    pub async fn tick_model_listings(self: &Arc<Self>, ctx: &Ctx) {
        let (Some(ml), Some(_)) = (&self.caps.model_lister, &self.secrets) else {
            return;
        };
        while self.listings.fetch_add(1, Ordering::SeqCst) < MAX_CONCURRENT_LISTINGS {
            let l = match qm::claim_model_listing(&self.pool, Some(&self.cfg.id)).await {
                Ok(Some(l)) => l,
                Ok(None) => {
                    self.listings.fetch_sub(1, Ordering::SeqCst);
                    return;
                }
                Err(err) => {
                    self.listings.fetch_sub(1, Ordering::SeqCst);
                    if !ctx.is_cancelled() {
                        tracing::error!(%err, "claim model listing");
                    }
                    return;
                }
            };
            self.wg.add();
            let r = Arc::clone(self);
            let ml = Arc::clone(ml);
            let ctx = ctx.clone();
            tokio::spawn(async move {
                r.run_model_listing(&ctx, ml.as_ref(), l).await;
                r.listings.fetch_sub(1, Ordering::SeqCst);
                r.wg.done();
            });
        }
        self.listings.fetch_sub(1, Ordering::SeqCst); // the attempt that found the cap reached
    }

    async fn run_model_listing(&self, ctx: &Ctx, ml: &dyn ModelLister, l: HarnessModelListing) {
        let fail = |msg: String| {
            let l = &l;
            async move {
                // The caller's context may be what ended; the outcome is
                // still recorded.
                let r = tokio::time::timeout(
                    RECORD_TIMEOUT,
                    qm::fail_model_listing(&self.pool, l.claim_id, &msg),
                )
                .await;
                if let Ok(Err(err)) = r {
                    tracing::warn!(workspace = %l.workspace_id, harness = %l.harness, %err, "fail model listing");
                }
            }
        };
        let Some(secrets) = &self.secrets else { return };
        let login = secrets.reveal(l.workspace_id, key_secret(&l.harness)).await;
        if ctx.is_cancelled() {
            return; // shutting down: the claim times out and another runner retries
        }
        let (label, plan_login, bad) = match (l.harness.as_str(), &login) {
            (HARNESS_CODEX, Ok(v)) => (
                "ChatGPT",
                parse_codex_auth(v).is_some(),
                "The saved login isn't a Claude or ChatGPT plan login.",
            ),
            (HARNESS_ANTIGRAVITY, Ok(v)) => (
                "Antigravity",
                parse_antigravity_auth(v).is_some(),
                "The saved login isn't a valid Antigravity login.",
            ),
            (HARNESS_ANTIGRAVITY, Err(_)) => (
                "Antigravity",
                false,
                "The saved login isn't a valid Antigravity login.",
            ),
            (HARNESS_CODEX, Err(_)) => (
                "ChatGPT",
                false,
                "The saved login isn't a Claude or ChatGPT plan login.",
            ),
            (_, Ok(v)) => (
                "Claude",
                claude_plan_login(v),
                "The saved login isn't a Claude or ChatGPT plan login.",
            ),
            (_, Err(_)) => (
                "Claude",
                false,
                "The saved login isn't a Claude or ChatGPT plan login.",
            ),
        };
        let login = match login {
            Ok(v) if plan_login => v,
            _ => {
                fail(bad.to_string()).await;
                return;
            }
        };
        let claim = l.claim_id.map(|c| c.to_string()).unwrap_or_default();
        let scope = codex_auth_scope(l.workspace_id, None);
        let models = match ml
            .list_models(ctx, &claim, &l.harness, &login, &scope)
            .await
        {
            Ok(m) => m,
            Err(err) => {
                // The error can carry CLI output; keep it out of the database.
                tracing::warn!(workspace = %l.workspace_id, harness = %l.harness, %err, "list models");
                if !ctx.is_cancelled() {
                    fail(format!(
                        "Couldn't list models with the saved {label} login. Sign in again in Settings."
                    ))
                    .await;
                }
                return;
            }
        };
        if models.is_empty() {
            fail("No chat models available.".into()).await;
            return;
        }
        let Ok(b) = serde_json::to_value(&models) else {
            fail(format!(
                "Couldn't list models with the saved {label} login. Sign in again in Settings."
            ))
            .await;
            return;
        };
        let r = tokio::time::timeout(
            RECORD_TIMEOUT,
            qm::finish_model_listing(&self.pool, l.claim_id, &b),
        )
        .await;
        if let Ok(Err(err)) = r {
            tracing::warn!(workspace = %l.workspace_id, harness = %l.harness, %err, "finish model listing");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_cli_stderr_keeps_last_carriage_segment() {
        assert_eq!(
            clean_cli_stderr("loading\rdone \n\n  error: bad\n"),
            "done; error: bad"
        );
    }
}
