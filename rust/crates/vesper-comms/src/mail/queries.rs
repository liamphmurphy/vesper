//! sqlc query ports for the mail tables (`server/internal/store/mail.sql.go`),
//! SQL copied verbatim with columns expanded.

use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;
use vesper_db::models::{MailAccount, MailRule, MailTriageLog, MailTriageQueue};

const ACCOUNT_COLS: &str = super::client::ACCOUNT_COLUMNS;
const RULE_COLS: &str = "id, account_id, priority, name, match_field, match_value, action, target_folder, enabled, created_at, updated_at";
const LOG_COLS: &str = "id, account_id, imap_uid, uid_validity, message_id, from_email, from_name, subject, source_folder, action, target_folder, tier, reason, dry_run, undone_at, created_at, dismissed_at";
const QUEUE_COLS: &str = "id, account_id, workspace_id, user_id, imap_uid, uid_validity, message_id, from_email, from_name, subject, list_unsubscribe, snippet, received_at, status, decision_action, decision_folder, decision_reason, claimed_at, attempts, last_error, created_at, updated_at";

type Res<T> = Result<T, sqlx::Error>;

pub async fn get_mail_account<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> Res<Option<MailAccount>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {ACCOUNT_COLS}
         FROM mail_accounts
         WHERE workspace_id = $1
           AND user_id = $2
         ORDER BY is_primary DESC, created_at ASC, id ASC
         LIMIT 1"
    )))
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

pub async fn list_enabled_mail_accounts<'e>(db: impl PgExecutor<'e>) -> Res<Vec<MailAccount>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {ACCOUNT_COLS}
         FROM mail_accounts
         WHERE enabled = true
         ORDER BY last_synced_at ASC NULLS FIRST, id"
    )))
    .fetch_all(db)
    .await
}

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

pub async fn upsert_mail_account<'e>(
    db: impl PgExecutor<'e>,
    p: &UpsertMailAccountParams,
) -> Res<MailAccount> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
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
         RETURNING {ACCOUNT_COLS}"
    )))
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

pub async fn update_mail_account_by_id<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    p: &UpsertMailAccountParams,
) -> Res<MailAccount> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE mail_accounts SET
           enabled               = $1,
           dry_run               = $2,
           email                 = $3,
           imap_host             = $4,
           imap_port             = $5,
           carddav_url           = $6,
           password_nonce        = CASE WHEN length($7::bytea) > 0 THEN $8 ELSE password_nonce END,
           password_ciphertext   = CASE WHEN length($7::bytea) > 0 THEN $7 ELSE password_ciphertext END,
           default_folder        = $9,
           allowed_folders       = $10,
           triage_policy         = $11,
           pinned_model          = $12,
           poll_interval_seconds = $13,
           updated_at            = now()
         WHERE id = $14
           AND workspace_id = $15
           AND user_id = $16
         RETURNING {ACCOUNT_COLS}"
    )))
    .bind(p.enabled)
    .bind(p.dry_run)
    .bind(&p.email)
    .bind(&p.imap_host)
    .bind(p.imap_port)
    .bind(&p.carddav_url)
    .bind(&p.password_ciphertext)
    .bind(&p.password_nonce)
    .bind(&p.default_folder)
    .bind(&p.allowed_folders)
    .bind(&p.triage_policy)
    .bind(&p.pinned_model)
    .bind(p.poll_interval_seconds)
    .bind(id)
    .bind(p.workspace_id)
    .bind(p.user_id)
    .fetch_one(db)
    .await
}

pub async fn delete_mail_account<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> Res<()> {
    sqlx::query("DELETE FROM mail_accounts WHERE workspace_id = $1 AND user_id = $2")
        .bind(workspace_id)
        .bind(user_id)
        .execute(db)
        .await
        .map(|_| ())
}

pub async fn update_mail_account_error<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    last_error: &str,
) -> Res<()> {
    sqlx::query("UPDATE mail_accounts SET last_error = $1, updated_at = now() WHERE id = $2")
        .bind(last_error)
        .bind(id)
        .execute(db)
        .await
        .map(|_| ())
}

pub async fn update_mail_account_sync_state<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    inbox_uid_validity: i64,
    last_seen_uid: i64,
    last_error: &str,
) -> Res<()> {
    sqlx::query(
        "UPDATE mail_accounts SET
           inbox_uid_validity = $1,
           last_seen_uid      = $2,
           last_synced_at     = now(),
           last_error         = $3,
           updated_at         = now()
         WHERE id = $4",
    )
    .bind(inbox_uid_validity)
    .bind(last_seen_uid)
    .bind(last_error)
    .bind(id)
    .execute(db)
    .await
    .map(|_| ())
}

