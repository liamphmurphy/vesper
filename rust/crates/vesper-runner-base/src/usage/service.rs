//! Saves usage readings and keeps them fresh.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use futures_util::future::BoxFuture;
use sqlx::PgPool;
use tokio::time::Instant;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX};

use super::parse::{Snapshot, Window, current, merge, normalize_antigravity_window_label, sort};
use super::probe::{PROBE_TIMEOUT, ProbeError, probe};
use super::store;
use crate::chatmodels;

/// The harnesses with plan allowances, in display order.
pub const HARNESSES: [&str; 3] = [HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_ANTIGRAVITY];

/// How long a reading stands before a check asks again.
pub const FRESH: Duration = Duration::from_secs(2 * 60);
/// [`FRESH`] for checks a runner answers: each one starts a container, so
/// they ask less often.
pub const QUEUED_FRESH: Duration = Duration::from_secs(5 * 60);
/// Waits out a check that didn't answer.
const FAILED_RETRY: Duration = Duration::from_secs(10 * 60);
/// Waits out what only the person can fix: a CLI that's missing, signed out
/// or too old.
const SETTLED_RETRY: Duration = Duration::from_secs(30 * 60);

/// Checks a harness through its CLI.
pub type ProbeFn =
    Arc<dyn Fn(String) -> BoxFuture<'static, Result<Snapshot, ProbeError>> + Send + Sync>;

/// The service's clock; tests replace it.
pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

fn delta(d: Duration) -> TimeDelta {
    TimeDelta::from_std(d).unwrap_or(TimeDelta::MAX)
}

/// Local checks' state, by `workspace/harness`.
#[derive(Default)]
struct LocalChecks {
    /// Earliest next check.
    next: HashMap<String, DateTime<Utc>>,
    busy: HashMap<String, bool>,
}

/// Saves readings and keeps them fresh. Clones share state.
#[derive(Clone)]
pub struct Service {
    pub pool: PgPool,
    /// Checks a harness through its CLI, as on the fake backend.
    pub probe: Option<ProbeFn>,
    /// Asks a runner instead (`harness_usage_checks`), where the CLIs and
    /// their logins live in VMs. With neither, readings come only from runs
    /// ([`Service::record`]).
    pub queued: bool,
    pub now: Clock,
    local: Arc<Mutex<LocalChecks>>,
}

