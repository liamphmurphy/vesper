//! Answering the API's queued plan-login usage checks.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sqlx::PgPool;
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
        let result = match usage_precheck(&c.harness, &login) {
            Some(r) => r,
            None => {
                let l = login.as_deref().unwrap_or_default();
                let claim = c.claim_id.map(|id| id.to_string()).unwrap_or_default();
                let scope = codex_auth_scope(c.workspace_id, None);
                let r = up.probe_usage(ctx, &claim, &c.harness, l, &scope).await;
                if ctx.is_cancelled() {
                    return;
                }
                r
            }
        };
        let login_text = login.unwrap_or_default();
        // The caller's context may be what ended; the outcome is still recorded.
        let _ = tokio::time::timeout(
            Duration::from_secs(10),
            settle_usage_check(&self.pool, &c, &login_text, result),
        )
        .await;
    }
}

/// The outcome of a usage check that needs no CLI, or `None` when the login
/// should be probed: a missing login or an API key has no plan windows, and
/// a login that couldn't be read is retried like any failed check.
pub fn usage_precheck(
    harness: &str,
    login: &Result<String, AppError>,
) -> Option<Result<Snapshot, ProbeError>> {
    let signed_out = || ProbeError::SignedOut(Box::new(Snapshot::empty(harness, Utc::now())));
    match login {
        Err(AppError::NotFound) => Some(Err(signed_out())),
        // Not the person's to fix: back off as for any failed check.
        Err(e) => Some(Err(ProbeError::Failed(e.to_string()))),
        // An API key has no plan windows; it never reaches the CLI.
        Ok(l) if !plan_login(harness, l) => Some(Err(signed_out())),
        Ok(_) => None,
    }
}

/// Saves a claimed usage check's outcome, clears a provider limit a fresh
/// reading shows has lifted, and finishes the claim with the right back-off.
/// `login` is the saved harness secret the check used (empty if none).
pub async fn settle_usage_check(
    pool: &PgPool,
    c: &HarnessUsageCheck,
    login: &str,
    mut result: Result<Snapshot, ProbeError>,
) {
    if let Err(err) = &result
        && !matches!(err, ProbeError::SignedOut(_) | ProbeError::Outdated)
    {
        // The error can carry CLI output; it goes to the log only.
        tracing::warn!(workspace = %c.workspace_id, harness = %c.harness, %err, "check harness usage");
    }
    let svc = UsageService::new(pool.clone());
    // Legacy setup-tokens can't answer active usage calls, so a
    // signed-out reply mustn't wipe windows observed during turns.
    if c.harness == HARNESS_CLAUDE_CODE
        && claude_oauth_token(login)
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
        && let Err(err) = qr::clear_provider_limit(pool, c.workspace_id, &c.harness).await
    {
        tracing::warn!(workspace = %c.workspace_id, harness = %c.harness, %err, "clear provider limit");
    }
    let wait = svc.settle(c.workspace_id, &c.harness, result).await;
    let retry_after = Utc::now() + chrono::Duration::from_std(wait).unwrap_or_default();
    if let Err(err) = qu::finish_usage_check(pool, c.claim_id, retry_after).await {
        tracing::warn!(workspace = %c.workspace_id, harness = %c.harness, %err, "finish usage check");
    }
}

/// Encodes a node's usage probe for a `UsageCheck` job reply: `Ok` is the
/// job's output, `Err` its error. [`node_usage_result`] reads it back.
pub fn node_usage_output(result: Result<Snapshot, ProbeError>) -> Result<Value, String> {
    match result {
        Ok(snap) => Ok(json!({ "status": "ok", "plan": snap.plan, "windows": snap.windows })),
        Err(ProbeError::SignedOut(snap)) => Ok(json!({
            "status": "signed_out",
            "plan": snap.plan,
            "message": "provider login is signed out",
        })),
        Err(ProbeError::Outdated) => Ok(json!({
            "status": "outdated",
            "message": "harness CLI is outdated",
        })),
        Err(ProbeError::Failed(msg)) => Err(msg),
        Err(ProbeError::Io(err)) => Err(err.to_string()),
    }
}