pub async fn touch_mail_account_contacts_synced<'e>(db: impl PgExecutor<'e>, id: Uuid) -> Res<()> {
    sqlx::query(
        "UPDATE mail_accounts SET
           last_contacts_synced_at = now(),
           updated_at              = now()
         WHERE id = $1",
    )
    .bind(id)
    .execute(db)
    .await
    .map(|_| ())
}

pub async fn delete_mail_contacts<'e>(db: impl PgExecutor<'e>, account_id: Uuid) -> Res<()> {
    sqlx::query("DELETE FROM mail_contacts WHERE account_id = $1")
        .bind(account_id)
        .execute(db)
        .await
        .map(|_| ())
}

pub async fn upsert_mail_contact<'e>(
    db: impl PgExecutor<'e>,
    account_id: Uuid,
    email: &str,
    display_name: &str,
) -> Res<()> {
    sqlx::query(
        "INSERT INTO mail_contacts (account_id, email, display_name, synced_at)
         VALUES ($1, lower(btrim($2::text)), $3, now())
         ON CONFLICT (account_id, email) DO UPDATE SET
           display_name = EXCLUDED.display_name,
           synced_at    = now()",
    )
    .bind(account_id)
    .bind(email)
    .bind(display_name)
    .execute(db)
    .await
    .map(|_| ())
}

pub async fn count_mail_contacts<'e>(db: impl PgExecutor<'e>, account_id: Uuid) -> Res<i32> {
    sqlx::query_scalar("SELECT count(*)::int FROM mail_contacts WHERE account_id = $1")
        .bind(account_id)
        .fetch_one(db)
        .await
}

pub async fn is_mail_contact<'e>(
    db: impl PgExecutor<'e>,
    account_id: Uuid,
    email: &str,
) -> Res<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
           SELECT 1 FROM mail_contacts
           WHERE account_id = $1
             AND email = lower(btrim($2::text))
         )::bool",
    )
    .bind(account_id)
    .bind(email)
    .fetch_one(db)
    .await
}

pub async fn list_mail_rules<'e>(db: impl PgExecutor<'e>, account_id: Uuid) -> Res<Vec<MailRule>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {RULE_COLS}
         FROM mail_rules
         WHERE account_id = $1
         ORDER BY priority ASC, created_at ASC, id ASC"
    )))
    .bind(account_id)
    .fetch_all(db)
    .await
}

pub async fn get_mail_rule<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    account_id: Uuid,
) -> Res<Option<MailRule>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {RULE_COLS} FROM mail_rules WHERE id = $1 AND account_id = $2"
    )))
    .bind(id)
    .bind(account_id)
    .fetch_optional(db)
    .await
}

pub struct CreateMailRuleParams {
    pub account_id: Uuid,
    pub priority: i32,
    pub name: String,
    pub match_field: String,
    pub match_value: String,
    pub action: String,
    pub target_folder: String,
    pub enabled: bool,
}

pub async fn create_mail_rule<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateMailRuleParams,
) -> Res<MailRule> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO mail_rules (
           account_id, priority, name, match_field, match_value, action, target_folder, enabled
         ) VALUES (
           $1, $2, $3, $4, lower(btrim($5::text)), $6, $7, $8
         )
         RETURNING {RULE_COLS}"
    )))
    .bind(p.account_id)
    .bind(p.priority)
    .bind(&p.name)
    .bind(&p.match_field)
    .bind(&p.match_value)
    .bind(&p.action)
    .bind(&p.target_folder)
    .bind(p.enabled)
    .fetch_one(db)
    .await
}

#[derive(Default)]
pub struct UpdateMailRuleParams {
    pub priority: Option<i32>,
    pub name: Option<String>,
    pub match_field: Option<String>,
    pub match_value: Option<String>,
    pub action: Option<String>,
    pub target_folder: Option<String>,
    pub enabled: Option<bool>,
}

