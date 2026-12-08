//! Answering the API's queued plan-login usage checks. Port of
//! `server/internal/runner/usage_checks.go`.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use chrono::Utc;
use futures_util::future::BoxFuture;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX};

use super::execution::Ctx;
use super::prepare::codex_auth_scope;
use super::runner_lifecycle::Runner;
use crate::chatmodels::key_secret;
use crate::chatmodels::{
    claude_oauth_token, claude_plan_login, parse_antigravity_auth, parse_codex_auth,
};
use crate::store::runner as qr;
use crate::usage::store::{self as qu, HarnessUsageCheck};
use crate::usage::{ProbeError, Service as UsageService, Snapshot, Window, current};

/// Reads a plan login's allowance (the API image has no harness CLI, so the
/// runner does it). `claim` names the check's container; `login` is the
/// saved harness secret; `codex_scope` is where a refreshed Codex login is
/// stored.
pub trait UsageProber: Send + Sync {
    fn probe_usage<'a>(
        &'a self,
        ctx: &'a Ctx,
        claim: &'a str,
        harness: &'a str,
        login: &'a str,
        codex_scope: &'a str,
    ) -> BoxFuture<'a, Result<Snapshot, ProbeError>>;
}

/// Caps the throwaway containers checking at once.
const MAX_CONCURRENT_USAGE_CHECKS: i32 = 2;

/// Whether any window is used up.
pub fn usage_exhausted(ws: &[Window]) -> bool {
    ws.iter().any(|w| w.used_percent >= 100.0)
}

/// Whether a saved harness secret is a subscription login rather than an
/// API key.
pub fn plan_login(harness: &str, login: &str) -> bool {
    match harness {
        HARNESS_CODEX => parse_codex_auth(login).is_some(),
        HARNESS_CLAUDE_CODE => claude_plan_login(login),
        HARNESS_ANTIGRAVITY => parse_antigravity_auth(login).is_some(),
        _ => false,
    }
}

impl Runner {
    /// Answers the usage checks the API queued while someone watches the
    /// activity orb. Like sign-ins they take no run slot.
    pub async fn tick_usage_checks(self: &Arc<Self>, ctx: &Ctx) {
        let (Some(up), Some(_)) = (&self.caps.usage_prober, &self.secrets) else {
            return;
        };
        while self.usage_checks.fetch_add(1, Ordering::SeqCst) < MAX_CONCURRENT_USAGE_CHECKS {
            let c = match qu::claim_usage_check(&self.pool, Some(&self.cfg.id)).await {
                Ok(Some(c)) => c,
                Ok(None) => {
                    self.usage_checks.fetch_sub(1, Ordering::SeqCst);
                    return;
                }
                Err(err) => {
                    self.usage_checks.fetch_sub(1, Ordering::SeqCst);
                    if !ctx.is_cancelled() {
                        tracing::error!(%err, "claim usage check");
                    }
                    return;
                }
            };
            self.wg.add();
            let r = Arc::clone(self);
            let up = Arc::clone(up);
            let ctx = ctx.clone();
            tokio::spawn(async move {
                r.run_usage_check(&ctx, up.as_ref(), c).await;
                r.usage_checks.fetch_sub(1, Ordering::SeqCst);
                r.wg.done();
            });
        }
        self.usage_checks.fetch_sub(1, Ordering::SeqCst); // the attempt that found the cap reached
    }

    async fn run_usage_check(&self, ctx: &Ctx, up: &dyn UsageProber, c: HarnessUsageCheck) {
        let Some(secrets) = &self.secrets else { return };
        let login = secrets.reveal(c.workspace_id, key_secret(&c.harness)).await;
        if ctx.is_cancelled() {
            return; // shutting down: the claim times out and another runner retries
        }
        let signed_out =
            || ProbeError::SignedOut(Box::new(Snapshot::empty(&c.harness, Utc::now())));
        let login_text = login.as_ref().map(String::clone).unwrap_or_default();
        let mut result: Result<Snapshot, ProbeError> = match &login {
            Err(AppError::NotFound) => Err(signed_out()),
            // Not the person's to fix: back off as for any failed check.
            Err(e) => Err(ProbeError::Failed(e.to_string())),
            // An API key has no plan windows; it never reaches the CLI.
            Ok(l) if !plan_login(&c.harness, l) => Err(signed_out()),
            Ok(l) => {
                let claim = c.claim_id.map(|id| id.to_string()).unwrap_or_default();
                let scope = codex_auth_scope(c.workspace_id, None);
                let r = up.probe_usage(ctx, &claim, &c.harness, l, &scope).await;
                if ctx.is_cancelled() {
                    return;
                }
                r
            }
        };
        if let Err(err) = &result
            && !matches!(err, ProbeError::SignedOut(_) | ProbeError::Outdated)
        {
            // The error can carry CLI output; it goes to the log only.
            tracing::warn!(workspace = %c.workspace_id, harness = %c.harness, %err, "check harness usage");
        }
        // The caller's context may be what ended; the outcome is still recorded.
        let settle = async move {
            let svc = UsageService::new(self.pool.clone());
            // Legacy setup-tokens can't answer active usage calls, so a
            // signed-out reply mustn't wipe windows observed during turns.
            if c.harness == HARNESS_CLAUDE_CODE
                && claude_oauth_token(&login_text)
                && matches!(result, Err(ProbeError::SignedOut(_)))
                && let Ok(readings) = svc.readings(c.workspace_id).await
                && let Some(prev) = readings.get(&c.harness)
                && prev.available
                && !current(&prev.windows, Utc::now()).is_empty()
            {
                result = Err(ProbeError::Outdated);
            }
            if let Ok(snap) = &result
                && snap.available
                && !snap.windows.is_empty()
                && !usage_exhausted(&snap.windows)
                && let Err(err) =
                    qr::clear_provider_limit(&self.pool, c.workspace_id, &c.harness).await
            {
                tracing::warn!(workspace = %c.workspace_id, harness = %c.harness, %err, "clear provider limit");
            }
            let wait = svc.settle(c.workspace_id, &c.harness, result).await;
            let retry_after = Utc::now() + chrono::Duration::from_std(wait).unwrap_or_default();
            if let Err(err) = qu::finish_usage_check(&self.pool, c.claim_id, retry_after).await {
                tracing::warn!(workspace = %c.workspace_id, harness = %c.harness, %err, "finish usage check");
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(10), settle).await;
    }
}
