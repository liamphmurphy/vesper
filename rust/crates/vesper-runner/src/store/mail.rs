//! Mail Butler queries for the runner (`server/internal/store/queries/mail.sql`).
//!
//! Covers the runner subset used by [`crate::engine::mail_triage`] and its
//! tests: discovering due accounts, loading account config, claiming/deciding/
//! failing triage queue batches, and test helpers for creating accounts and
//! enqueuing items.

use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

/// A `mail_accounts` row (Go `store.MailAccount`).
#[derive(Debug, Clone, Default, PartialEq, Eq, sqlx::FromRow)]
pub struct MailAccount {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub enabled: bool,
    pub dry_run: bool,
    pub email: String,
    pub imap_host: String,
    pub imap_port: i32,
    pub carddav_url: String,
    pub password_nonce: Vec<u8>,
    pub password_ciphertext: Vec<u8>,
    pub default_folder: String,
    pub allowed_folders: Vec<String>,
    pub triage_policy: String,
    pub pinned_model: String,
    pub poll_interval_seconds: i32,
    pub inbox_uid_validity: i64,
    pub last_seen_uid: i64,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub last_contacts_synced_at: Option<DateTime<Utc>>,
    pub last_error: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub smtp_host: String,
    pub smtp_port: i32,
    pub display_name: String,
    pub provider: String,
    pub auth_mode: String,
    pub is_primary: bool,
    pub oauth_token_expires_at: Option<DateTime<Utc>>,
    pub signature_md: String,
    pub last_inbox_sync_at: Option<DateTime<Utc>>,
}

