//! Evaluates threshold-driven Heartbeat digests and persists history.

use std::sync::Arc;

use chrono::{DateTime, FixedOffset, Local, TimeDelta, Utc};
use futures_util::future::BoxFuture;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::{Config, Digest, Signal, score_signals, should_interrupt, store};

/// Delivers a low-noise notification to the person.
///
/// Port for the one msgbridge call heartbeat makes (`SendNotification`), so
/// this crate needn't depend on `vesper-comms`. `vesper-comms::msgbridge`
/// exists, but no production code installs a `Notifier` yet (every caller
/// passes `None`), so digests are recorded without being delivered.
pub trait Notifier: Send + Sync {
    /// Sends `body` (with `title`, which heartbeat leaves empty) to the
    /// workspace's bridge; returns the transport's message ID. Honours the
    /// bridge's own quiet hours unless `bypass_quiet_hours`.
    fn send_notification<'a>(
        &'a self,
        workspace_id: Uuid,
        title: &'a str,
        body: &'a str,
        bypass_quiet_hours: bool,
    ) -> BoxFuture<'a, Result<String, AppError>>;
}

/// The service's clock. Quiet hours are read on its wall clock, so the
/// default is the host's local time, not UTC.
pub type Clock = Arc<dyn Fn() -> DateTime<FixedOffset> + Send + Sync>;

/// Evaluates Heartbeat digests. Without a pool it serves defaults and
/// persists nothing.
#[derive(Clone)]
pub struct Service {
    pool: Option<PgPool>,
    notifier: Option<Arc<dyn Notifier>>,
    pub now: Clock,
}

fn internal(context: &str, err: impl std::fmt::Display) -> AppError {
    AppError::internal(format!("{context}: {err}"))
}

impl Service {
    pub fn new(pool: Option<PgPool>, notifier: Option<Arc<dyn Notifier>>) -> Self {
        Self {
            pool,
            notifier,
            now: Arc::new(|| Local::now().fixed_offset()),
        }
    }

    /// The workspace's config, or the defaults if none is saved.
    pub async fn get_config(&self, ws: Uuid) -> Result<Config, AppError> {
        let Some(pool) = &self.pool else {
            return Ok(Config::defaults(ws));
        };
        let row = store::get_config(pool, ws)
            .await
            .map_err(AppError::internal)?;
        Ok(row.map_or_else(|| Config::defaults(ws), Config::from))
    }

    /// Saves `cfg`, clamping the interval to 5–1440 minutes and the
    /// threshold to 1–100 and defaulting blank quiet hours.
    pub async fn update_config(&self, mut cfg: Config) -> Result<Config, AppError> {
        cfg.interval_minutes = cfg.interval_minutes.clamp(5, 1440);
        cfg.urgency_threshold = cfg.urgency_threshold.clamp(1, 100);
        if cfg.quiet_hours_start.trim().is_empty() {
            cfg.quiet_hours_start = "22:00".to_owned();
        }
        if cfg.quiet_hours_end.trim().is_empty() {
            cfg.quiet_hours_end = "07:00".to_owned();
        }
        let Some(pool) = &self.pool else {
            return Ok(cfg);
        };
        cfg.updated_at = store::upsert_config(pool, &cfg)
            .await
            .map_err(AppError::internal)?;
        Ok(cfg)
    }

    /// Collects live signals across configured feeds, scores them, persists
    /// the digest, and sends a low-noise notification if the urgency score
    /// crosses the threshold. A failed notification doesn't fail the check.
    pub async fn run_check(&self, ws: Uuid) -> Result<Digest, AppError> {
        let cfg = self.get_config(ws).await?;
        let now = (self.now)();
        let signals = self
            .collect_signals(ws, &cfg, now.with_timezone(&Utc))
            .await?;
        let (score, summary) = score_signals(&signals);
        let interrupted = should_interrupt(score, &cfg, &now);

        let mut digest = Digest {
            id: Uuid::new_v4(),
            workspace_id: ws,
            urgency_score: score,
            threshold: cfg.urgency_threshold,
            interrupted,
            summary,
            signals,
            created_at: now.with_timezone(&Utc),
        };

        if let Some(pool) = &self.pool {
            let raw = serde_json::to_value(&digest.signals)
                .map_err(|e| internal("marshal heartbeat signals", e))?;
            digest.created_at = store::insert_digest(
                pool,
                digest.id,
                digest.workspace_id,
                digest.urgency_score,
                digest.threshold,
                digest.interrupted,
                &digest.summary,
                &raw,
            )
            .await
            .map_err(|e| internal("persist heartbeat digest", e))?;
        }

        if interrupted
            && cfg.notify_bridge
            && let Some(notifier) = &self.notifier
        {
            let body = format!(
                "Heartbeat ({score}/{}): {}",
                cfg.urgency_threshold, digest.summary
            );
            // Best effort: the digest is already saved.
            let _ = notifier.send_notification(ws, "", &body, false).await;
        }

        Ok(digest)
    }