impl Service {
    /// A service that only records readings; set [`Service::probe`] or
    /// [`Service::queued`] to check.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            probe: None,
            queued: false,
            now: Arc::new(Utc::now),
            local: Arc::default(),
        }
    }

    /// [`probe`] on the host, for [`Service::probe`] on the fake backend.
    pub fn host_probe() -> ProbeFn {
        Arc::new(|harness| Box::pin(async move { probe(&harness).await }))
    }

    fn now(&self) -> DateTime<Utc> {
        (self.now)()
    }

    fn local(&self) -> MutexGuard<'_, LocalChecks> {
        // The map stays consistent even if a holder panicked mid-update.
        self.local.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Replaces a harness's reading.
    pub async fn save(&self, ws: Uuid, snap: &Snapshot) -> Result<(), AppError> {
        let windows =
            serde_json::to_value(current(&snap.windows, self.now())).map_err(AppError::internal)?;
        store::save_provider_usage(
            &self.pool,
            ws,
            &snap.harness,
            &snap.plan,
            snap.available,
            &windows,
            snap.observed_at,
        )
        .await
        .map_err(AppError::internal)
    }

    /// Lays windows a run reported over the saved reading, keeping the plan
    /// and the windows the run didn't mention.
    pub async fn record(
        &self,
        ws: Uuid,
        harness: &str,
        windows: &[Window],
    ) -> Result<(), AppError> {
        if windows.is_empty() {
            return Ok(());
        }
        let mut snap = Snapshot::empty(harness, self.now());
        snap.available = true;
        let row = store::provider_usage_for(&self.pool, ws, harness)
            .await
            .map_err(AppError::internal)?;
        let old = match row {
            Some(row) => {
                snap.plan = row.plan;
                serde_json::from_value(row.windows).unwrap_or_default()
            }
            None => Vec::new(),
        };
        snap.windows = merge(&old, windows, snap.observed_at);
        self.save(ws, &snap).await
    }

    /// The saved readings by harness, with renewed windows dropped.
    pub async fn readings(&self, ws: Uuid) -> Result<HashMap<String, Snapshot>, AppError> {
        let rows = store::provider_usage(&self.pool, ws)
            .await
            .map_err(AppError::internal)?;
        let now = self.now();
        Ok(rows
            .into_iter()
            .map(|r| {
                let mut windows: Vec<Window> =
                    serde_json::from_value(r.windows).unwrap_or_default();
                if r.harness == HARNESS_ANTIGRAVITY {
                    for w in &mut windows {
                        w.label = normalize_antigravity_window_label(w.kind, &w.label);
                    }
                    sort(&mut windows);
                }
                let snap = Snapshot {
                    harness: r.harness.clone(),
                    plan: r.plan,
                    available: r.available,
                    windows: current(&windows, now),
                    observed_at: r.observed_at,
                };
                (r.harness, snap)
            })
            .collect())
    }

    /// Starts a check of each harness whose reading is due and returns at
    /// once; results show on a later poll. Local checks run in the
    /// background, never overlap for a harness, and wait after a failure;
    /// queued checks are left to a runner, which keeps the same back-off in
    /// the queue. Must run inside a Tokio runtime.
    pub async fn refresh(&self, ws: Uuid, readings: &HashMap<String, Snapshot>) {
        if let Some(probe) = &self.probe {
            self.refresh_local(probe, ws, readings);
        } else if self.queued {
            self.refresh_queued(ws, readings).await;
        }
    }

    fn refresh_local(&self, probe: &ProbeFn, ws: Uuid, readings: &HashMap<String, Snapshot>) {
        let now = self.now();
        let mut local = self.local();
        for h in HARNESSES {
            let key = format!("{ws}/{h}");
            if local.busy.get(&key).copied().unwrap_or(false)
                || local.next.get(&key).is_some_and(|next| now < *next)
            {
                continue;
            }
            if readings
                .get(h)
                .is_some_and(|r| now - r.observed_at < delta(FRESH))
            {
                continue;
            }
            local.busy.insert(key.clone(), true);
            let svc = self.clone();
            let probe = Arc::clone(probe);
            tokio::spawn(async move { svc.check(probe, ws, h, key).await });
        }
    }

    /// Asks a runner to check each harness whose reading is stale. Best
    /// effort: the orb still shows the last reading if this fails.
    async fn refresh_queued(&self, ws: Uuid, readings: &HashMap<String, Snapshot>) {
        let now = self.now();
        for h in HARNESSES {
            if readings
                .get(h)
                .is_some_and(|r| now - r.observed_at < delta(QUEUED_FRESH))
            {
                continue;
            }
            let result =
                match chatmodels::store::secret_version(&self.pool, ws, chatmodels::key_secret(h))
                    .await
                {
                    Ok(None) => {
                        // No login, so no limits: say so rather than "not read yet".
                        if let Err(err) = self.save(ws, &Snapshot::empty(h, now)).await {
                            tracing::warn!(harness = h, %err, "save harness usage");
                        }
                        continue;
                    }
                    Ok(Some(version)) => {
                        store::request_usage_check(&self.pool, ws, h, &version).await
                    }
                    Err(err) => Err(err),
                };
            if let Err(err) = result {
                tracing::warn!(harness = h, %err, "queue harness usage check");
            }
        }
    }

    /// The harnesses with a check in flight, for the orb.
    pub async fn checking(&self, ws: Uuid) -> Result<HashMap<String, bool>, AppError> {
        if self.queued {
            let hs = store::usage_checks_in_flight(&self.pool, ws)
                .await
                .map_err(AppError::internal)?;
            return Ok(hs.into_iter().map(|h| (h, true)).collect());
        }
        Ok(self.local_busy(ws))
    }

    fn local_busy(&self, ws: Uuid) -> HashMap<String, bool> {
        let local = self.local();
        HARNESSES
            .iter()
            .map(|h| {
                let busy = local
                    .busy
                    .get(&format!("{ws}/{h}"))
                    .copied()
                    .unwrap_or(false);
                ((*h).to_owned(), busy)
            })
            .collect()
    }

    async fn check(&self, probe: ProbeFn, ws: Uuid, harness: &'static str, key: String) {
        // One budget for the check and saving what it found.
        let deadline = Instant::now() + PROBE_TIMEOUT + Duration::from_secs(5);
        let result = tokio::time::timeout_at(deadline, probe(harness.to_owned()))
            .await
            .unwrap_or_else(|_| Err(ProbeError::Failed("usage check timed out".to_owned())));
        let (wait, save) = self.outcome(harness, result);
        if let Some(snap) = save {
            match tokio::time::timeout_at(deadline, self.save(ws, &snap)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => tracing::warn!(harness, %err, "save harness usage"),
                Err(_) => tracing::warn!(harness, "save harness usage: timed out"),
            }
        }
        let next = self.now() + delta(wait);
        let mut local = self.local();
        local.busy.insert(key.clone(), false);
        local.next.insert(key, next);
    }

    /// Saves what a check found and returns how long to wait before the
    /// next one. A signed-out CLI is saved too, so the orb can say limits
    /// don't apply rather than nothing; a failed or outdated check keeps the
    /// last reading.
    pub async fn settle(
        &self,
        ws: Uuid,
        harness: &str,
        result: Result<Snapshot, ProbeError>,
    ) -> Duration {
        let (wait, save) = self.outcome(harness, result);
        if let Some(snap) = save
            && let Err(err) = self.save(ws, &snap).await
        {
            tracing::warn!(harness, %err, "save harness usage");
        }
        wait
    }

    /// The back-off for a check's result and the reading to save, if any.
    fn outcome(
        &self,
        harness: &str,
        result: Result<Snapshot, ProbeError>,
    ) -> (Duration, Option<Snapshot>) {
        match result {
            Ok(snap) => (FRESH, Some(snap)),
            Err(ProbeError::SignedOut(snap)) => {
                let mut snap = *snap;
                snap.harness = harness.to_owned();
                snap.available = false;
                snap.observed_at = self.now();
                (SETTLED_RETRY, Some(snap))
            }
            Err(ProbeError::Outdated) => (SETTLED_RETRY, None),
            Err(err) => {
                tracing::debug!(harness, %err, "harness usage check");
                (FAILED_RETRY, None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use sqlx::PgPool;
    use vesper_db::testdb::{self, TestDb};

    use super::*;
    use crate::usage::parse::Kind;

    async fn migrated() -> Option<TestDb> {
        match testdb::new().await {
            Ok(db) => Some(db),
            Err(e) if e.is_skip() => {
                eprintln!("skipping: {e}");
                None
            }
            Err(e) => panic!("{e}"),
        }
    }

    struct QueuedEnv {
        db: TestDb,
        svc: Service,
        ws: Uuid,
        user: Uuid,
    }

    impl QueuedEnv {
        async fn new() -> Option<Self> {
            let db = migrated().await?;
            let ws: Uuid = sqlx::query_scalar(
                "INSERT INTO workspaces (name, slug) VALUES ('W', 'usage-test') RETURNING id",
            )
            .fetch_one(&db.pool)
            .await
            .unwrap();
            let user: Uuid = sqlx::query_scalar(
                "INSERT INTO users (workspace_id, name, email, initials, password_hash)
                 VALUES ($1, 'Owner', 'owner@example.com', 'O', 'x') RETURNING id",
            )
            .bind(ws)
            .fetch_one(&db.pool)
            .await
            .unwrap();
            let mut svc = Service::new(db.pool.clone());
            svc.queued = true;
            Some(Self { db, svc, ws, user })
        }

        fn pool(&self) -> &PgPool {
            &self.db.pool
        }

        /// Stores a secret as secrets.Service.Set does: a fresh nonce on
        /// every write (the value itself isn't read here).
        async fn set(&self, name: &str) {
            let fresh = Uuid::new_v4();
            let nonce = &fresh.as_bytes()[..12];
            sqlx::query(
                "INSERT INTO secrets (id, workspace_id, name, grants_scope, nonce, ciphertext, created_by_user_id)
                 VALUES ($1, $2, $3, NULL, $4, '\\x00', $5)
                 ON CONFLICT (workspace_id, name) DO UPDATE
                 SET nonce = EXCLUDED.nonce, ciphertext = EXCLUDED.ciphertext",
            )
            .bind(Uuid::new_v4())
            .bind(self.ws)
            .bind(name)
            .bind(nonce)
            .bind(self.user)
            .execute(self.pool())
            .await
            .unwrap();
        }

        async fn refresh(&self) {
            let readings = self.svc.readings(self.ws).await.unwrap();
            self.svc.refresh(self.ws, &readings).await;
        }

        async fn checking(&self) -> HashMap<String, bool> {
            self.svc.checking(self.ws).await.unwrap()
        }

        /// Plays a runner: claims the queued check and settles it.
        async fn answer(&self, result: Result<Snapshot, ProbeError>) {
            let c = store::claim_usage_check(self.pool(), Some("r1"))
                .await
                .unwrap()
                .expect("a queued check");
            let wait = self.svc.settle(self.ws, &c.harness, result).await;
            let n = store::finish_usage_check(self.pool(), c.claim_id, Utc::now() + delta(wait))
                .await
                .unwrap();
            assert_eq!(n, 1);
        }
    }

    fn checking(c: &HashMap<String, bool>, h: &str) -> bool {
        c.get(h).copied().unwrap_or(false)
    }

    #[tokio::test]
    async fn queued_refresh_asks_a_runner_for_stale_readings() {
        let Some(e) = QueuedEnv::new().await else {
            return;
        };
        e.set("harness:anthropic").await;
        e.refresh().await;

        // Codex has no login: no limits to read, said at once rather than queued.
        let readings = e.svc.readings(e.ws).await.unwrap();
        let codex = readings.get(HARNESS_CODEX).expect("codex reading");
        assert!(!codex.available, "{codex:?}");
        let c = e.checking().await;
        assert!(
            checking(&c, HARNESS_CLAUDE_CODE) && !checking(&c, HARNESS_CODEX),
            "{c:?}"
        );

        // Polls while the check is in flight don't queue it again.
        let claim = store::claim_usage_check(e.pool(), Some("r1"))
            .await
            .unwrap()
            .unwrap();
        e.refresh().await;
        assert!(
            store::claim_usage_check(e.pool(), Some("r1"))
                .await
                .unwrap()
                .is_none(),
            "a poll re-queued the check in flight"
        );
        let snap = Snapshot {
            harness: HARNESS_CLAUDE_CODE.into(),
            plan: "max".into(),
            available: true,
            observed_at: Utc::now(),
            windows: vec![Window {
                id: "five_hour".into(),
                kind: Kind::Session,
                label: "Session".into(),
                used_percent: 42.0,
                resets_at: None,
            }],
        };
        let wait = e.svc.settle(e.ws, &claim.harness, Ok(snap)).await;
        let n = store::finish_usage_check(e.pool(), claim.claim_id, Utc::now() + delta(wait))
            .await
            .unwrap();
        assert_eq!(n, 1);
        assert!(
            !checking(&e.checking().await, HARNESS_CLAUDE_CODE),
            "still checking after the answer"
        );
        let readings = e.svc.readings(e.ws).await.unwrap();
        let r = &readings[HARNESS_CLAUDE_CODE];
        assert!(
            r.available
                && r.plan == "max"
                && r.windows.len() == 1
                && r.windows[0].used_percent == 42.0,
            "{r:?}"
        );

        // A fresh reading isn't checked again.
        e.refresh().await;
        assert!(
            !checking(&e.checking().await, HARNESS_CLAUDE_CODE),
            "checked a fresh reading"
        );
        e.db.close().await;
    }

    #[tokio::test]
    async fn queued_refresh_backs_off_until_the_login_changes() {
        let Some(mut e) = QueuedEnv::new().await else {
            return;
        };
        e.set("harness:anthropic").await;
        e.refresh().await;
        e.answer(Err(ProbeError::SignedOut(Box::default()))).await;

        // The signed-out reading goes stale, but the check is backing off.
        e.svc.now = Arc::new(|| Utc::now() + delta(QUEUED_FRESH) + TimeDelta::minutes(1));
        e.refresh().await;
        assert!(
            !checking(&e.checking().await, HARNESS_CLAUDE_CODE),
            "queued during back-off"
        );

        // Signing in again is checked at once.
        e.set("harness:anthropic").await;
        e.refresh().await;
        assert!(
            checking(&e.checking().await, HARNESS_CLAUDE_CODE),
            "new login not checked"
        );
        e.db.close().await;
    }

    #[tokio::test]
    async fn finish_usage_check_needs_the_current_claim() {
        let Some(e) = QueuedEnv::new().await else {
            return;
        };
        e.set("harness:anthropic").await;
        e.refresh().await;
        let stale = store::claim_usage_check(e.pool(), Some("r1"))
            .await
            .unwrap()
            .unwrap();
        // A new login re-queues the check under the stale claim's feet.
        e.set("harness:anthropic").await;
        e.refresh().await;
        let n = store::finish_usage_check(e.pool(), stale.claim_id, Utc::now())
            .await
            .unwrap();
        assert_eq!(n, 0, "stale claim finished rows");
        assert!(
            checking(&e.checking().await, HARNESS_CLAUDE_CODE),
            "re-queued check lost"
        );
        e.db.close().await;
    }

    #[tokio::test]
    async fn local_refresh_ignores_the_queue() {
        let Some(mut e) = QueuedEnv::new().await else {
            return;
        };
        e.set("harness:anthropic").await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        e.svc.queued = false;
        e.svc.probe = Some(Arc::new(move |h| {
            let tx = tx.clone();
            Box::pin(async move {
                let _ = tx.send(h);
                Err(ProbeError::Outdated)
            })
        }));
        e.refresh().await;
        for _ in HARNESSES {
            rx.recv().await.unwrap();
        }
        assert!(
            store::claim_usage_check(e.pool(), Some("r1"))
                .await
                .unwrap()
                .is_none(),
            "the fake backend queued a check"
        );
        e.db.close().await;
    }

    #[tokio::test(start_paused = true)]
    async fn local_checks_back_off_and_never_overlap() {
        // No database is touched: the probe is outdated, so nothing is saved.
        let pool = PgPool::connect_lazy("postgres://unused@127.0.0.1:1/unused").unwrap();
        let mut svc = Service::new(pool);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = Arc::new(tokio::sync::Notify::new());
        let g = Arc::clone(&gate);
        svc.probe = Some(Arc::new(move |h| {
            let (tx, g) = (tx.clone(), Arc::clone(&g));
            Box::pin(async move {
                let _ = tx.send(h);
                g.notified().await;
                Err(ProbeError::Outdated)
            })
        }));
        let ws = Uuid::new_v4();
        svc.refresh(ws, &HashMap::new()).await;
        for _ in HARNESSES {
            rx.recv().await.unwrap();
        }
        let c = svc.checking(ws).await.unwrap();
        assert!(HARNESSES.iter().all(|h| checking(&c, h)), "{c:?}");
        // A poll while busy doesn't start another check.
        svc.refresh(ws, &HashMap::new()).await;
        gate.notify_waiters();
        tokio::task::yield_now().await;
        while HARNESSES.iter().any(|h| checking(&svc.local_busy(ws), h)) {
            tokio::task::yield_now().await;
        }
        assert!(rx.try_recv().is_err(), "overlapping check");
        // Outdated backs off: the next poll asks nothing.
        svc.refresh(ws, &HashMap::new()).await;
        tokio::task::yield_now().await;
        assert!(rx.try_recv().is_err(), "checked during back-off");
    }

    #[tokio::test]
    async fn readings_normalizes_legacy_antigravity_labels() {
        let Some(e) = QueuedEnv::new().await else {
            return;
        };
        let future = Utc::now() + TimeDelta::hours(2);
        let legacy = Snapshot {
            harness: HARNESS_ANTIGRAVITY.into(),
            plan: String::new(),
            available: true,
            observed_at: Utc::now(),
            windows: vec![
                Window {
                    id: "agy_3p_weekly".into(),
                    kind: Kind::Weekly,
                    label: "Claude and GPT models · Weekly Limit Remaining".into(),
                    used_percent: 12.0,
                    resets_at: Some(future),
                },
                Window {
                    id: "agy_gemini_5h".into(),
                    kind: Kind::Session,
                    label: "Gemini Models · Five Hour Limit Remaining".into(),
                    used_percent: 3.0,
                    resets_at: Some(future),
                },
                Window {
                    id: "agy_3p_5h".into(),
                    kind: Kind::Session,
                    label: "Claude and GPT models · Five Hour Limit Remaining".into(),
                    used_percent: 0.0,
                    resets_at: None,
                },
                Window {
                    id: "agy_gemini_weekly".into(),
                    kind: Kind::Weekly,
                    label: "Gemini Models · Weekly Limit Remaining".into(),
                    used_percent: 9.0,
                    resets_at: Some(future),
                },
            ],
        };
        e.svc.save(e.ws, &legacy).await.unwrap();
        let readings = e.svc.readings(e.ws).await.unwrap();
        let labels: Vec<&str> = readings[HARNESS_ANTIGRAVITY]
            .windows
            .iter()
            .map(|w| w.label.as_str())
            .collect();
        assert_eq!(
            labels,
            vec![
                "Session · Gemini",
                "Session · Claude/GPT",
                "Weekly · Gemini",
                "Weekly · Claude/GPT",
            ]
        );
        e.db.close().await;
    }
}