/// A `mail_triage_queue` row (Go `store.MailTriageQueue`).
#[derive(Debug, Clone, Default, PartialEq, Eq, sqlx::FromRow)]
pub struct MailTriageQueue {
    pub id: Uuid,
    pub account_id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub imap_uid: i64,
    pub uid_validity: i64,
    pub message_id: String,
    pub from_email: String,
    pub from_name: String,
    pub subject: String,
    pub list_unsubscribe: bool,
    pub snippet: String,
    pub received_at: Option<DateTime<Utc>>,
    pub status: String,
    pub decision_action: String,
    pub decision_folder: String,
    pub decision_reason: String,
    pub claimed_at: Option<DateTime<Utc>>,
    pub attempts: i32,
    pub last_error: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Row returned by [`next_mail_triage_account_due`] (Go `NextMailTriageAccountDueRow`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct NextMailTriageAccountDueRow {
    pub account_id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
}

/// Parameters for [`claim_mail_triage_batch`].
#[derive(Debug, Clone)]
pub struct ClaimMailTriageBatchParams {
    pub account_id: Uuid,
    pub stale_before: DateTime<Utc>,
    pub max_attempts: i32,
    pub batch_limit: i32,
}

/// Parameters for [`save_mail_triage_decision`].
#[derive(Debug, Clone)]
pub struct SaveMailTriageDecisionParams {
    pub id: Uuid,
    pub decision_action: String,
    pub decision_folder: String,
    pub decision_reason: String,
}

/// Parameters for [`fail_mail_triage_item`].
#[derive(Debug, Clone)]
pub struct FailMailTriageItemParams {
    pub id: Uuid,
    pub max_attempts: i32,
    pub last_error: String,
}

/// Parameters for [`upsert_mail_account`].
#[derive(Debug, Clone)]
pub struct UpsertMailAccountParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub enabled: bool,
    pub dry_run: bool,
    pub email: String,
    pub imap_host: String,
    pub imap_port: i32,
    pub carddav_url: String,
    pub password_nonce: Vec<u8>,
    pub password_ciphertext: Vec<u8>,
    pub default_folder: String,
    pub allowed_folders: Vec<String>,
    pub triage_policy: String,
    pub pinned_model: String,
    pub poll_interval_seconds: i32,
}

/// Parameters for [`enqueue_mail_triage`].
#[derive(Debug, Clone)]
pub struct EnqueueMailTriageParams {
    pub account_id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub imap_uid: i64,
    pub uid_validity: i64,
    pub message_id: String,
    pub from_email: String,
    pub from_name: String,
    pub subject: String,
    pub list_unsubscribe: bool,
    pub snippet: String,
    pub received_at: Option<DateTime<Utc>>,
}

const MAIL_ACCOUNT_COLS: &str = "id, workspace_id, user_id, enabled, dry_run, email, \
    imap_host, imap_port, carddav_url, password_nonce, password_ciphertext, default_folder, \
    allowed_folders, triage_policy, pinned_model, poll_interval_seconds, inbox_uid_validity, \
    last_seen_uid, last_synced_at, last_contacts_synced_at, last_error, created_at, updated_at, \
    smtp_host, smtp_port, display_name, provider, auth_mode, is_primary, oauth_token_expires_at, \
    signature_md, last_inbox_sync_at";

const MAIL_TRIAGE_QUEUE_COLS: &str = "id, account_id, workspace_id, user_id, imap_uid, \
    uid_validity, message_id, from_email, from_name, subject, list_unsubscribe, snippet, \
    received_at, status, decision_action, decision_folder, decision_reason, claimed_at, \
    attempts, last_error, created_at, updated_at";

const MAIL_TRIAGE_QUEUE_Q_COLS: &str = "q.id, q.account_id, q.workspace_id, q.user_id, q.imap_uid, \
    q.uid_validity, q.message_id, q.from_email, q.from_name, q.subject, q.list_unsubscribe, \
    q.snippet, q.received_at, q.status, q.decision_action, q.decision_folder, q.decision_reason, \
    q.claimed_at, q.attempts, q.last_error, q.created_at, q.updated_at";

/// GetMailAccountByID: fetches one mail account by primary key.
pub async fn get_mail_account_by_id<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<MailAccount>> {
    let sql = format!("SELECT {MAIL_ACCOUNT_COLS} FROM mail_accounts WHERE id = $1");
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_optional(db)
        .await
}

/// UpsertMailAccount: creates or updates a mail account for `(workspace_id, user_id, email)`.
pub async fn upsert_mail_account<'e>(
    db: impl PgExecutor<'e>,
    p: &UpsertMailAccountParams,
) -> sqlx::Result<MailAccount> {
    let sql = format!(
        "INSERT INTO mail_accounts (
           workspace_id, user_id, enabled, dry_run, email, imap_host, imap_port, carddav_url,
           password_nonce, password_ciphertext, default_folder, allowed_folders,
           triage_policy, pinned_model, poll_interval_seconds
         ) VALUES (
           $1, $2, $3, $4, $5, $6, $7, $8,
           $9, $10, $11, $12,
           $13, $14, $15
         )
         ON CONFLICT (workspace_id, user_id, email) DO UPDATE SET
           enabled               = EXCLUDED.enabled,
           dry_run               = EXCLUDED.dry_run,
           imap_host             = EXCLUDED.imap_host,
           imap_port             = EXCLUDED.imap_port,
           carddav_url           = EXCLUDED.carddav_url,
           password_nonce        = CASE WHEN length(EXCLUDED.password_ciphertext) > 0 THEN EXCLUDED.password_nonce ELSE mail_accounts.password_nonce END,
           password_ciphertext   = CASE WHEN length(EXCLUDED.password_ciphertext) > 0 THEN EXCLUDED.password_ciphertext ELSE mail_accounts.password_ciphertext END,
           default_folder        = EXCLUDED.default_folder,
           allowed_folders       = EXCLUDED.allowed_folders,
           triage_policy         = EXCLUDED.triage_policy,
           pinned_model          = EXCLUDED.pinned_model,
           poll_interval_seconds = EXCLUDED.poll_interval_seconds,
           updated_at            = now()
         RETURNING {MAIL_ACCOUNT_COLS}"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(p.workspace_id)
        .bind(p.user_id)
        .bind(p.enabled)
        .bind(p.dry_run)
        .bind(&p.email)
        .bind(&p.imap_host)
        .bind(p.imap_port)
        .bind(&p.carddav_url)
        .bind(&p.password_nonce)
        .bind(&p.password_ciphertext)
        .bind(&p.default_folder)
        .bind(&p.allowed_folders)
        .bind(&p.triage_policy)
        .bind(&p.pinned_model)
        .bind(p.poll_interval_seconds)
        .fetch_one(db)
        .await
}

/// EnqueueMailTriage: inserts a triage queue row idempotently.
pub async fn enqueue_mail_triage<'e>(
    db: impl PgExecutor<'e>,
    p: &EnqueueMailTriageParams,
) -> sqlx::Result<Option<MailTriageQueue>> {
    let sql = format!(
        "INSERT INTO mail_triage_queue (
           account_id, workspace_id, user_id, imap_uid, uid_validity, message_id,
           from_email, from_name, subject, list_unsubscribe, snippet, received_at
         ) VALUES (
           $1, $2, $3, $4, $5, $6,
           $7, $8, $9, $10, $11, $12
         )
         ON CONFLICT (account_id, uid_validity, imap_uid) DO NOTHING
         RETURNING {MAIL_TRIAGE_QUEUE_COLS}"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(p.account_id)
        .bind(p.workspace_id)
        .bind(p.user_id)
        .bind(p.imap_uid)
        .bind(p.uid_validity)
        .bind(&p.message_id)
        .bind(&p.from_email)
        .bind(&p.from_name)
        .bind(&p.subject)
        .bind(p.list_unsubscribe)
        .bind(&p.snippet)
        .bind(p.received_at)
        .fetch_optional(db)
        .await
}