pub async fn update_mail_rule<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    account_id: Uuid,
    p: &UpdateMailRuleParams,
) -> Res<Option<MailRule>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE mail_rules SET
           priority      = coalesce($1, priority),
           name          = coalesce($2, name),
           match_field   = coalesce($3, match_field),
           match_value   = coalesce(lower(btrim($4::text)), match_value),
           action        = coalesce($5, action),
           target_folder = coalesce($6, target_folder),
           enabled       = coalesce($7, enabled),
           updated_at    = now()
         WHERE id = $8
           AND account_id = $9
         RETURNING {RULE_COLS}"
    )))
    .bind(p.priority)
    .bind(&p.name)
    .bind(&p.match_field)
    .bind(&p.match_value)
    .bind(&p.action)
    .bind(&p.target_folder)
    .bind(p.enabled)
    .bind(id)
    .bind(account_id)
    .fetch_optional(db)
    .await
}

pub async fn delete_mail_rule<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    account_id: Uuid,
) -> Res<Option<Uuid>> {
    sqlx::query_scalar("DELETE FROM mail_rules WHERE id = $1 AND account_id = $2 RETURNING id")
        .bind(id)
        .bind(account_id)
        .fetch_optional(db)
        .await
}

#[derive(Default)]
pub struct CreateMailTriageLogParams {
    pub account_id: Uuid,
    pub imap_uid: i64,
    pub uid_validity: i64,
    pub message_id: String,
    pub from_email: String,
    pub from_name: String,
    pub subject: String,
    pub source_folder: String,
    pub action: String,
    pub target_folder: String,
    pub tier: String,
    pub reason: String,
    pub dry_run: bool,
}

pub async fn create_mail_triage_log<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateMailTriageLogParams,
) -> Res<MailTriageLog> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO mail_triage_log (
           account_id, imap_uid, uid_validity, message_id, from_email, from_name, subject,
           source_folder, action, target_folder, tier, reason, dry_run
         ) VALUES (
           $1, $2, $3, $4, $5, $6, $7,
           $8, $9, $10, $11, $12, $13
         )
         RETURNING {LOG_COLS}"
    )))
    .bind(p.account_id)
    .bind(p.imap_uid)
    .bind(p.uid_validity)
    .bind(&p.message_id)
    .bind(&p.from_email)
    .bind(&p.from_name)
    .bind(&p.subject)
    .bind(&p.source_folder)
    .bind(&p.action)
    .bind(&p.target_folder)
    .bind(&p.tier)
    .bind(&p.reason)
    .bind(p.dry_run)
    .fetch_one(db)
    .await
}

pub async fn get_mail_triage_log<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    account_id: Uuid,
) -> Res<Option<MailTriageLog>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {LOG_COLS} FROM mail_triage_log WHERE id = $1 AND account_id = $2"
    )))
    .bind(id)
    .bind(account_id)
    .fetch_optional(db)
    .await
}

pub async fn list_mail_triage_log<'e>(
    db: impl PgExecutor<'e>,
    account_id: Uuid,
    row_limit: i32,
) -> Res<Vec<MailTriageLog>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {LOG_COLS}
         FROM mail_triage_log
         WHERE account_id = $1
           AND dismissed_at IS NULL
         ORDER BY created_at DESC, id DESC
         LIMIT $2::int"
    )))
    .bind(account_id)
    .bind(row_limit)
    .fetch_all(db)
    .await
}

pub async fn mark_mail_triage_log_undone<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    account_id: Uuid,
) -> Res<Option<MailTriageLog>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE mail_triage_log SET
           undone_at = now()
         WHERE id = $1
           AND account_id = $2
           AND undone_at IS NULL
         RETURNING {LOG_COLS}"
    )))
    .bind(id)
    .bind(account_id)
    .fetch_optional(db)
    .await
}

pub async fn dismiss_all_mail_triage_log<'e>(
    db: impl PgExecutor<'e>,
    account_id: Uuid,
) -> Res<Vec<Uuid>> {
    sqlx::query_scalar(
        "UPDATE mail_triage_log SET
           dismissed_at = now()
         WHERE account_id = $1
           AND dismissed_at IS NULL
         RETURNING id",
    )
    .bind(account_id)
    .fetch_all(db)
    .await
}

pub async fn dismiss_mail_triage_log_by_ids<'e>(
    db: impl PgExecutor<'e>,
    account_id: Uuid,
    ids: &[Uuid],
) -> Res<Vec<Uuid>> {
    sqlx::query_scalar(
        "UPDATE mail_triage_log SET
           dismissed_at = now()
         WHERE account_id = $1
           AND dismissed_at IS NULL
           AND id = ANY($2::uuid[])
         RETURNING id",
    )
    .bind(account_id)
    .bind(ids)
    .fetch_all(db)
    .await
}