    /// The workspace's newest digests; `limit` outside 1–50 means 20.
    pub async fn list_digests(&self, ws: Uuid, limit: i64) -> Result<Vec<Digest>, AppError> {
        let limit = if limit <= 0 || limit > 50 { 20 } else { limit };
        let Some(pool) = &self.pool else {
            return Ok(Vec::new());
        };
        let rows = store::list_digests(pool, ws, limit)
            .await
            .map_err(AppError::internal)?;
        Ok(rows
            .into_iter()
            .map(|r| Digest {
                id: r.id,
                workspace_id: r.workspace_id,
                urgency_score: r.urgency_score,
                threshold: r.threshold,
                interrupted: r.interrupted,
                summary: r.summary,
                // Unreadable signals read as none; the error is ignored.
                signals: serde_json::from_value(r.signals_json).unwrap_or_default(),
                created_at: r.created_at,
            })
            .collect())
    }

    async fn collect_signals(
        &self,
        ws: Uuid,
        cfg: &Config,
        now: DateTime<Utc>,
    ) -> Result<Vec<Signal>, AppError> {
        let mut signals = Vec::new();
        let Some(pool) = &self.pool else {
            return Ok(signals);
        };
        // Counts are positive here, so every min() below is within i32.
        let urgency = |v: i64| i32::try_from(v).unwrap_or(i32::MAX);

        if cfg.include_needs_you {
            let count = store::count_needs_you(pool, ws)
                .await
                .map_err(|e| internal("query needs_you signal", e))?;
            if count > 0 {
                signals.push(Signal {
                    source: "needs_you".into(),
                    title: format!("{count} Needs You item(s) waiting"),
                    detail: "Pending approvals or skill proposals awaiting review.".into(),
                    urgency: urgency(65.min(35 + (count - 1) * 15)),
                    count,
                    action_url: "/inbox".into(),
                });
            }
        }

        if cfg.include_calendar {
            let count = store::count_upcoming_events(pool, ws, now, now + TimeDelta::minutes(90))
                .await
                .map_err(|e| internal("query calendar signal", e))?;
            if count > 0 {
                signals.push(Signal {
                    source: "calendar".into(),
                    title: format!("{count} upcoming meeting(s) within 90m"),
                    detail: "Calendar prep window active.".into(),
                    urgency: 40,
                    count,
                    action_url: "/calendar".into(),
                });
            }
        }

        if cfg.include_pr_checks {
            let count = store::count_open_pr_reviews(pool, ws)
                .await
                .map_err(|e| internal("query pr_checks signal", e))?;
            if count > 0 {
                signals.push(Signal {
                    source: "pr_checks".into(),
                    title: format!("{count} open PR review(s)"),
                    detail: "Pull requests waiting in PR Workbench.".into(),
                    urgency: urgency(35.min(15 + count * 5)),
                    count,
                    action_url: "/code".into(),
                });
            }
        }

        if cfg.include_mail {
            let count = store::count_unread_mail(pool, ws)
                .await
                .map_err(|e| internal("query mail signal", e))?;
            if count > 0 {
                signals.push(Signal {
                    source: "mail".into(),
                    title: format!("{count} unread mail message(s)"),
                    detail: "Unread items in Mail Radar.".into(),
                    urgency: urgency(30.min(10 + count * 2)),
                    count,
                    action_url: "/mail".into(),
                });
            }
        }

        if cfg.include_fsrs {
            let count = store::count_due_cards(pool, ws, now)
                .await
                .map_err(|e| internal("query fsrs signal", e))?;
            if count > 0 {
                signals.push(Signal {
                    source: "fsrs".into(),
                    title: format!("{count} due FSRS card(s)"),
                    detail: "Spaced-repetition review queue ready.".into(),
                    urgency: urgency(25.min(8 + count)),
                    count,
                    action_url: "/learn".into(),
                });
            }
        }

        Ok(signals)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use chrono::{TimeZone, Utc};
    use sqlx::PgPool;
    use vesper_db::testdb::{self, TestDb};

    use super::*;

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

    /// Records what heartbeat sends.
    #[derive(Default)]
    struct FakeNotifier {
        sent: Mutex<Vec<(Uuid, String)>>,
    }

    impl Notifier for FakeNotifier {
        fn send_notification<'a>(
            &'a self,
            workspace_id: Uuid,
            _title: &'a str,
            body: &'a str,
            _bypass_quiet_hours: bool,
        ) -> BoxFuture<'a, Result<String, AppError>> {
            self.sent
                .lock()
                .unwrap()
                .push((workspace_id, body.to_owned()));
            Box::pin(async { Ok("m1".to_owned()) })
        }
    }

    async fn insert_workspace(pool: &PgPool, slug: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name) VALUES ($1, 'HB Test') RETURNING id",
        )
        .bind(slug)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn config_and_digest_persistence() {
        let Some(db) = migrated().await else {
            return;
        };
        let ws = insert_workspace(&db.pool, "hb-test").await;
        let svc = Service::new(Some(db.pool.clone()), None);

        let mut cfg = svc.get_config(ws).await.unwrap();
        assert_eq!(cfg.urgency_threshold, 60);

        cfg.urgency_threshold = 75;
        cfg.interval_minutes = 30;
        let updated = svc.update_config(cfg).await.unwrap();
        assert!(
            updated.urgency_threshold == 75 && updated.interval_minutes == 30,
            "{updated:?}"
        );
        assert_eq!(svc.get_config(ws).await.unwrap(), updated);

        let digest = svc.run_check(ws).await.unwrap();
        assert!(!digest.interrupted, "{digest:?}");

        let history = svc.list_digests(ws, 10).await.unwrap();
        assert!(
            history.len() == 1 && history[0].id == digest.id,
            "{history:?}"
        );
        db.close().await;
    }

    #[tokio::test]
    async fn update_config_clamps() {
        let svc = Service::new(None, None);
        let mut cfg = Config::defaults(Uuid::new_v4());
        cfg.interval_minutes = 1;
        cfg.urgency_threshold = 500;
        cfg.quiet_hours_start = "  ".into();
        cfg.quiet_hours_end = String::new();
        let got = svc.update_config(cfg).await.unwrap();
        assert_eq!((got.interval_minutes, got.urgency_threshold), (5, 100));
        assert_eq!(
            (got.quiet_hours_start.as_str(), got.quiet_hours_end.as_str()),
            ("22:00", "07:00")
        );
        assert!(
            svc.list_digests(Uuid::new_v4(), 0)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn run_check_collects_seeded_signals() {
        let Some(db) = migrated().await else {
            return;
        };
        let pool = &db.pool;
        let now = Utc.with_ymd_and_hms(2026, 12, 3, 14, 0, 0).unwrap();

        let ws = insert_workspace(pool, "hb-seeded").await;
        let one = |sql: &'static str| sqlx::query_scalar::<_, Uuid>(sql);
        let user = one("INSERT INTO users (workspace_id, email, name, initials, password_hash) VALUES ($1, 'hb@example.com', 'HB User', 'HU', 'hash') RETURNING id")
            .bind(ws).fetch_one(pool).await.unwrap();
        let agent = one("INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'HB Agent', 'hb-agent') RETURNING id")
            .bind(ws).fetch_one(pool).await.unwrap();
        let chat = one(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model)
             VALUES ($1, 'HB Chat', $2, $3, 'codex', 'test') RETURNING id",
        )
        .bind(ws)
        .bind(user)
        .bind(agent)
        .fetch_one(pool)
        .await
        .unwrap();
        let run = one(
            "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose)
             VALUES ($1, $2, 'managed', 'running', '{}'::jsonb, 'codex', 'test', 'chat') RETURNING id",
        )
        .bind(ws).bind(agent).fetch_one(pool).await.unwrap();

        // 1. Needs You: 1 pending approval + 1 pending skill proposal (plus 1 approved ignored).
        sqlx::query(
            "INSERT INTO approval_requests (workspace_id, run_id, chat_id, agent_id, scope, action_summary, state)
             VALUES ($1, $2, $3, $4, 'git:push', 'Push branch', 'pending'),
                    ($1, $2, $3, $4, 'git:push', 'Already approved', 'approved')",
        )
        .bind(ws).bind(run).bind(chat).bind(agent).execute(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO skill_proposals (workspace_id, scope, target_id, name, description, body, status)
             VALUES ($1, 'global', 'default', 'sql-checks', 'SQL checks', 'body', 'pending')",
        )
        .bind(ws).execute(pool).await.unwrap();

        // 2. Calendar: 1 confirmed within 90m, 1 cancelled within 90m (ignored).
        sqlx::query(
            "INSERT INTO calendar_events (workspace_id, user_id, title, start_at, end_at, status)
             VALUES ($1, $2, 'Design review', $3, $4, 'confirmed'),
                    ($1, $2, 'Cancelled sync', $3, $4, 'cancelled')",
        )
        .bind(ws)
        .bind(user)
        .bind(now + TimeDelta::minutes(30))
        .bind(now + TimeDelta::minutes(60))
        .execute(pool)
        .await
        .unwrap();

        // 3. PR reviews: pending_approval + draft (open), submitted (ignored).
        sqlx::query(
            "INSERT INTO pr_reviews (workspace_id, user_id, repo_owner, repo_name, pr_number, status)
             VALUES ($1, $2, 'acme', 'vesper', 101, 'pending_approval'),
                    ($1, $2, 'acme', 'vesper', 102, 'draft'),
                    ($1, $2, 'acme', 'vesper', 103, 'submitted')",
        )
        .bind(ws).bind(user).execute(pool).await.unwrap();

        // 4. Mail: 1 unseen & unarchived (counted), 1 seen, 1 archived (ignored).
        let account = one(
            "INSERT INTO mail_accounts (workspace_id, user_id, email, password_nonce, password_ciphertext)
             VALUES ($1, $2, 'hb@example.com', '\\x01', '\\x02') RETURNING id",
        )
        .bind(ws).bind(user).fetch_one(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO mail_messages (workspace_id, user_id, account_id, imap_uid, subject, seen, archived)
             VALUES ($1, $2, $3, 1, 'Unread msg', FALSE, FALSE),
                    ($1, $2, $3, 2, 'Read msg', TRUE, FALSE),
                    ($1, $2, $3, 3, 'Archived msg', FALSE, TRUE)",
        )
        .bind(ws).bind(user).bind(account).execute(pool).await.unwrap();

        // 5. FSRS: 1 due & active (counted), 1 suspended (ignored).
        sqlx::query(
            "INSERT INTO retention_cards (workspace_id, user_id, front, back, due_at, suspended)
             VALUES ($1, $2, 'Q1', 'A1', $3, FALSE),
                    ($1, $2, 'Q2', 'A2', $3, TRUE)",
        )
        .bind(ws)
        .bind(user)
        .bind(now - TimeDelta::minutes(10))
        .execute(pool)
        .await
        .unwrap();

        let notifier = Arc::new(FakeNotifier::default());
        let mut svc = Service::new(Some(pool.clone()), Some(notifier.clone()));
        svc.now = Arc::new(move || now.fixed_offset());

        let digest = svc.run_check(ws).await.unwrap();
        let counts: HashMap<&str, i64> = digest
            .signals
            .iter()
            .map(|s| (s.source.as_str(), s.count))
            .collect();
        for (src, want) in [
            ("needs_you", 2),
            ("calendar", 1),
            ("pr_checks", 2),
            ("mail", 1),
            ("fsrs", 1),
        ] {
            assert_eq!(
                counts.get(src).copied().unwrap_or(0),
                want,
                "signal {src}: {:?}",
                digest.signals
            );
        }
        assert!(
            digest.interrupted,
            "score {} threshold {}",
            digest.urgency_score, digest.threshold
        );
        let sent = notifier.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].0, ws);
        assert!(
            sent[0].1.starts_with("Heartbeat (100/60): "),
            "{}",
            sent[0].1
        );
        db.close().await;
    }
}