/// NextMailTriageAccountDue: finds one enabled account that has pending (or
/// stale claimed) triage queue items.
pub async fn next_mail_triage_account_due<'e>(
    db: impl PgExecutor<'e>,
    stale_before: DateTime<Utc>,
    max_attempts: i32,
) -> sqlx::Result<Option<NextMailTriageAccountDueRow>> {
    sqlx::query_as(
        "SELECT q.account_id, q.workspace_id, q.user_id
         FROM mail_triage_queue q
         JOIN mail_accounts a ON a.id = q.account_id
         WHERE a.enabled = true
           AND (
             q.status = 'pending'
             OR (q.status = 'claimed' AND q.claimed_at < $1::timestamptz)
           )
           AND q.attempts < $2::int
         ORDER BY q.created_at ASC
         LIMIT 1",
    )
    .bind(stale_before)
    .bind(max_attempts)
    .fetch_optional(db)
    .await
}

/// ClaimMailTriageBatch: atomically claims up to `batch_limit` pending or
/// stale-claimed items for one account using `FOR UPDATE SKIP LOCKED`.
pub async fn claim_mail_triage_batch<'e>(
    db: impl PgExecutor<'e>,
    p: &ClaimMailTriageBatchParams,
) -> sqlx::Result<Vec<MailTriageQueue>> {
    let sql = format!(
        "WITH batch AS (
           SELECT m.id
           FROM mail_triage_queue m
           WHERE m.account_id = $1
             AND (
               m.status = 'pending'
               OR (m.status = 'claimed' AND m.claimed_at < $2::timestamptz)
             )
             AND m.attempts < $3::int
           ORDER BY m.created_at ASC
           LIMIT $4::int
           FOR UPDATE SKIP LOCKED
         )
         UPDATE mail_triage_queue q SET
           status     = 'claimed',
           claimed_at = now(),
           attempts   = q.attempts + 1,
           updated_at = now()
         FROM batch
         WHERE q.id = batch.id
         RETURNING {MAIL_TRIAGE_QUEUE_Q_COLS}"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(p.account_id)
        .bind(p.stale_before)
        .bind(p.max_attempts)
        .bind(p.batch_limit)
        .fetch_all(db)
        .await
}

/// SaveMailTriageDecision: records the classifier's keep/move verdict for a
/// claimed item.
pub async fn save_mail_triage_decision<'e>(
    db: impl PgExecutor<'e>,
    p: &SaveMailTriageDecisionParams,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE mail_triage_queue SET
           status          = 'decided',
           decision_action = $2,
           decision_folder = $3,
           decision_reason = $4,
           last_error      = '',
           updated_at      = now()
         WHERE id = $1
           AND status = 'claimed'",
    )
    .bind(p.id)
    .bind(&p.decision_action)
    .bind(&p.decision_folder)
    .bind(&p.decision_reason)
    .execute(db)
    .await?;
    Ok(())
}

/// FailMailTriageItem: releases a claimed item back to `pending` (or marks it
/// `failed` once `attempts >= max_attempts`).
pub async fn fail_mail_triage_item<'e>(
    db: impl PgExecutor<'e>,
    p: &FailMailTriageItemParams,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE mail_triage_queue SET
           status     = CASE WHEN attempts >= $2::int THEN 'failed' ELSE 'pending' END,
           last_error = $3,
           updated_at = now()
         WHERE id = $1
           AND status = 'claimed'",
    )
    .bind(p.id)
    .bind(p.max_attempts)
    .bind(&p.last_error)
    .execute(db)
    .await?;
    Ok(())
}

/// ListDecidedMailTriageItems: lists decided triage items ready to be applied
/// to IMAP.
pub async fn list_decided_mail_triage_items<'e>(
    db: impl PgExecutor<'e>,
    account_id: Uuid,
    row_limit: i32,
) -> sqlx::Result<Vec<MailTriageQueue>> {
    let sql = format!(
        "SELECT {MAIL_TRIAGE_QUEUE_COLS}
         FROM mail_triage_queue
         WHERE account_id = $1
           AND status = 'decided'
         ORDER BY created_at ASC
         LIMIT $2::int"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(account_id)
        .bind(row_limit)
        .fetch_all(db)
        .await
}

/// MarkMailTriageApplied: marks a decided triage item as applied.
pub async fn mark_mail_triage_applied<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE mail_triage_queue SET
           status     = 'applied',
           last_error = '',
           updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// CountPendingMailTriage: counts pending, claimed, and decided items for an
/// account.
pub async fn count_pending_mail_triage<'e>(
    db: impl PgExecutor<'e>,
    account_id: Uuid,
) -> sqlx::Result<i32> {
    sqlx::query_scalar(
        "SELECT count(*)::int
         FROM mail_triage_queue
         WHERE account_id = $1
           AND status IN ('pending', 'claimed', 'decided')",
    )
    .bind(account_id)
    .fetch_one(db)
    .await
}