pub async fn restore_mail_triage_log_by_ids<'e>(
    db: impl PgExecutor<'e>,
    account_id: Uuid,
    ids: &[Uuid],
) -> Res<()> {
    sqlx::query(
        "UPDATE mail_triage_log SET
           dismissed_at = NULL
         WHERE account_id = $1
           AND id = ANY($2::uuid[])",
    )
    .bind(account_id)
    .bind(ids)
    .execute(db)
    .await
    .map(|_| ())
}

#[derive(Default)]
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

/// `None` when the row already existed (`ON CONFLICT DO NOTHING`).
pub async fn enqueue_mail_triage<'e>(
    db: impl PgExecutor<'e>,
    p: &EnqueueMailTriageParams,
) -> Res<Option<MailTriageQueue>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO mail_triage_queue (
           account_id, workspace_id, user_id, imap_uid, uid_validity, message_id,
           from_email, from_name, subject, list_unsubscribe, snippet, received_at
         ) VALUES (
           $1, $2, $3, $4, $5, $6,
           $7, $8, $9, $10, $11, $12
         )
         ON CONFLICT (account_id, uid_validity, imap_uid) DO NOTHING
         RETURNING {QUEUE_COLS}"
    )))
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

pub async fn list_decided_mail_triage_items<'e>(
    db: impl PgExecutor<'e>,
    account_id: Uuid,
    row_limit: i32,
) -> Res<Vec<MailTriageQueue>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {QUEUE_COLS}
         FROM mail_triage_queue
         WHERE account_id = $1
           AND status = 'decided'
         ORDER BY created_at ASC
         LIMIT $2::int"
    )))
    .bind(account_id)
    .bind(row_limit)
    .fetch_all(db)
    .await
}

pub async fn mark_mail_triage_applied<'e>(db: impl PgExecutor<'e>, id: Uuid) -> Res<()> {
    sqlx::query(
        "UPDATE mail_triage_queue SET
           status     = 'applied',
           last_error = '',
           updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .execute(db)
    .await
    .map(|_| ())
}

pub async fn count_pending_mail_triage<'e>(db: impl PgExecutor<'e>, account_id: Uuid) -> Res<i32> {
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

pub async fn claim_mail_triage_batch<'e>(
    db: impl PgExecutor<'e>,
    account_id: Uuid,
    stale_before: DateTime<Utc>,
    max_attempts: i32,
    batch: i32,
) -> Res<Vec<MailTriageQueue>> {
    sqlx::query_as(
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
         RETURNING q.id, q.account_id, q.workspace_id, q.user_id, q.imap_uid, q.uid_validity, q.message_id, q.from_email, q.from_name, q.subject, q.list_unsubscribe, q.snippet, q.received_at, q.status, q.decision_action, q.decision_folder, q.decision_reason, q.claimed_at, q.attempts, q.last_error, q.created_at, q.updated_at",
    )
    .bind(account_id)
    .bind(stale_before)
    .bind(max_attempts)
    .bind(batch)
    .fetch_all(db)
    .await
}

pub async fn save_mail_triage_decision<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    action: &str,
    folder: &str,
    reason: &str,
) -> Res<()> {
    sqlx::query(
        "UPDATE mail_triage_queue SET
           status          = 'decided',
           decision_action = $1,
           decision_folder = $2,
           decision_reason = $3,
           last_error      = '',
           updated_at      = now()
         WHERE id = $4
           AND status = 'claimed'",
    )
    .bind(action)
    .bind(folder)
    .bind(reason)
    .bind(id)
    .execute(db)
    .await
    .map(|_| ())
}

pub async fn fail_mail_triage_item<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    max_attempts: i32,
    last_error: &str,
) -> Res<()> {
    sqlx::query(
        "UPDATE mail_triage_queue SET
           status     = CASE WHEN attempts >= $1::int THEN 'failed' ELSE 'pending' END,
           last_error = $2,
           updated_at = now()
         WHERE id = $3
           AND status = 'claimed'",
    )
    .bind(max_attempts)
    .bind(last_error)
    .bind(id)
    .execute(db)
    .await
    .map(|_| ())
}

/// `(account_id, workspace_id, user_id)` of the next account with claimable work.
pub async fn next_mail_triage_account_due<'e>(
    db: impl PgExecutor<'e>,
    stale_before: DateTime<Utc>,
    max_attempts: i32,
) -> Res<Option<(Uuid, Uuid, Uuid)>> {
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