/// Reads a `UsageCheck` job reply ([`node_usage_output`]) back into the
/// probe's outcome for [`settle_usage_check`].
pub fn node_usage_result(
    harness: &str,
    ok: bool,
    output: &Value,
    error: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Snapshot, ProbeError> {
    if !ok {
        return Err(ProbeError::Failed(
            error.unwrap_or("usage check failed").to_owned(),
        ));
    }
    let mut snap = Snapshot::empty(harness, now);
    if let Some(plan) = output.get("plan").and_then(Value::as_str) {
        plan.clone_into(&mut snap.plan);
    }
    match output.get("status").and_then(Value::as_str) {
        Some("ok") => {
            let windows = output.get("windows").cloned().unwrap_or_else(|| json!([]));
            snap.windows = serde_json::from_value(windows)
                .map_err(|e| ProbeError::Failed(format!("usage check reply: {e}")))?;
            snap.available = true;
            Ok(snap)
        }
        Some("signed_out") => Err(ProbeError::SignedOut(Box::new(snap))),
        Some("outdated") => Err(ProbeError::Outdated),
        other => Err(ProbeError::Failed(format!(
            "usage check reply has unknown status {other:?}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use uuid::Uuid;
    use vesper_db::testdb;

    use super::*;
    use crate::chatmodels::store::secret_version;
    use crate::usage::Kind;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 13, 9, 0, 0).unwrap()
    }

    fn reading() -> Snapshot {
        Snapshot {
            harness: HARNESS_CLAUDE_CODE.into(),
            plan: "max".into(),
            available: true,
            observed_at: now(),
            windows: vec![Window {
                id: "five_hour".into(),
                kind: Kind::Session,
                label: "Session".into(),
                used_percent: 37.0,
                resets_at: Some(now() + chrono::Duration::hours(2)),
            }],
        }
    }

    /// What a node answers is read back as the probe's own outcome.
    #[test]
    fn node_usage_reply_round_trips() {
        let back = |r| match node_usage_output(r) {
            Ok(out) => node_usage_result(HARNESS_CLAUDE_CODE, true, &out, None, now()),
            Err(msg) => {
                node_usage_result(HARNESS_CLAUDE_CODE, false, &Value::Null, Some(&msg), now())
            }
        };
        let snap = back(Ok(reading())).unwrap();
        assert_eq!(snap, reading());

        let mut signed = Snapshot::empty(HARNESS_CLAUDE_CODE, now());
        signed.plan = "pro".into();
        match back(Err(ProbeError::SignedOut(Box::new(signed)))) {
            Err(ProbeError::SignedOut(s)) => assert!(s.plan == "pro" && !s.available, "{s:?}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            back(Err(ProbeError::Outdated)),
            Err(ProbeError::Outdated)
        ));
        match back(Err(ProbeError::Failed("vm failed".into()))) {
            Err(ProbeError::Failed(m)) => assert_eq!(m, "vm failed"),
            other => panic!("{other:?}"),
        }
        let odd = node_usage_result(
            HARNESS_CLAUDE_CODE,
            true,
            &json!({"status": "?"}),
            None,
            now(),
        );
        assert!(matches!(odd, Err(ProbeError::Failed(_))), "{odd:?}");
    }

    #[test]
    fn usage_precheck_skips_logins_without_plan_windows() {
        let missing = usage_precheck(HARNESS_CLAUDE_CODE, &Err(AppError::NotFound));
        assert!(
            matches!(missing, Some(Err(ProbeError::SignedOut(_)))),
            "{missing:?}"
        );
        let api_key = usage_precheck(HARNESS_CLAUDE_CODE, &Ok("sk-ant-api03-x".into()));
        assert!(
            matches!(api_key, Some(Err(ProbeError::SignedOut(_)))),
            "{api_key:?}"
        );
        let broken = usage_precheck(HARNESS_CLAUDE_CODE, &Err(AppError::internal("boom")));
        assert!(
            matches!(broken, Some(Err(ProbeError::Failed(_)))),
            "{broken:?}"
        );
    }

    /// A node's reading reaches the orb, lifts a provider limit it shows has
    /// passed, and finishes the queued check.
    #[tokio::test]
    async fn settle_usage_check_saves_a_node_reading() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return eprintln!("skipping: {e}"),
            Err(e) => panic!("{e}"),
        };
        let pool = &db.pool;
        let ws: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (name, slug) VALUES ('W', 'usage-node') RETURNING id",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        let user: Uuid = sqlx::query_scalar(
            "INSERT INTO users (workspace_id, name, email, initials, password_hash)
             VALUES ($1, 'Owner', 'owner@example.com', 'O', 'x') RETURNING id",
        )
        .bind(ws)
        .fetch_one(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO secrets (id, workspace_id, name, grants_scope, nonce, ciphertext, created_by_user_id)
             VALUES ($1, $2, $3, NULL, $4, '\\x00', $5)",
        )
        .bind(Uuid::new_v4())
        .bind(ws)
        .bind(key_secret(HARNESS_CLAUDE_CODE))
        .bind(&Uuid::new_v4().as_bytes()[..12])
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
        qr::mark_provider_limited(
            pool,
            ws,
            HARNESS_CLAUDE_CODE,
            Utc::now() + chrono::Duration::hours(1),
            "limited",
        )
        .await
        .unwrap();
        let version = secret_version(pool, ws, key_secret(HARNESS_CLAUDE_CODE))
            .await
            .unwrap()
            .unwrap();
        qu::request_usage_check(pool, ws, HARNESS_CLAUDE_CODE, &version)
            .await
            .unwrap();
        let c = qu::claim_usage_check(pool, Some("node-link-control-plane"))
            .await
            .unwrap()
            .expect("a queued check");

        let mut snap = reading();
        snap.observed_at = Utc::now();
        snap.windows[0].resets_at = Some(Utc::now() + chrono::Duration::hours(2));
        let out = node_usage_output(Ok(snap)).unwrap();
        let result = node_usage_result(&c.harness, true, &out, None, Utc::now());
        settle_usage_check(pool, &c, "", result).await;

        let readings = UsageService::new(pool.clone()).readings(ws).await.unwrap();
        let r = &readings[HARNESS_CLAUDE_CODE];
        assert!(
            r.available
                && r.plan == "max"
                && r.windows.len() == 1
                && r.windows[0].used_percent == 37.0,
            "{r:?}"
        );
        let limited: i64 =
            sqlx::query_scalar("SELECT count(*) FROM provider_limits WHERE workspace_id = $1")
                .bind(ws)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(limited, 0, "provider limit not cleared");
        let in_flight = qu::usage_checks_in_flight(pool, ws).await.unwrap();
        assert!(in_flight.is_empty(), "{in_flight:?}");
        db.close().await;
    }
}
