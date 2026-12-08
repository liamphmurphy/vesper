//! Heartbeat's SQL, copied verbatim from the inline queries in
//! `server/internal/heartbeat/service.go`. A `:one` with no rows is
//! `Ok(None)`.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgExecutor;
use uuid::Uuid;

use super::Config;

/// A `heartbeat_configs` row (Go's `store.HeartbeatConfig`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct HeartbeatConfig {
    pub workspace_id: Uuid,
    pub enabled: bool,
    pub interval_minutes: i32,
    pub urgency_threshold: i32,
    pub include_needs_you: bool,
    pub include_mail: bool,
    pub include_pr_checks: bool,
    pub include_fsrs: bool,
    pub include_calendar: bool,
    pub notify_bridge: bool,
    pub quiet_hours_enabled: bool,
    pub quiet_hours_start: String,
    pub quiet_hours_end: String,
    pub updated_at: DateTime<Utc>,
}

impl From<HeartbeatConfig> for Config {
    fn from(r: HeartbeatConfig) -> Self {
        Self {
            workspace_id: r.workspace_id,
            enabled: r.enabled,
            interval_minutes: r.interval_minutes,
            urgency_threshold: r.urgency_threshold,
            include_needs_you: r.include_needs_you,
            include_mail: r.include_mail,
            include_pr_checks: r.include_pr_checks,
            include_fsrs: r.include_fsrs,
            include_calendar: r.include_calendar,
            notify_bridge: r.notify_bridge,
            quiet_hours_enabled: r.quiet_hours_enabled,
            quiet_hours_start: r.quiet_hours_start,
            quiet_hours_end: r.quiet_hours_end,
            updated_at: r.updated_at,
        }
    }
}

/// A `heartbeat_digests` row (Go's `store.HeartbeatDigest`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct HeartbeatDigest {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub urgency_score: i32,
    pub threshold: i32,
    pub interrupted: bool,
    pub summary: String,
    pub signals_json: Value,
    pub created_at: DateTime<Utc>,
}

pub async fn get_config<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Option<HeartbeatConfig>> {
    sqlx::query_as(
        "
		SELECT workspace_id, enabled, interval_minutes, urgency_threshold,
		       include_needs_you, include_mail, include_pr_checks, include_fsrs,
		       include_calendar, notify_bridge, quiet_hours_enabled,
		       quiet_hours_start, quiet_hours_end, updated_at
		FROM heartbeat_configs
		WHERE workspace_id = $1
	",
    )
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

/// Upserts `cfg` and returns the stored `updated_at`.
pub async fn upsert_config<'e>(
    db: impl PgExecutor<'e>,
    cfg: &Config,
) -> sqlx::Result<DateTime<Utc>> {
    sqlx::query_scalar(
        "
		INSERT INTO heartbeat_configs (
			workspace_id, enabled, interval_minutes, urgency_threshold,
			include_needs_you, include_mail, include_pr_checks, include_fsrs,
			include_calendar, notify_bridge, quiet_hours_enabled,
			quiet_hours_start, quiet_hours_end, updated_at
		) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,now())
		ON CONFLICT (workspace_id) DO UPDATE SET
			enabled             = EXCLUDED.enabled,
			interval_minutes    = EXCLUDED.interval_minutes,
			urgency_threshold   = EXCLUDED.urgency_threshold,
			include_needs_you   = EXCLUDED.include_needs_you,
			include_mail        = EXCLUDED.include_mail,
			include_pr_checks   = EXCLUDED.include_pr_checks,
			include_fsrs        = EXCLUDED.include_fsrs,
			include_calendar    = EXCLUDED.include_calendar,
			notify_bridge       = EXCLUDED.notify_bridge,
			quiet_hours_enabled = EXCLUDED.quiet_hours_enabled,
			quiet_hours_start   = EXCLUDED.quiet_hours_start,
			quiet_hours_end     = EXCLUDED.quiet_hours_end,
			updated_at          = now()
		RETURNING updated_at
	",
    )
    .bind(cfg.workspace_id)
    .bind(cfg.enabled)
    .bind(cfg.interval_minutes)
    .bind(cfg.urgency_threshold)
    .bind(cfg.include_needs_you)
    .bind(cfg.include_mail)
    .bind(cfg.include_pr_checks)
    .bind(cfg.include_fsrs)
    .bind(cfg.include_calendar)
    .bind(cfg.notify_bridge)
    .bind(cfg.quiet_hours_enabled)
    .bind(&cfg.quiet_hours_start)
    .bind(&cfg.quiet_hours_end)
    .fetch_one(db)
    .await
}

/// Inserts a digest and returns the stored `created_at`.
#[allow(clippy::too_many_arguments)] // one bind per column, as in Go
pub async fn insert_digest<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    urgency_score: i32,
    threshold: i32,
    interrupted: bool,
    summary: &str,
    signals_json: &Value,
) -> sqlx::Result<DateTime<Utc>> {
    sqlx::query_scalar(
        "
			INSERT INTO heartbeat_digests (
				id, workspace_id, urgency_score, threshold, interrupted, summary, signals_json
			) VALUES ($1,$2,$3,$4,$5,$6,$7)
			RETURNING created_at
		",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(urgency_score)
    .bind(threshold)
    .bind(interrupted)
    .bind(summary)
    .bind(signals_json)
    .fetch_one(db)
    .await
}

/// The workspace's newest digests.
pub async fn list_digests<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    limit: i64,
) -> sqlx::Result<Vec<HeartbeatDigest>> {
    sqlx::query_as(
        "
		SELECT id, workspace_id, urgency_score, threshold, interrupted, summary, signals_json, created_at
		FROM heartbeat_digests
		WHERE workspace_id = $1
		ORDER BY created_at DESC
		LIMIT $2
	",
    )
    .bind(workspace_id)
    .bind(limit)
    .fetch_all(db)
    .await
}

/// Pending approvals plus pending skill proposals.
pub async fn count_needs_you<'e>(db: impl PgExecutor<'e>, workspace_id: Uuid) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "
			SELECT (
				SELECT count(*) FROM approval_requests WHERE workspace_id = $1 AND state = 'pending'
			) + (
				SELECT count(*) FROM skill_proposals WHERE workspace_id = $1 AND status = 'pending'
			)
		",
    )
    .bind(workspace_id)
    .fetch_one(db)
    .await
}

/// Meetings not cancelled that start within `[from, to]`.
pub async fn count_upcoming_events<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "
			SELECT count(*) FROM calendar_events
			WHERE workspace_id = $1
			  AND status <> 'cancelled'
			  AND start_at >= $2
			  AND start_at <= $3
		",
    )
    .bind(workspace_id)
    .bind(from)
    .bind(to)
    .fetch_one(db)
    .await
}

/// PR reviews still open (draft or pending approval).
pub async fn count_open_pr_reviews<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "
			SELECT count(*) FROM pr_reviews
			WHERE workspace_id = $1 AND status IN ('draft', 'pending_approval')
		",
    )
    .bind(workspace_id)
    .fetch_one(db)
    .await
}

/// Unread, unarchived mail.
pub async fn count_unread_mail<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "
			SELECT count(*) FROM mail_messages
			WHERE workspace_id = $1 AND seen = FALSE AND archived = FALSE
		",
    )
    .bind(workspace_id)
    .fetch_one(db)
    .await
}

/// Active retention cards due by `now`.
pub async fn count_due_cards<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "
			SELECT count(*) FROM retention_cards
			WHERE workspace_id = $1 AND suspended = FALSE AND due_at <= $2
		",
    )
    .bind(workspace_id)
    .bind(now)
    .fetch_one(db)
    .await
}
