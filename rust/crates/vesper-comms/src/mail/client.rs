//! Multi-account CRUD, local folder/message cache sync, sender screener,
//! newsletter digest and RFC 8058 unsubscribe.
//! Ported from `server/internal/mail/client.go`.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, QueryBuilder};
use url::Url;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::httpclient::{self, SafeClientOptions, SafeHttpError};
use vesper_db::models::MailAccount;

use super::radar::{Followup, normalize_message_id};
use super::service::{Service, secret_scope};
use super::smtp::default_smtp_for_imap;
use super::types::{
    DEFAULT_FOLDER, DEFAULT_IMAP_HOST, DEFAULT_POLL_INTERVAL, MAX_SNIPPET_RUNES, MessageSummary,
    Result, SearchQuery, clean_folders, internal, normalize_email, sanitize_snippet,
};

pub const PROVIDER_ICLOUD: &str = "icloud";
pub const PROVIDER_FASTMAIL: &str = "fastmail";
pub const PROVIDER_GMAIL_OAUTH: &str = "gmail_oauth";
pub const PROVIDER_JMAP: &str = "jmap";
pub const PROVIDER_IMAP: &str = "imap";

pub const AUTH_MODE_PASSWORD: &str = "password";
pub const AUTH_MODE_OAUTH2: &str = "oauth2";

pub const SENDER_DECISION_ALLOW: &str = "allow";
pub const SENDER_DECISION_NEWSLETTER: &str = "newsletter";
pub const SENDER_DECISION_SCREEN_OUT: &str = "screen_out";
pub const SENDER_DECISION_UNSUBSCRIBED: &str = "unsubscribed";

const ACCOUNT_UNIQUE_CONSTRAINT: &str = "mail_accounts_workspace_user_email_key";

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

fn is_email_conflict(e: &sqlx::Error) -> bool {
    e.to_string().contains(ACCOUNT_UNIQUE_CONSTRAINT)
}

/// Default connection settings for a mail provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderPreset {
    pub id: String,
    pub label: String,
    pub imap_host: String,
    pub imap_port: i32,
    pub smtp_host: String,
    pub smtp_port: i32,
    pub carddav_url: String,
    pub auth_mode: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub notes: String,
}

#[allow(clippy::too_many_arguments)]
fn preset(
    id: &str,
    label: &str,
    imap_host: &str,
    imap_port: i32,
    smtp_host: &str,
    smtp_port: i32,
    carddav_url: &str,
    auth_mode: &str,
    notes: &str,
) -> ProviderPreset {
    ProviderPreset {
        id: id.into(),
        label: label.into(),
        imap_host: imap_host.into(),
        imap_port,
        smtp_host: smtp_host.into(),
        smtp_port,
        carddav_url: carddav_url.into(),
        auth_mode: auth_mode.into(),
        notes: notes.into(),
    }
}

/// The built-in mail provider presets.
pub fn provider_presets() -> Vec<ProviderPreset> {
    vec![
        preset(
            PROVIDER_ICLOUD,
            "iCloud Mail",
            "imap.mail.me.com",
            993,
            "smtp.mail.me.com",
            587,
            "https://contacts.icloud.com/",
            AUTH_MODE_PASSWORD,
            "Use an Apple App-Specific Password from appleid.apple.com.",
        ),
        preset(
            PROVIDER_FASTMAIL,
            "Fastmail",
            "imap.fastmail.com",
            993,
            "smtp.fastmail.com",
            465,
            "https://carddav.fastmail.com/",
            AUTH_MODE_PASSWORD,
            "Use a Fastmail App Password with Mail + Contacts access.",
        ),
        preset(
            PROVIDER_GMAIL_OAUTH,
            "Gmail (OAuth2 / XOAUTH2)",
            "imap.gmail.com",
            993,
            "smtp.gmail.com",
            587,
            "",
            AUTH_MODE_OAUTH2,
            "Uses SASL XOAUTH2 with an OAuth2 access token (or switch to password for a Gmail App Password).",
        ),
        preset(
            PROVIDER_JMAP,
            "JMAP / Fastmail-compatible",
            "imap.fastmail.com",
            993,
            "smtp.fastmail.com",
            465,
            "",
            AUTH_MODE_PASSWORD,
            "Connects via IMAP/SMTP bridge endpoints alongside JMAP-compatible providers.",
        ),
        preset(
            PROVIDER_IMAP,
            "Custom IMAP / SMTP",
            "",
            993,
            "",
            587,
            "",
            AUTH_MODE_PASSWORD,
            "Specify your provider's IMAP and SMTP hostnames and ports.",
        ),
    ]
}

fn resolve_provider_preset(id: &str) -> Option<ProviderPreset> {
    let id = id.trim().to_lowercase();
    provider_presets().into_iter().find(|p| p.id == id)
}

/// API-safe representation of a configured mail account.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountSummary {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub display_name: String,
    pub provider: String,
    pub auth_mode: String,
    pub is_primary: bool,
    pub enabled: bool,
    pub dry_run: bool,
    pub email: String,
    pub imap_host: String,
    pub imap_port: i32,
    pub smtp_host: String,
    pub smtp_port: i32,
    pub carddav_url: String,
    pub default_folder: String,
    pub allowed_folders: Vec<String>,
    pub triage_policy: String,
    pub pinned_model: String,
    pub poll_interval_seconds: i32,
    pub signature_md: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub oauth_token_expires_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub last_synced_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub last_inbox_sync_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub last_contacts_synced_at: Option<DateTime<Utc>>,
    pub last_error: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Fields for adding a mail account.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CreateAccountInput {
    pub display_name: String,
    pub provider: String,
    pub auth_mode: String,
    pub is_primary: bool,
    pub enabled: Option<bool>,
    pub dry_run: Option<bool>,
    pub email: String,
    pub password: String,
    pub imap_host: String,
    pub imap_port: i32,
    pub smtp_host: String,
    pub smtp_port: i32,
    pub carddav_url: String,
    pub default_folder: String,
    pub allowed_folders: Vec<String>,
    pub triage_policy: String,
    pub pinned_model: String,
    pub poll_interval_seconds: i32,
    pub signature_md: String,
    pub oauth_token_expires_at: Option<DateTime<Utc>>,
}

/// Optional fields for updating an existing mail account.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateAccountInput {
    pub display_name: Option<String>,
    pub provider: Option<String>,
    pub auth_mode: Option<String>,
    pub is_primary: Option<bool>,
    pub enabled: Option<bool>,
    pub dry_run: Option<bool>,
    pub email: Option<String>,
    pub password: Option<String>,
    pub imap_host: Option<String>,
    pub imap_port: Option<i32>,
    pub smtp_host: Option<String>,
    pub smtp_port: Option<i32>,
    pub carddav_url: Option<String>,
    pub default_folder: Option<String>,
    pub allowed_folders: Option<Vec<String>>,
    pub triage_policy: Option<String>,
    pub pinned_model: Option<String>,
    pub poll_interval_seconds: Option<i32>,
    pub signature_md: Option<String>,
    pub oauth_token_expires_at: Option<DateTime<Utc>>,
}

pub fn to_account_summary(row: MailAccount) -> AccountSummary {
    AccountSummary {
        id: row.id,
        workspace_id: row.workspace_id,
        user_id: row.user_id,
        display_name: row.display_name,
        provider: row.provider,
        auth_mode: row.auth_mode,
        is_primary: row.is_primary,
        enabled: row.enabled,
        dry_run: row.dry_run,
        email: row.email,
        imap_host: row.imap_host,
        imap_port: row.imap_port,
        smtp_host: row.smtp_host,
        smtp_port: row.smtp_port,
        carddav_url: row.carddav_url,
        default_folder: row.default_folder,
        allowed_folders: row.allowed_folders,
        triage_policy: row.triage_policy,
        pinned_model: row.pinned_model,
        poll_interval_seconds: row.poll_interval_seconds,
        signature_md: row.signature_md,
        oauth_token_expires_at: row.oauth_token_expires_at,
        last_synced_at: row.last_synced_at,
        last_inbox_sync_at: row.last_inbox_sync_at,
        last_contacts_synced_at: row.last_contacts_synced_at,
        last_error: row.last_error,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

pub(crate) const ACCOUNT_COLUMNS: &str = "id, workspace_id, user_id, enabled, dry_run, email, imap_host, imap_port, carddav_url, password_nonce, password_ciphertext, default_folder, allowed_folders, triage_policy, pinned_model, poll_interval_seconds, inbox_uid_validity, last_seen_uid, last_synced_at, last_contacts_synced_at, last_error, created_at, updated_at, smtp_host, smtp_port, display_name, provider, auth_mode, is_primary, oauth_token_expires_at, signature_md, last_inbox_sync_at";

impl Service {
    /// Loads an account by id and checks it belongs to `(ws, user)`.
    pub async fn get_account_owned_by_id(
        &self,
        ws: Uuid,
        user: Uuid,
        account_id: Uuid,
    ) -> Result<MailAccount> {
        let acct = sqlx::query_as::<_, MailAccount>(sqlx::AssertSqlSafe(format!(
            "SELECT {ACCOUNT_COLUMNS} FROM mail_accounts WHERE id = $1"
        )))
        .bind(account_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?
        .ok_or_else(AppError::not_found)?;
        if acct.workspace_id != ws || acct.user_id != user {
            return Err(AppError::not_found());
        }
        Ok(acct)
    }

    /// All configured mail accounts for the user in priority order.
    pub async fn list_accounts(&self, ws: Uuid, user: Uuid) -> Result<Vec<AccountSummary>> {
        let rows = sqlx::query_as::<_, MailAccount>(sqlx::AssertSqlSafe(format!(
            "SELECT {ACCOUNT_COLUMNS} FROM mail_accounts
             WHERE workspace_id = $1 AND user_id = $2
             ORDER BY is_primary DESC, created_at ASC, id ASC"
        )))
        .bind(ws)
        .bind(user)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        Ok(rows.into_iter().map(to_account_summary).collect())
    }

    /// Adds a new mail account (multiple accounts per user are supported).
    pub async fn create_account(
        &self,
        ws: Uuid,
        user: Uuid,
        input: CreateAccountInput,
    ) -> Result<AccountSummary> {
        let Some(secret_box) = self.secret_box.as_deref() else {
            return Err(AppError::conflict(
                "SECRETS_KEY is not configured; cannot encrypt mail credentials",
            ));
        };
        let email = normalize_email(&input.email);
        if email.is_empty() || !email.contains('@') {
            return Err(AppError::invalid(
                "email",
                "a valid email address is required",
            ));
        }
        let pw = input.password.trim();
        if pw.is_empty() {
            return Err(AppError::invalid(
                "password",
                "password or OAuth2 access token is required",
            ));
        }

        let mut provider = input.provider.trim().to_lowercase();
        if provider.is_empty() {
            provider = PROVIDER_ICLOUD.to_string();
        }
        let Some(preset) = resolve_provider_preset(&provider) else {
            return Err(AppError::invalid(
                "provider",
                "must be one of icloud, fastmail, gmail_oauth, jmap, imap",
            ));
        };

        let mut auth_mode = input.auth_mode.trim().to_lowercase();
        if auth_mode.is_empty() {
            auth_mode = preset.auth_mode.clone();
        }
        if auth_mode != AUTH_MODE_PASSWORD && auth_mode != AUTH_MODE_OAUTH2 {
            return Err(AppError::invalid(
                "auth_mode",
                "must be 'password' or 'oauth2'",
            ));
        }

        let mut imap_host = input.imap_host.trim().to_string();
        if imap_host.is_empty() {
            imap_host = preset.imap_host.clone();
        }
        if imap_host.is_empty() {
            imap_host = DEFAULT_IMAP_HOST.to_string();
        }
        let mut imap_port = input.imap_port;
        if imap_port <= 0 {
            imap_port = preset.imap_port;
        }
        if !(1..=65535).contains(&imap_port) {
            return Err(AppError::invalid(
                "imap_port",
                "must be between 1 and 65535",
            ));
        }

        let mut smtp_host = input.smtp_host.trim().to_string();
        if smtp_host.is_empty() {
            smtp_host = if preset.smtp_host.is_empty() {
                default_smtp_for_imap(&imap_host).0
            } else {
                preset.smtp_host.clone()
            };
        }
        let mut smtp_port = input.smtp_port;
        if smtp_port <= 0 {
            smtp_port = if preset.smtp_port > 0 {
                preset.smtp_port
            } else {
                default_smtp_for_imap(&imap_host).1
            };
        }
        if !(1..=65535).contains(&smtp_port) {
            return Err(AppError::invalid(
                "smtp_port",
                "must be between 1 and 65535",
            ));
        }

        let mut carddav_url = input.carddav_url.trim().to_string();
        if carddav_url.is_empty() {
            carddav_url = preset.carddav_url.clone();
        }
        let display_name = input.display_name.trim().to_string();
        if display_name.len() > 120 {
            return Err(AppError::invalid(
                "display_name",
                "must be at most 120 characters",
            ));
        }
        let signature_md = input.signature_md.trim().to_string();
        if signature_md.len() > 4000 {
            return Err(AppError::invalid(
                "signature_md",
                "must be at most 4000 characters",
            ));
        }

        let mut default_folder = input.default_folder.trim().to_string();
        if default_folder.is_empty() {
            default_folder = DEFAULT_FOLDER.to_string();
        }
        let allowed = clean_folders(&input.allowed_folders, &default_folder);
        let mut poll_sec = input.poll_interval_seconds;
        if poll_sec <= 0 {
            poll_sec = DEFAULT_POLL_INTERVAL;
        }
        if !(15..=3600).contains(&poll_sec) {
            return Err(AppError::invalid(
                "poll_interval_seconds",
                "must be between 15 and 3600",
            ));
        }

        let enabled = input.enabled.unwrap_or(true);
        let dry_run = input.dry_run.unwrap_or(true);

        let sealed = secret_box
            .seal(ws, &secret_scope(user), pw.as_bytes())
            .map_err(|e| internal(format!("seal mail credentials: {e}")))?;

        let mut tx = self.pool.begin().await.map_err(db)?;

        let existing_count: i32 = sqlx::query_scalar(
            "SELECT count(*)::int FROM mail_accounts WHERE workspace_id = $1 AND user_id = $2",
        )
        .bind(ws)
        .bind(user)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;

        let is_primary = input.is_primary || existing_count == 0;
        if is_primary && existing_count > 0 {
            sqlx::query(
                "UPDATE mail_accounts SET is_primary = false, updated_at = now()
                 WHERE workspace_id = $1 AND user_id = $2 AND is_primary = true",
            )
            .bind(ws)
            .bind(user)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }

        let inserted: std::result::Result<Uuid, sqlx::Error> = sqlx::query_scalar(
            "INSERT INTO mail_accounts (
                workspace_id, user_id, enabled, dry_run, email, imap_host, imap_port,
                smtp_host, smtp_port, carddav_url, password_nonce, password_ciphertext,
                default_folder, allowed_folders, triage_policy, pinned_model,
                poll_interval_seconds, display_name, provider, auth_mode, is_primary,
                oauth_token_expires_at, signature_md
            ) VALUES (
                $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23
            ) RETURNING id",
        )
        .bind(ws)
        .bind(user)
        .bind(enabled)
        .bind(dry_run)
        .bind(&email)
        .bind(&imap_host)
        .bind(imap_port)
        .bind(&smtp_host)
        .bind(smtp_port)
        .bind(&carddav_url)
        .bind(&sealed.nonce)
        .bind(&sealed.ciphertext)
        .bind(&default_folder)
        .bind(&allowed)
        .bind(input.triage_policy.trim())
        .bind(input.pinned_model.trim())
        .bind(poll_sec)
        .bind(&display_name)
        .bind(&provider)
        .bind(&auth_mode)
        .bind(is_primary)
        .bind(input.oauth_token_expires_at)
        .bind(&signature_md)
        .fetch_one(&mut *tx)
        .await;
        let id = match inserted {
            Ok(id) => id,
            Err(e) if is_email_conflict(&e) => {
                return Err(AppError::conflict(format!(
                    "an account for {email} already exists"
                )));
            }
            Err(e) => return Err(db(e)),
        };
        tx.commit().await.map_err(db)?;

        let acct = self.get_account_owned_by_id(ws, user, id).await?;
        Ok(to_account_summary(acct))
    }

    /// Applies partial updates to a single mail account owned by the user.
    pub async fn update_account(
        &self,
        ws: Uuid,
        user: Uuid,
        account_id: Uuid,
        input: UpdateAccountInput,
    ) -> Result<AccountSummary> {
        let acct = self.get_account_owned_by_id(ws, user, account_id).await?;

        let mut display_name = acct.display_name.clone();
        if let Some(v) = &input.display_name {
            display_name = v.trim().to_string();
            if display_name.len() > 120 {
                return Err(AppError::invalid(
                    "display_name",
                    "must be at most 120 characters",
                ));
            }
        }
        let mut provider = acct.provider.clone();
        if let Some(v) = &input.provider {
            let p = v.trim().to_lowercase();
            if resolve_provider_preset(&p).is_none() {
                return Err(AppError::invalid(
                    "provider",
                    "must be one of icloud, fastmail, gmail_oauth, jmap, imap",
                ));
            }
            provider = p;
        }
        let mut auth_mode = acct.auth_mode.clone();
        if let Some(v) = &input.auth_mode {
            let am = v.trim().to_lowercase();
            if am != AUTH_MODE_PASSWORD && am != AUTH_MODE_OAUTH2 {
                return Err(AppError::invalid(
                    "auth_mode",
                    "must be 'password' or 'oauth2'",
                ));
            }
            auth_mode = am;
        }
        let enabled = input.enabled.unwrap_or(acct.enabled);
        let dry_run = input.dry_run.unwrap_or(acct.dry_run);
        let mut email = acct.email.clone();
        if let Some(v) = &input.email {
            email = normalize_email(v);
            if email.is_empty() || !email.contains('@') {
                return Err(AppError::invalid(
                    "email",
                    "a valid email address is required",
                ));
            }
        }
        let mut imap_host = acct.imap_host.clone();
        if let Some(v) = &input.imap_host
            && !v.trim().is_empty()
        {
            imap_host = v.trim().to_string();
        }
        let mut imap_port = acct.imap_port;
        if let Some(v) = input.imap_port {
            if !(1..=65535).contains(&v) {
                return Err(AppError::invalid(
                    "imap_port",
                    "must be between 1 and 65535",
                ));
            }
            imap_port = v;
        }
        let mut smtp_host = acct.smtp_host.clone();
        if let Some(v) = &input.smtp_host {
            smtp_host = v.trim().to_string();
        }
        let mut smtp_port = acct.smtp_port;
        if let Some(v) = input.smtp_port {
            if !(0..=65535).contains(&v) {
                return Err(AppError::invalid(
                    "smtp_port",
                    "must be between 0 and 65535",
                ));
            }
            smtp_port = v;
        }
        let mut carddav_url = acct.carddav_url.clone();
        if let Some(v) = &input.carddav_url {
            carddav_url = v.trim().to_string();
        }
        let mut default_folder = acct.default_folder.clone();
        if let Some(v) = &input.default_folder
            && !v.trim().is_empty()
        {
            default_folder = v.trim().to_string();
        }
        let mut allowed = acct.allowed_folders.clone();
        if let Some(v) = &input.allowed_folders {
            allowed = clean_folders(v, &default_folder);
        }
        let mut triage_policy = acct.triage_policy.clone();
        if let Some(v) = &input.triage_policy {
            triage_policy = v.trim().to_string();
        }
        let mut pinned_model = acct.pinned_model.clone();
        if let Some(v) = &input.pinned_model {
            pinned_model = v.trim().to_string();
        }
        let mut poll_sec = acct.poll_interval_seconds;
        if let Some(v) = input.poll_interval_seconds {
            if !(15..=3600).contains(&v) {
                return Err(AppError::invalid(
                    "poll_interval_seconds",
                    "must be between 15 and 3600",
                ));
            }
            poll_sec = v;
        }
        let mut signature_md = acct.signature_md.clone();
        if let Some(v) = &input.signature_md {
            signature_md = v.trim().to_string();
            if signature_md.len() > 4000 {
                return Err(AppError::invalid(
                    "signature_md",
                    "must be at most 4000 characters",
                ));
            }
        }
        let oauth_exp = input.oauth_token_expires_at.or(acct.oauth_token_expires_at);

        let mut nonce = acct.password_nonce.clone();
        let mut ct = acct.password_ciphertext.clone();
        if let Some(pw) = &input.password
            && !pw.trim().is_empty()
        {
            let Some(secret_box) = self.secret_box.as_deref() else {
                return Err(AppError::conflict(
                    "SECRETS_KEY is not configured; cannot encrypt mail credentials",
                ));
            };
            let sealed = secret_box
                .seal(ws, &secret_scope(user), pw.trim().as_bytes())
                .map_err(|e| internal(format!("seal mail credentials: {e}")))?;
            nonce = sealed.nonce;
            ct = sealed.ciphertext;
        }

        let is_primary = input.is_primary.unwrap_or(acct.is_primary);

        let mut tx = self.pool.begin().await.map_err(db)?;
        if is_primary && !acct.is_primary {
            sqlx::query(
                "UPDATE mail_accounts SET is_primary = false, updated_at = now()
                 WHERE workspace_id = $1 AND user_id = $2 AND id <> $3",
            )
            .bind(ws)
            .bind(user)
            .bind(account_id)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }

        let res = sqlx::query(
            "UPDATE mail_accounts SET
                display_name = $1, provider = $2, auth_mode = $3, is_primary = $4,
                enabled = $5, dry_run = $6, email = $7, imap_host = $8, imap_port = $9,
                smtp_host = $10, smtp_port = $11, carddav_url = $12,
                password_nonce = $13, password_ciphertext = $14,
                default_folder = $15, allowed_folders = $16, triage_policy = $17,
                pinned_model = $18, poll_interval_seconds = $19, signature_md = $20,
                oauth_token_expires_at = $21, updated_at = now()
             WHERE id = $22 AND workspace_id = $23 AND user_id = $24",
        )
        .bind(&display_name)
        .bind(&provider)
        .bind(&auth_mode)
        .bind(is_primary)
        .bind(enabled)
        .bind(dry_run)
        .bind(&email)
        .bind(&imap_host)
        .bind(imap_port)
        .bind(&smtp_host)
        .bind(smtp_port)
        .bind(&carddav_url)
        .bind(&nonce)
        .bind(&ct)
        .bind(&default_folder)
        .bind(&allowed)
        .bind(&triage_policy)
        .bind(&pinned_model)
        .bind(poll_sec)
        .bind(&signature_md)
        .bind(oauth_exp)
        .bind(account_id)
        .bind(ws)
        .bind(user)
        .execute(&mut *tx)
        .await;
        match res {
            Ok(_) => {}
            Err(e) if is_email_conflict(&e) => {
                return Err(AppError::conflict(format!(
                    "an account for {email} already exists"
                )));
            }
            Err(e) => return Err(db(e)),
        }
        tx.commit().await.map_err(db)?;

        let updated = self.get_account_owned_by_id(ws, user, account_id).await?;
        Ok(to_account_summary(updated))
    }

    /// Removes one mail account owned by the user and promotes another to
    /// primary if needed.
    pub async fn delete_account_by_id(&self, ws: Uuid, user: Uuid, account_id: Uuid) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let was_primary: Option<bool> = sqlx::query_scalar(
            "DELETE FROM mail_accounts
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3
             RETURNING is_primary",
        )
        .bind(account_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        let Some(was_primary) = was_primary else {
            return Err(AppError::not_found());
        };
        if was_primary {
            sqlx::query(
                "UPDATE mail_accounts SET is_primary = true, updated_at = now()
                 WHERE id = (
                    SELECT id FROM mail_accounts
                    WHERE workspace_id = $1 AND user_id = $2
                    ORDER BY created_at ASC, id ASC
                    LIMIT 1
                 )",
            )
            .bind(ws)
            .bind(user)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)
    }

    /// Marks the specified account as the user's primary account.
    pub async fn set_primary_account(
        &self,
        ws: Uuid,
        user: Uuid,
        account_id: Uuid,
    ) -> Result<AccountSummary> {
        self.get_account_owned_by_id(ws, user, account_id).await?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        sqlx::query(
            "UPDATE mail_accounts SET is_primary = (id = $1), updated_at = now()
             WHERE workspace_id = $2 AND user_id = $3",
        )
        .bind(account_id)
        .bind(ws)
        .bind(user)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        let updated = self.get_account_owned_by_id(ws, user, account_id).await?;
        Ok(to_account_summary(updated))
    }
}

// --- Local folder & message cache sync ---

/// Summarizes one local inbox/folder sync pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncAccountResult {
    pub account_id: Uuid,
    pub folders_synced: usize,
    pub messages_synced: usize,
    pub replies_resolved: usize,
    pub synced_at: DateTime<Utc>,
}

/// One synced (or default) mailbox folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FolderSummary {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub account_id: Option<Uuid>,
    pub name: String,
    pub delimiter: String,
    pub total_count: i32,
    pub unseen_count: i32,
    pub uid_validity: u32,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub synced_at: Option<DateTime<Utc>>,
}

/// Message metadata to upsert into `mail_messages`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CachedMessageInput {
    pub uid: u32,
    pub uid_validity: u32,
    pub message_id: String,
    pub in_reply_to: String,
    pub thread_key: String,
    pub from_email: String,
    pub from_name: String,
    pub to_addrs: Vec<String>,
    pub cc_addrs: Vec<String>,
    pub subject: String,
    pub snippet: String,
    /// `None` is Go's zero time.
    pub date_utc: Option<DateTime<Utc>>,
    pub seen: bool,
    pub flagged: bool,
    pub has_attachments: bool,
    pub is_newsletter: bool,
    pub list_id: String,
    pub list_unsubscribe_url: String,
    pub list_unsubscribe_post: String,
    pub raw_size: i64,
}

impl CachedMessageInput {
    /// Mapping used by sync and polling (Go inlines the same struct literal).
    pub fn from_summary(m: &MessageSummary) -> Self {
        Self {
            uid: m.uid,
            uid_validity: m.uid_validity,
            message_id: m.message_id.clone(),
            in_reply_to: m.in_reply_to.clone(),
            thread_key: String::new(),
            from_email: m.from_email.clone(),
            from_name: m.from_name.clone(),
            to_addrs: m.to_addrs.clone(),
            cc_addrs: m.cc_addrs.clone(),
            subject: m.subject.clone(),
            snippet: m.snippet.clone(),
            date_utc: m.received_at,
            seen: m.seen,
            flagged: m.flagged,
            has_attachments: m.has_attachments,
            is_newsletter: m.list_unsubscribe
                || !m.list_id.is_empty()
                || !m.list_unsubscribe_url.is_empty(),
            list_id: m.list_id.clone(),
            list_unsubscribe_url: m.list_unsubscribe_url.clone(),
            list_unsubscribe_post: m.list_unsubscribe_post.clone(),
            raw_size: m.raw_size,
        }
    }
}

/// Configures local inbox browsing and search.
#[derive(Debug, Clone, Default)]
pub struct ListMessagesFilter {
    pub account_id: Option<Uuid>,
    pub folder: String,
    pub query: String,
    pub unread_only: bool,
    pub flagged_only: bool,
    pub newsletters_only: bool,
    pub include_archived: bool,
    pub screener_only: bool,
    pub limit: i64,
    pub offset: i64,
}

/// A cached message enriched with sender decision and active follow-up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageItem {
    pub id: Uuid,
    pub account_id: Uuid,
    pub account_email: String,
    pub folder: String,
    pub uid_validity: u32,
    pub imap_uid: u32,
    pub message_id: String,
    pub in_reply_to: String,
    pub thread_key: String,
    pub from_email: String,
    pub from_name: String,
    pub to_addrs: Vec<String>,
    pub cc_addrs: Vec<String>,
    pub subject: String,
    pub snippet: String,
    pub date_utc: DateTime<Utc>,
    pub seen: bool,
    pub flagged: bool,
    pub has_attachments: bool,
    pub is_newsletter: bool,
    pub list_unsubscribe_url: String,
    pub list_unsubscribe_post: String,
    pub archived: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub snoozed_until: Option<DateTime<Utc>>,
    pub raw_size: i64,
    pub synced_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub sender_decision: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub active_followup: Option<Followup>,
}

/// Updates local (and best-effort remote IMAP) message state.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MessageStatePatch {
    pub seen: Option<bool>,
    pub flagged: Option<bool>,
    pub archived: Option<bool>,
    pub move_to_folder: Option<String>,
}

const MESSAGE_ITEM_SELECT: &str = "
    m.id, m.account_id, a.email AS account_email, m.folder, m.uid_validity, m.imap_uid,
    m.message_id, m.in_reply_to, m.thread_key, m.from_email, m.from_name,
    m.to_addrs, m.cc_addrs, m.subject, m.snippet, m.date_utc,
    m.seen, m.flagged, m.has_attachments, m.is_newsletter,
    m.list_unsubscribe_url, m.list_unsubscribe_post, m.archived,
    m.snoozed_until, m.raw_size, m.synced_at,
    coalesce(sd.decision, '') AS sender_decision
";

const MESSAGE_ITEM_FROM: &str = "
    FROM mail_messages m
    JOIN mail_accounts a ON a.id = m.account_id
    LEFT JOIN mail_sender_decisions sd
      ON sd.workspace_id = m.workspace_id
     AND sd.user_id = m.user_id
     AND sd.sender_email = lower(m.from_email)
";

/// Joined row behind [`MessageItem`] (not a table, so not in `vesper_db::models`).
#[derive(FromRow)]
struct MessageItemRow {
    id: Uuid,
    account_id: Uuid,
    account_email: String,
    folder: String,
    uid_validity: i64,
    imap_uid: i64,
    message_id: String,
    in_reply_to: String,
    thread_key: String,
    from_email: String,
    from_name: String,
    to_addrs: serde_json::Value,
    cc_addrs: serde_json::Value,
    subject: String,
    snippet: String,
    date_utc: DateTime<Utc>,
    seen: bool,
    flagged: bool,
    has_attachments: bool,
    is_newsletter: bool,
    list_unsubscribe_url: String,
    list_unsubscribe_post: String,
    archived: bool,
    snoozed_until: Option<DateTime<Utc>>,
    raw_size: i64,
    synced_at: DateTime<Utc>,
    sender_decision: String,
}

/// Decodes a JSON array of strings; anything else is empty (Go `decodeStringSlice`).
pub(crate) fn decode_string_slice(raw: &serde_json::Value) -> Vec<String> {
    serde_json::from_value::<Vec<String>>(raw.clone()).unwrap_or_default()
}

impl From<MessageItemRow> for MessageItem {
    fn from(r: MessageItemRow) -> Self {
        Self {
            id: r.id,
            account_id: r.account_id,
            account_email: r.account_email,
            folder: r.folder,
            uid_validity: u32::try_from(r.uid_validity).unwrap_or(0),
            imap_uid: u32::try_from(r.imap_uid).unwrap_or(0),
            message_id: r.message_id,
            in_reply_to: r.in_reply_to,
            thread_key: r.thread_key,
            from_email: r.from_email,
            from_name: r.from_name,
            to_addrs: decode_string_slice(&r.to_addrs),
            cc_addrs: decode_string_slice(&r.cc_addrs),
            subject: r.subject,
            snippet: r.snippet,
            date_utc: r.date_utc,
            seen: r.seen,
            flagged: r.flagged,
            has_attachments: r.has_attachments,
            is_newsletter: r.is_newsletter,
            list_unsubscribe_url: r.list_unsubscribe_url,
            list_unsubscribe_post: r.list_unsubscribe_post,
            archived: r.archived,
            snoozed_until: r.snoozed_until,
            raw_size: r.raw_size,
            synced_at: r.synced_at,
            sender_decision: r.sender_decision,
            active_followup: None,
        }
    }
}

#[derive(FromRow)]
struct FolderRow {
    id: Uuid,
    account_id: Uuid,
    name: String,
    delimiter: String,
    total_count: i32,
    unseen_count: i32,
    uid_validity: i64,
    synced_at: DateTime<Utc>,
}

impl Service {
    /// Pulls IMAP folders and recent messages into the local Postgres cache,
    /// runs reply detection for Waiting-For trackers, and updates
    /// `last_inbox_sync_at`.
    pub async fn sync_account(
        &self,
        ws: Uuid,
        user: Uuid,
        account_id: Uuid,
    ) -> Result<SyncAccountResult> {
        let acct = self.get_account_owned_by_id(ws, user, account_id).await?;
        let creds = self.account_credentials(&acct)?;
        let ic = match self.dial_imap(&creds).await {
            Ok(ic) => ic,
            Err(e) => {
                let _ = sqlx::query(
                    "UPDATE mail_accounts SET last_error = $1, updated_at = now() WHERE id = $2",
                )
                .bind(e.to_string())
                .bind(acct.id)
                .execute(&self.pool)
                .await;
                return Err(e);
            }
        };
        let result = self.sync_account_inner(&ic, &acct, ws, user).await;
        ic.close().await;
        result
    }

    async fn sync_account_inner(
        &self,
        ic: &Arc<dyn super::types::Client>,
        acct: &MailAccount,
        ws: Uuid,
        user: Uuid,
    ) -> Result<SyncAccountResult> {
        let mailboxes = ic.list_mailboxes().await?;
        for mb in &mailboxes {
            let delim = if mb.delimiter.is_empty() {
                "/"
            } else {
                mb.delimiter.as_str()
            };
            sqlx::query(
                "INSERT INTO mail_folders (workspace_id, user_id, account_id, name, delimiter, total_count, unseen_count, synced_at)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,now())
                 ON CONFLICT (account_id, name) DO UPDATE SET
                    delimiter = EXCLUDED.delimiter,
                    total_count = EXCLUDED.total_count,
                    unseen_count = EXCLUDED.unseen_count,
                    synced_at = now()",
            )
            .bind(ws)
            .bind(user)
            .bind(acct.id)
            .bind(&mb.name)
            .bind(delim)
            .bind(i32::try_from(mb.messages).unwrap_or(i32::MAX))
            .bind(i32::try_from(mb.unseen).unwrap_or(i32::MAX))
            .execute(&self.pool)
            .await
            .map_err(db)?;
        }

        // Always INBOX plus Sent/Drafts/Archive/Newsletters if listed.
        let mut folders_to_sync = vec!["INBOX".to_string()];
        let mut has_folder: std::collections::HashSet<String> = ["inbox".to_string()].into();
        for mb in &mailboxes {
            let lower = mb.name.trim().to_lowercase();
            if has_folder.contains(&lower) {
                continue;
            }
            if matches!(
                lower.as_str(),
                "sent" | "sent messages" | "drafts" | "archive" | "newsletters"
            ) {
                folders_to_sync.push(mb.name.clone());
                has_folder.insert(lower);
            }
        }

        let mut total_msgs = 0usize;
        let mut total_replies = 0usize;
        for folder in &folders_to_sync {
            let fetched = match ic.as_sync() {
                Some(sc) => sc.fetch_folder_messages(folder, 50).await,
                None => {
                    ic.search(&SearchQuery {
                        mailbox: folder.clone(),
                        limit: 50,
                        ..Default::default()
                    })
                    .await
                }
            };
            let summaries = match fetched {
                Ok(s) => s,
                Err(e) => {
                    // Non-INBOX folders may not exist on all providers.
                    if folder.eq_ignore_ascii_case("INBOX") {
                        return Err(e);
                    }
                    continue;
                }
            };
            let mut uid_val = 0u32;
            let mut cached = Vec::with_capacity(summaries.len());
            for m in &summaries {
                if m.uid_validity > 0 {
                    uid_val = m.uid_validity;
                }
                cached.push(CachedMessageInput::from_summary(m));
            }
            let n = self
                .upsert_cached_messages(ws, user, acct.id, folder, &cached)
                .await?;
            total_msgs += n;
            if uid_val > 0 {
                let _ = sqlx::query(
                    "UPDATE mail_folders SET uid_validity = $1, synced_at = now() WHERE account_id = $2 AND name = $3",
                )
                .bind(i64::from(uid_val))
                .bind(acct.id)
                .bind(folder)
                .execute(&self.pool)
                .await;
            }
            total_replies += self
                .detect_replies_for_messages(ws, user, acct.id, &summaries)
                .await?;
        }

        let now = Utc::now();
        sqlx::query(
            "UPDATE mail_accounts SET last_inbox_sync_at = $1, last_error = '', updated_at = now() WHERE id = $2",
        )
        .bind(now)
        .bind(acct.id)
        .execute(&self.pool)
        .await
        .map_err(db)?;

        Ok(SyncAccountResult {
            account_id: acct.id,
            folders_synced: mailboxes.len(),
            messages_synced: total_msgs,
            replies_resolved: total_replies,
            synced_at: now,
        })
    }

    /// Inserts or refreshes message summaries in `mail_messages`.
    pub async fn upsert_cached_messages(
        &self,
        ws: Uuid,
        user: Uuid,
        account_id: Uuid,
        folder: &str,
        msgs: &[CachedMessageInput],
    ) -> Result<usize> {
        if msgs.is_empty() {
            return Ok(0);
        }
        let folder = match folder.trim() {
            "" => "INBOX",
            f => f,
        };
        let mut count = 0usize;
        for m in msgs {
            if m.uid == 0 {
                continue;
            }
            let from_email = normalize_email(&m.from_email);
            let from_name = m.from_name.trim().to_string();
            let subject = m.subject.trim().to_string();
            let snippet = sanitize_snippet(&m.snippet, MAX_SNIPPET_RUNES);
            let msg_id = m.message_id.trim().to_string();
            let in_reply_to = m.in_reply_to.trim().to_string();
            let mut thread_key = m.thread_key.trim().to_string();
            if thread_key.is_empty() {
                thread_key = super::radar::compute_thread_key(&subject, &msg_id, &in_reply_to);
            }
            let date_utc = m.date_utc.unwrap_or_else(Utc::now);
            let to_json = serde_json::json!(m.to_addrs);
            let cc_json = serde_json::json!(m.cc_addrs);
            let is_newsletter = m.is_newsletter
                || !m.list_unsubscribe_url.is_empty()
                || !m.list_unsubscribe_post.is_empty()
                || !m.list_id.trim().is_empty();

            sqlx::query(
                "INSERT INTO mail_messages (
                    workspace_id, user_id, account_id, folder, uid_validity, imap_uid,
                    message_id, in_reply_to, thread_key, from_email, from_name,
                    to_addrs, cc_addrs, subject, snippet, date_utc,
                    seen, flagged, has_attachments, is_newsletter,
                    list_unsubscribe_url, list_unsubscribe_post, raw_size, synced_at
                ) VALUES (
                    $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,now()
                )
                ON CONFLICT (account_id, folder, imap_uid) DO UPDATE SET
                    uid_validity          = EXCLUDED.uid_validity,
                    message_id            = CASE WHEN EXCLUDED.message_id <> '' THEN EXCLUDED.message_id ELSE mail_messages.message_id END,
                    in_reply_to           = CASE WHEN EXCLUDED.in_reply_to <> '' THEN EXCLUDED.in_reply_to ELSE mail_messages.in_reply_to END,
                    thread_key            = CASE WHEN EXCLUDED.thread_key <> '' THEN EXCLUDED.thread_key ELSE mail_messages.thread_key END,
                    from_email            = EXCLUDED.from_email,
                    from_name             = EXCLUDED.from_name,
                    to_addrs              = EXCLUDED.to_addrs,
                    cc_addrs              = EXCLUDED.cc_addrs,
                    subject               = EXCLUDED.subject,
                    snippet               = CASE WHEN EXCLUDED.snippet <> '' THEN EXCLUDED.snippet ELSE mail_messages.snippet END,
                    date_utc              = EXCLUDED.date_utc,
                    seen                  = EXCLUDED.seen,
                    flagged               = EXCLUDED.flagged,
                    has_attachments       = EXCLUDED.has_attachments,
                    is_newsletter         = EXCLUDED.is_newsletter,
                    list_unsubscribe_url  = EXCLUDED.list_unsubscribe_url,
                    list_unsubscribe_post = EXCLUDED.list_unsubscribe_post,
                    raw_size              = EXCLUDED.raw_size,
                    synced_at             = now()",
            )
            .bind(ws)
            .bind(user)
            .bind(account_id)
            .bind(folder)
            .bind(i64::from(m.uid_validity))
            .bind(i64::from(m.uid))
            .bind(&msg_id)
            .bind(&in_reply_to)
            .bind(&thread_key)
            .bind(&from_email)
            .bind(&from_name)
            .bind(&to_json)
            .bind(&cc_json)
            .bind(&subject)
            .bind(&snippet)
            .bind(date_utc)
            .bind(m.seen)
            .bind(m.flagged)
            .bind(m.has_attachments)
            .bind(is_newsletter)
            .bind(m.list_unsubscribe_url.trim())
            .bind(m.list_unsubscribe_post.trim())
            .bind(m.raw_size)
            .execute(&self.pool)
            .await
            .map_err(db)?;
            count += 1;
        }
        Ok(count)
    }

    /// Synced mailbox folders for the user (optionally one account), falling
    /// back to sensible defaults when no sync has run yet.
    pub async fn list_folders(
        &self,
        ws: Uuid,
        user: Uuid,
        account_id: Option<Uuid>,
    ) -> Result<Vec<FolderSummary>> {
        let mut qb = QueryBuilder::<sqlx::Postgres>::new(
            "SELECT id, account_id, name, delimiter, total_count, unseen_count, uid_validity, synced_at
             FROM mail_folders
             WHERE workspace_id = ",
        );
        qb.push_bind(ws).push(" AND user_id = ").push_bind(user);
        if let Some(a) = account_id {
            qb.push(" AND account_id = ").push_bind(a);
        }
        qb.push(" ORDER BY (lower(name) = 'inbox') DESC, name ASC");
        let rows = qb
            .build_query_as::<FolderRow>()
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        if rows.is_empty() {
            let def = |name: &str| FolderSummary {
                id: None,
                account_id: None,
                name: name.to_string(),
                delimiter: "/".to_string(),
                total_count: 0,
                unseen_count: 0,
                uid_validity: 0,
                synced_at: None,
            };
            return Ok([
                "INBOX",
                "Sent",
                "Drafts",
                "Archive",
                "Newsletters",
                "Low Priority",
            ]
            .iter()
            .map(|n| def(n))
            .collect());
        }
        Ok(rows
            .into_iter()
            .map(|r| FolderSummary {
                id: Some(r.id),
                account_id: Some(r.account_id),
                name: r.name,
                delimiter: r.delimiter,
                total_count: r.total_count,
                unseen_count: r.unseen_count,
                uid_validity: u32::try_from(r.uid_validity).unwrap_or(0),
                synced_at: Some(r.synced_at),
            })
            .collect())
    }

    /// Queries the local synced message cache with full-text/ILIKE search,
    /// unread/flagged/newsletter/screener filters, sender decisions, and
    /// active follow-ups.
    pub async fn list_messages(
        &self,
        ws: Uuid,
        user: Uuid,
        f: &ListMessagesFilter,
    ) -> Result<Vec<MessageItem>> {
        let limit = if f.limit <= 0 { 50 } else { f.limit.min(200) };
        let offset = f.offset.max(0);

        // Ranked candidates from the search index; the filters below re-check
        // them (and the substring match) in SQL.
        let q = f.query.trim();
        let ranked: Vec<Uuid> = if q.is_empty() {
            Vec::new()
        } else {
            let want = usize::try_from(limit.saturating_add(offset)).unwrap_or(0);
            let mut req = vesper_search::SearchRequest::new(ws, q)
                .kinds([vesper_search::Kind::Mail])
                .viewer(user)
                .snippets(false)
                .limit(want.saturating_mul(4).clamp(50, 500));
            if let Some(a) = f.account_id {
                req = req.any_tags([format!("account:{a}")]);
            }
            vesper_search::search(&self.pool, req)
                .await
                .map_err(AppError::internal)?
                .hits
                .into_iter()
                .map(|h| h.id)
                .collect()
        };

        let mut qb = QueryBuilder::<sqlx::Postgres>::new(format!(
            "SELECT {MESSAGE_ITEM_SELECT} {MESSAGE_ITEM_FROM} WHERE m.workspace_id = "
        ));
        qb.push_bind(ws).push(" AND m.user_id = ").push_bind(user);
        if let Some(a) = f.account_id {
            qb.push(" AND m.account_id = ").push_bind(a);
        }
        let folder = f.folder.trim();
        if !folder.is_empty() {
            qb.push(" AND lower(m.folder) = lower(")
                .push_bind(folder.to_string())
                .push(")");
        }
        if f.unread_only {
            qb.push(" AND NOT m.seen");
        }
        if f.flagged_only {
            qb.push(" AND m.flagged");
        }
        if f.newsletters_only {
            qb.push(" AND (m.is_newsletter OR sd.decision = 'newsletter')");
        }
        if !f.include_archived {
            qb.push(
                " AND NOT m.archived AND (m.snoozed_until IS NULL OR m.snoozed_until <= now())",
            );
        }
        if f.screener_only {
            qb.push(
                " AND sd.decision IS NULL AND NOT EXISTS (
                    SELECT 1 FROM mail_contacts c
                    WHERE c.account_id = m.account_id AND c.email = lower(m.from_email)
                )",
            );
        }
        if !q.is_empty() {
            let like = format!("%{q}%");
            qb.push(" AND (m.id = ANY(")
                .push_bind(ranked)
                .push(") OR m.subject ILIKE ")
                .push_bind(like.clone())
                .push(" OR m.from_name ILIKE ")
                .push_bind(like.clone())
                .push(" OR m.from_email ILIKE ")
                .push_bind(like.clone())
                .push(" OR m.snippet ILIKE ")
                .push_bind(like)
                .push(")");
        }
        qb.push(" ORDER BY m.date_utc DESC, m.imap_uid DESC LIMIT ")
            .push_bind(limit)
            .push(" OFFSET ")
            .push_bind(offset);

        let rows = qb
            .build_query_as::<MessageItemRow>()
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        let mut out: Vec<MessageItem> = rows.into_iter().map(MessageItem::from).collect();
        if !out.is_empty() {
            self.attach_active_followups(ws, user, &mut out).await;
        }
        Ok(out)
    }

    /// Attaches active/due follow-ups to matching messages (errors ignored).
    async fn attach_active_followups(&self, ws: Uuid, user: Uuid, items: &mut [MessageItem]) {
        let sql = format!(
            "SELECT {}
             FROM mail_followups
             WHERE workspace_id = $1 AND user_id = $2 AND status IN ('active', 'due')
             ORDER BY due_at ASC",
            super::radar::FOLLOWUP_SELECT_COLS
        );
        let Ok(rows) =
            sqlx::query_as::<_, vesper_db::models::MailFollowup>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(ws)
                .bind(user)
                .fetch_all(&self.pool)
                .await
        else {
            return;
        };
        let active: Vec<Followup> = rows.into_iter().map(Followup::from).collect();
        if active.is_empty() {
            return;
        }
        for m in items.iter_mut() {
            let m_id = normalize_message_id(&m.message_id);
            for f in &active {
                let by_msg_id = !m_id.is_empty()
                    && !f.message_id.is_empty()
                    && normalize_message_id(&f.message_id) == m_id;
                let by_thread = !m.thread_key.is_empty()
                    && !f.thread_key.is_empty()
                    && m.thread_key == f.thread_key;
                let by_uid = f.imap_uid > 0
                    && f.imap_uid == m.imap_uid
                    && f.folder.eq_ignore_ascii_case(&m.folder)
                    && f.account_id.is_none_or(|a| a == m.account_id);
                if by_msg_id || by_thread || by_uid {
                    m.active_followup = Some(f.clone());
                    break;
                }
            }
        }
    }

    /// Updates read/flag/archive/folder state in the local cache and performs
    /// a best-effort sync to IMAP.
    pub async fn update_message_state(
        &self,
        ws: Uuid,
        user: Uuid,
        msg_id: Uuid,
        patch: MessageStatePatch,
    ) -> Result<MessageItem> {
        let mut item: MessageItem =
            sqlx::query_as::<_, MessageItemRow>(sqlx::AssertSqlSafe(format!(
                "SELECT {MESSAGE_ITEM_SELECT} {MESSAGE_ITEM_FROM}
             WHERE m.id = $1 AND m.workspace_id = $2 AND m.user_id = $3"
            )))
            .bind(msg_id)
            .bind(ws)
            .bind(user)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?
            .map(MessageItem::from)
            .ok_or_else(AppError::not_found)?;

        let orig_folder = item.folder.clone();
        let seen = patch.seen.unwrap_or(item.seen);
        let flagged = patch.flagged.unwrap_or(item.flagged);
        let archived = patch.archived.unwrap_or(item.archived);
        let mut target_folder = item.folder.clone();
        if let Some(t) = &patch.move_to_folder
            && !t.trim().is_empty()
        {
            target_folder = t.trim().to_string();
        }

        sqlx::query(
            "UPDATE mail_messages
             SET seen = $1, flagged = $2, archived = $3, folder = $4, synced_at = now()
             WHERE id = $5 AND workspace_id = $6 AND user_id = $7",
        )
        .bind(seen)
        .bind(flagged)
        .bind(archived)
        .bind(&target_folder)
        .bind(msg_id)
        .bind(ws)
        .bind(user)
        .execute(&self.pool)
        .await
        .map_err(db)?;

        item.seen = seen;
        item.flagged = flagged;
        item.archived = archived;
        item.folder = target_folder.clone();

        // Best-effort IMAP propagation.
        if item.imap_uid > 0
            && (patch.seen.is_some() || patch.flagged.is_some() || target_folder != orig_folder)
            && let Ok(acct) = self
                .get_account_owned_by_id(ws, user, item.account_id)
                .await
            && let Ok(creds) = self.account_credentials(&acct)
            && let Ok(ic) = self.dial_imap(&creds).await
        {
            if (patch.seen.is_some() || patch.flagged.is_some())
                && let Some(sc) = ic.as_sync()
                && let Err(e) = sc
                    .set_message_flags(&orig_folder, item.imap_uid, patch.seen, patch.flagged)
                    .await
            {
                tracing::warn!(err = %e, uid = item.imap_uid, "best-effort imap set flags failed");
            }
            if target_folder != orig_folder
                && let Err(e) = ic
                    .move_by_uid(&orig_folder, &[item.imap_uid], &target_folder)
                    .await
            {
                tracing::warn!(err = %e, uid = item.imap_uid, target = %target_folder, "best-effort imap move failed");
            }
            ic.close().await;
        }

        Ok(item)
    }
}

// --- Sender Screener & Newsletter Rollup & RFC 8058 Unsubscribe ---

/// A user's screening or unsubscribe decision for a sender.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, FromRow)]
pub struct SenderDecision {
    pub id: Uuid,
    pub sender_email: String,
    pub decision: String,
    pub note: String,
    pub updated_at: DateTime<Utc>,
}

impl Service {
    /// All saved sender screening decisions for the user.
    pub async fn list_sender_decisions(&self, ws: Uuid, user: Uuid) -> Result<Vec<SenderDecision>> {
        sqlx::query_as::<_, SenderDecision>(
            "SELECT id, sender_email, decision, note, updated_at
             FROM mail_sender_decisions
             WHERE workspace_id = $1 AND user_id = $2
             ORDER BY updated_at DESC, sender_email ASC",
        )
        .bind(ws)
        .bind(user)
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }

    /// Records or updates a sender screening decision.
    pub async fn set_sender_decision(
        &self,
        ws: Uuid,
        user: Uuid,
        email: &str,
        decision: &str,
        note: &str,
    ) -> Result<SenderDecision> {
        let norm_email = normalize_email(email);
        if norm_email.len() < 3 || norm_email.len() > 320 || !norm_email.contains('@') {
            return Err(AppError::invalid(
                "sender_email",
                "a valid sender email address is required",
            ));
        }
        let dec = decision.trim().to_lowercase();
        match dec.as_str() {
            SENDER_DECISION_ALLOW
            | SENDER_DECISION_NEWSLETTER
            | SENDER_DECISION_SCREEN_OUT
            | SENDER_DECISION_UNSUBSCRIBED => {}
            _ => {
                return Err(AppError::invalid(
                    "decision",
                    "must be allow, newsletter, screen_out, or unsubscribed",
                ));
            }
        }
        sqlx::query_as::<_, SenderDecision>(
            "INSERT INTO mail_sender_decisions (workspace_id, user_id, sender_email, decision, note, updated_at)
             VALUES ($1, $2, $3, $4, $5, now())
             ON CONFLICT (workspace_id, user_id, sender_email) DO UPDATE SET
                decision   = EXCLUDED.decision,
                note       = EXCLUDED.note,
                updated_at = now()
             RETURNING id, sender_email, decision, note, updated_at",
        )
        .bind(ws)
        .bind(user)
        .bind(&norm_email)
        .bind(&dec)
        .bind(note.trim())
        .fetch_one(&self.pool)
        .await
        .map_err(db)
    }
}

/// Newsletter messages from one sender with stats and RFC 8058 metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewsletterSenderGroup {
    pub sender_email: String,
    pub sender_name: String,
    pub message_count: usize,
    pub unread_count: usize,
    pub latest_date: DateTime<Utc>,
    pub latest_subject: String,
    pub list_unsubscribe_url: String,
    pub list_unsubscribe_post: String,
    pub one_click_supported: bool,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub decision: String,
    pub messages: Vec<MessageItem>,
}

/// The rolled-up newsletter digest view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewsletterDigest {
    pub total_messages: usize,
    pub total_senders: usize,
    pub groups: Vec<NewsletterSenderGroup>,
}

pub(crate) fn is_rfc8058_one_click(post_header: &str) -> bool {
    post_header
        .to_lowercase()
        .contains("list-unsubscribe=one-click")
}

impl Service {
    /// Grouped newsletter messages, sender statistics, and unsubscribe metadata.
    pub async fn get_newsletter_digest(
        &self,
        ws: Uuid,
        user: Uuid,
        limit: i64,
    ) -> Result<NewsletterDigest> {
        let limit = if limit <= 0 { 100 } else { limit.min(200) };
        let msgs = self
            .list_messages(
                ws,
                user,
                &ListMessagesFilter {
                    newsletters_only: true,
                    include_archived: false,
                    limit,
                    ..Default::default()
                },
            )
            .await?;

        let mut by_sender: HashMap<String, NewsletterSenderGroup> = HashMap::new();
        for m in &msgs {
            let key = normalize_email(&m.from_email);
            if key.is_empty() {
                continue;
            }
            let g = by_sender
                .entry(key.clone())
                .or_insert_with(|| NewsletterSenderGroup {
                    sender_email: key,
                    sender_name: m.from_name.clone(),
                    message_count: 0,
                    unread_count: 0,
                    latest_date: m.date_utc,
                    latest_subject: m.subject.clone(),
                    list_unsubscribe_url: String::new(),
                    list_unsubscribe_post: String::new(),
                    one_click_supported: false,
                    decision: m.sender_decision.clone(),
                    messages: Vec::new(),
                });
            g.message_count += 1;
            if !m.seen {
                g.unread_count += 1;
            }
            if m.date_utc > g.latest_date {
                g.latest_date = m.date_utc;
                g.latest_subject = m.subject.clone();
            }
            if g.sender_name.is_empty() && !m.from_name.is_empty() {
                g.sender_name = m.from_name.clone();
            }
            if g.list_unsubscribe_url.is_empty() && !m.list_unsubscribe_url.is_empty() {
                g.list_unsubscribe_url = m.list_unsubscribe_url.clone();
            }
            if g.list_unsubscribe_post.is_empty() && !m.list_unsubscribe_post.is_empty() {
                g.list_unsubscribe_post = m.list_unsubscribe_post.clone();
            }
            g.one_click_supported = !g.list_unsubscribe_url.is_empty()
                && is_rfc8058_one_click(&g.list_unsubscribe_post);
            g.messages.push(m.clone());
        }

        let mut groups: Vec<NewsletterSenderGroup> = by_sender.into_values().collect();
        groups.sort_by(|a, b| {
            b.latest_date
                .cmp(&a.latest_date)
                .then_with(|| a.sender_email.cmp(&b.sender_email))
        });
        Ok(NewsletterDigest {
            total_messages: msgs.len(),
            total_senders: groups.len(),
            groups,
        })
    }
}

/// Outcome of validating or executing an unsubscribe action.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UnsubscribeResult {
    pub sender_email: String,
    /// "one_click_post", "mailto", "link", "dry_run"
    pub method: String,
    pub url: String,
    pub one_click: bool,
    pub executed: bool,
    #[serde(skip_serializing_if = "is_zero_u16", default)]
    pub status_code: u16,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub decision: String,
    pub note: String,
}

fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}

/// Go `isBlockedUnsubscribeIP`: loopback, private, link-local, multicast,
/// unspecified, non-global-unicast, CGNAT (100.64/10) and ULA (fc00::/7).
pub fn is_blocked_unsubscribe_ip(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        v4 => v4,
    };
    match ip {
        IpAddr::V4(v4) => blocked_v4(v4),
        IpAddr::V6(v6) => blocked_v6(v6),
    }
}

fn blocked_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || (o[0] == 100 && (o[1] & 0xC0) == 64)
}

fn blocked_v6(ip: Ipv6Addr) -> bool {
    let seg0 = ip.segments()[0];
    ip.is_loopback()
        || ip.is_multicast()
        || ip.is_unspecified()
        || (seg0 & 0xffc0) == 0xfe80
        || (seg0 & 0xfe00) == 0xfc00
}

/// Enforces HTTPS-only (or mailto:) and blocks loopback, private, link-local,
/// CGNAT, and cloud metadata destinations against SSRF.
pub fn validate_unsubscribe_url(raw_url: &str) -> Result<Url> {
    let raw_url = raw_url.trim();
    if raw_url.is_empty() {
        return Err(AppError::invalid(
            "unsubscribe_url",
            "unsubscribe URL is required",
        ));
    }
    let u = Url::parse(raw_url)
        .map_err(|e| AppError::invalid("unsubscribe_url", format!("invalid URL: {e}")))?;
    let scheme = u.scheme().to_lowercase();
    if scheme == "mailto" {
        if u.path().trim().is_empty() {
            return Err(AppError::invalid(
                "unsubscribe_url",
                "invalid mailto address",
            ));
        }
        return Ok(u);
    }
    if scheme != "https" {
        return Err(AppError::invalid(
            "unsubscribe_url",
            "only https:// or mailto: unsubscribe URLs are permitted",
        ));
    }
    let host = match u.host() {
        Some(url::Host::Domain(d)) => d.trim().to_lowercase(),
        Some(url::Host::Ipv4(v4)) => v4.to_string(),
        Some(url::Host::Ipv6(v6)) => v6.to_string(),
        None => String::new(),
    };
    if host.is_empty() {
        return Err(AppError::invalid("unsubscribe_url", "URL host is required"));
    }
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host == "metadata.google.internal"
    {
        return Err(AppError::invalid(
            "unsubscribe_url",
            format!("blocked private or local host \"{host}\""),
        ));
    }
    if let Ok(ip) = host.parse::<IpAddr>()
        && is_blocked_unsubscribe_ip(ip)
    {
        return Err(AppError::invalid(
            "unsubscribe_url",
            format!("blocked private, loopback, or metadata IP \"{host}\""),
        ));
    }
    Ok(u)
}

impl Service {
    /// Validates an unsubscribe target (with SSRF protection), optionally
    /// executes the RFC 8058 one-click POST when `dry_run` is false and
    /// List-Unsubscribe-Post is present, and records the sender as
    /// unsubscribed.
    pub async fn unsubscribe_sender(
        &self,
        ws: Uuid,
        user: Uuid,
        sender_email: &str,
        unsubscribe_url: &str,
        unsubscribe_post: &str,
        dry_run: bool,
    ) -> Result<UnsubscribeResult> {
        let norm_email = normalize_email(sender_email);
        if norm_email.is_empty() || !norm_email.contains('@') {
            return Err(AppError::invalid(
                "sender_email",
                "a valid sender email address is required",
            ));
        }
        let mut unsubscribe_url = unsubscribe_url.trim().to_string();
        let mut unsubscribe_post = unsubscribe_post.trim().to_string();
        if unsubscribe_url.is_empty() {
            // Latest cached message from this sender for unsubscribe headers.
            if let Ok(Some((u, p))) = sqlx::query_as::<_, (String, String)>(
                "SELECT list_unsubscribe_url, list_unsubscribe_post
                 FROM mail_messages
                 WHERE workspace_id = $1 AND user_id = $2 AND lower(from_email) = $3 AND list_unsubscribe_url <> ''
                 ORDER BY date_utc DESC
                 LIMIT 1",
            )
            .bind(ws)
            .bind(user)
            .bind(&norm_email)
            .fetch_optional(&self.pool)
            .await
            {
                unsubscribe_url = u;
                unsubscribe_post = p;
            }
        }

        let parsed = validate_unsubscribe_url(&unsubscribe_url)?;
        let one_click = parsed.scheme().eq_ignore_ascii_case("https")
            && is_rfc8058_one_click(&unsubscribe_post);
        let mut res = UnsubscribeResult {
            sender_email: norm_email.clone(),
            url: parsed.to_string(),
            one_click,
            ..Default::default()
        };

        if parsed.scheme().eq_ignore_ascii_case("mailto") {
            res.method = "mailto".into();
            res.note =
                "Sender uses mailto unsubscribe; send an unsubscribe email or confirm in Mail."
                    .into();
            if !dry_run {
                self.set_sender_decision(
                    ws,
                    user,
                    &norm_email,
                    SENDER_DECISION_UNSUBSCRIBED,
                    "mailto unsubscribe",
                )
                .await?;
                res.decision = SENDER_DECISION_UNSUBSCRIBED.into();
            }
            return Ok(res);
        }

        if dry_run {
            res.method = "dry_run".into();
            res.note = if one_click {
                "Validated RFC 8058 one-click HTTPS unsubscribe endpoint (dry run; no external request sent)."
            } else {
                "Validated HTTPS unsubscribe link (dry run; no external request sent)."
            }
            .into();
            return Ok(res);
        }

        if !one_click {
            res.method = "link".into();
            res.note = "Sender does not advertise RFC 8058 one-click POST; open the validated HTTPS link manually.".into();
            self.set_sender_decision(
                ws,
                user,
                &norm_email,
                SENDER_DECISION_UNSUBSCRIBED,
                "unsubscribe link recorded",
            )
            .await?;
            res.decision = SENDER_DECISION_UNSUBSCRIBED.into();
            return Ok(res);
        }

        let status = post_one_click(&parsed).await?;
        res.method = "one_click_post".into();
        res.executed = true;
        res.status_code = status;
        if !(200..300).contains(&status) {
            return Err(internal(format!(
                "unsubscribe endpoint returned HTTP {status}"
            )));
        }
        self.set_sender_decision(
            ws,
            user,
            &norm_email,
            SENDER_DECISION_UNSUBSCRIBED,
            "RFC 8058 one-click POST",
        )
        .await?;
        res.decision = SENDER_DECISION_UNSUBSCRIBED.into();
        res.note = format!("RFC 8058 one-click unsubscribe succeeded (HTTP {status}).");
        Ok(res)
    }
}

/// POSTs `List-Unsubscribe=One-Click` through the SSRF-safe client (hostnames
/// are resolved and every answer checked; at most 3 redirects, https only;
/// 10 s budget) and drains at most 4096 bytes of the response.
async fn post_one_click(url: &Url) -> Result<u16> {
    let client = httpclient::safe_client(SafeClientOptions {
        connect_timeout: Duration::from_secs(8),
        timeout: Some(Duration::from_secs(10)),
        max_redirects: 3,
        https_only_redirects: true,
        ..Default::default()
    })
    .map_err(|e| internal(format!("rfc8058 unsubscribe post: {e}")))?;
    let req = reqwest::Client::new()
        .post(url.clone())
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("User-Agent", "VesperMail/1.0")
        .body("List-Unsubscribe=One-Click")
        .build()
        .map_err(|e| internal(format!("rfc8058 unsubscribe post: {e}")))?;
    let mut resp = client.execute(req).await.map_err(|e| match e {
        SafeHttpError::Blocked(b) => {
            AppError::invalid("unsubscribe_url", format!("resolved IP is blocked: {b}"))
        }
        other => internal(format!("rfc8058 unsubscribe post: {other}")),
    })?;
    let status = resp.status().as_u16();
    let mut drained = 0usize;
    while drained < 4096 {
        match resp.chunk().await {
            Ok(Some(c)) => drained += c.len(),
            _ => break,
        }
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::radar::{
        CreateFollowupInput, FOLLOWUP_KIND_SNOOZE, FOLLOWUP_KIND_WAITING_FOR,
        FOLLOWUP_STATUS_ACTIVE, FOLLOWUP_STATUS_DISMISSED, FOLLOWUP_STATUS_DUE,
        FOLLOWUP_STATUS_REPLIED, UpdateFollowupInput,
    };
    use crate::mail::testutil::{FakeDialer, setup_env};
    use crate::mail::types::Mailbox;
    use chrono::Duration;

    fn icloud_input(password: &str) -> CreateAccountInput {
        CreateAccountInput {
            provider: PROVIDER_ICLOUD.into(),
            email: "liam@icloud.com".into(),
            password: password.into(),
            ..Default::default()
        }
    }

    // Go TestProviderPresetsAndMultiAccountCRUD.
    #[tokio::test]
    async fn provider_presets_and_multi_account_crud() {
        let presets = provider_presets();
        assert_eq!(presets.len(), 5);
        let by_id = |id: &str| {
            presets
                .iter()
                .find(|p| p.id == id)
                .cloned()
                .expect("preset")
        };
        assert_eq!(by_id(PROVIDER_GMAIL_OAUTH).auth_mode, AUTH_MODE_OAUTH2);
        assert_eq!(by_id(PROVIDER_FASTMAIL).imap_host, "imap.fastmail.com");

        let Some(env) = setup_env(false).await else {
            return;
        };
        let (svc, ws, user) = (&env.svc, env.ws, env.user);

        let a1 = svc
            .create_account(
                ws,
                user,
                CreateAccountInput {
                    display_name: "Personal iCloud".into(),
                    ..icloud_input("app-pass-1")
                },
            )
            .await
            .expect("create account 1");
        assert!(a1.is_primary);
        assert_eq!(a1.imap_host, "imap.mail.me.com");
        assert_eq!(a1.smtp_host, "smtp.mail.me.com");

        let a2 = svc
            .create_account(
                ws,
                user,
                CreateAccountInput {
                    display_name: "Work Gmail".into(),
                    provider: PROVIDER_GMAIL_OAUTH.into(),
                    email: "liam@work.example.com".into(),
                    password: "ya29.access-token".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("create account 2");
        assert!(!a2.is_primary);
        assert_eq!(a2.auth_mode, AUTH_MODE_OAUTH2);
        assert_eq!(a2.imap_host, "imap.gmail.com");

        let accounts = svc.list_accounts(ws, user).await.expect("list");
        assert_eq!(
            accounts.iter().map(|a| a.id).collect::<Vec<_>>(),
            vec![a1.id, a2.id]
        );

        let updated = svc
            .update_account(
                ws,
                user,
                a2.id,
                UpdateAccountInput {
                    display_name: Some("Work Primary".into()),
                    signature_md: Some("Best,\nLiam".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("update account 2");
        assert_eq!(updated.display_name, "Work Primary");
        assert_eq!(updated.signature_md, "Best,\nLiam");

        let promoted = svc
            .set_primary_account(ws, user, a2.id)
            .await
            .expect("set primary");
        assert!(promoted.is_primary);
        let accounts = svc.list_accounts(ws, user).await.expect("list");
        assert_eq!(accounts[0].id, a2.id);
        assert!(accounts[0].is_primary && !accounts[1].is_primary);

        // Deleting the primary promotes the remaining account.
        svc.delete_account_by_id(ws, user, a2.id)
            .await
            .expect("delete");
        let accounts = svc.list_accounts(ws, user).await.expect("list");
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].id, a1.id);
        assert!(accounts[0].is_primary);
        env.db.close().await;
    }

    // Go TestLocalSyncSearchFilterAndStateUpdates.
    #[tokio::test]
    async fn local_sync_search_filter_and_state_updates() {
        let Some(mut env) = setup_env(true).await else {
            return;
        };
        let now = Utc::now();
        {
            let mut st = env.imap.st();
            let mb = |name: &str, messages, unseen| Mailbox {
                name: name.into(),
                delimiter: "/".into(),
                messages,
                unseen,
            };
            st.mailboxes = vec![
                mb("INBOX", 3, 2),
                mb("Archive", 0, 0),
                mb("Newsletters", 1, 1),
            ];
            st.folder_messages.insert(
                "INBOX".into(),
                vec![
                    MessageSummary {
                        uid: 101,
                        message_id: "<m101@example.com>".into(),
                        from_email: "alice@partner.example.com".into(),
                        from_name: "Alice".into(),
                        to_addrs: vec!["liam@icloud.com".into()],
                        subject: "Q4 Roadmap Review".into(),
                        snippet: "Can we finalize the Q4 milestones by Friday?".into(),
                        received_at: Some(now - Duration::minutes(10)),
                        flagged: true,
                        raw_size: 2048,
                        ..Default::default()
                    },
                    MessageSummary {
                        uid: 102,
                        message_id: "<m102@news.example.com>".into(),
                        from_email: "digest@technews.example.com".into(),
                        from_name: "Tech Weekly".into(),
                        subject: "Issue 42: AI Systems".into(),
                        snippet: "Top stories this week in distributed systems.".into(),
                        received_at: Some(now - Duration::minutes(20)),
                        list_unsubscribe: true,
                        list_unsubscribe_url: "https://technews.example.com/unsub?id=42".into(),
                        list_unsubscribe_post: "List-Unsubscribe=One-Click".into(),
                        raw_size: 8192,
                        ..Default::default()
                    },
                    MessageSummary {
                        uid: 103,
                        message_id: "<m103@example.com>".into(),
                        from_email: "mom@family.test".into(),
                        from_name: "Mom".into(),
                        subject: "Sunday dinner".into(),
                        snippet: "Bringing lasagna at 6pm.".into(),
                        received_at: Some(now - Duration::minutes(30)),
                        seen: true,
                        raw_size: 1024,
                        ..Default::default()
                    },
                ],
            );
        }
        env.svc.new_imap = Some(Arc::new(FakeDialer(env.imap.clone())));
        let (svc, ws, user, sfi) = (&env.svc, env.ws, env.user, &env.imap);

        let acct = svc
            .create_account(ws, user, icloud_input("secret"))
            .await
            .expect("create account");

        // Sync contacts so mom@family.test is known (excluded from screener).
        let raw = svc
            .get_account_owned_by_id(ws, user, acct.id)
            .await
            .expect("get account");
        svc.sync_contacts(&raw).await.expect("sync contacts");

        let defaults = svc
            .list_folders(ws, user, Some(acct.id))
            .await
            .expect("default folders");
        assert!(!defaults.is_empty());

        let res = svc.sync_account(ws, user, acct.id).await.expect("sync");
        assert_eq!((res.folders_synced, res.messages_synced), (3, 3));

        let folders = svc
            .list_folders(ws, user, Some(acct.id))
            .await
            .expect("folders");
        assert_eq!(folders.len(), 3);
        assert_eq!(folders[0].name, "INBOX");
        assert_eq!(folders[0].unseen_count, 2);

        let list = |f: ListMessagesFilter| async move { svc.list_messages(ws, user, &f).await };
        let found = list(ListMessagesFilter {
            query: "milestones".into(),
            ..Default::default()
        })
        .await
        .expect("search");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].imap_uid, 101);

        let unread = list(ListMessagesFilter {
            unread_only: true,
            ..Default::default()
        })
        .await
        .expect("unread");
        assert_eq!(unread.len(), 2);
        let flagged = list(ListMessagesFilter {
            flagged_only: true,
            ..Default::default()
        })
        .await
        .expect("flagged");
        assert_eq!(flagged.len(), 1);
        assert_eq!(flagged[0].imap_uid, 101);
        let news = list(ListMessagesFilter {
            newsletters_only: true,
            ..Default::default()
        })
        .await
        .expect("newsletters");
        assert_eq!(news.len(), 1);
        assert_eq!(news[0].imap_uid, 102);
        let screener = list(ListMessagesFilter {
            screener_only: true,
            ..Default::default()
        })
        .await
        .expect("screener");
        assert_eq!(screener.len(), 2, "mom is a contact");

        let updated = svc
            .update_message_state(
                ws,
                user,
                found[0].id,
                MessageStatePatch {
                    seen: Some(true),
                    archived: Some(true),
                    move_to_folder: Some("Archive".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("update state");
        assert!(updated.seen && updated.archived);
        assert_eq!(updated.folder, "Archive");
        {
            let st = sfi.st();
            assert_eq!(st.flag_updates.len(), 1);
            assert_eq!(st.flag_updates[0].uid, 101);
            assert_eq!(st.moved_uids.len(), 1);
            assert_eq!(st.moved_uids[0].target, "Archive");
        }

        let active = list(ListMessagesFilter::default()).await.expect("active");
        assert_eq!(active.len(), 2);
        let all = list(ListMessagesFilter {
            include_archived: true,
            ..Default::default()
        })
        .await
        .expect("all");
        assert_eq!(all.len(), 3);
        env.db.close().await;
    }

    // Go TestWaitingForAutoClearAndSnoozeRadar.
    #[tokio::test]
    async fn waiting_for_auto_clear_and_snooze_radar() {
        let Some(env) = setup_env(false).await else {
            return;
        };
        let (svc, ws, user) = (&env.svc, env.ws, env.user);
        let acct = svc
            .create_account(ws, user, icloud_input("secret"))
            .await
            .expect("create account");

        svc.upsert_cached_messages(
            ws,
            user,
            acct.id,
            "INBOX",
            &[CachedMessageInput {
                uid: 201,
                message_id: "<contract-1@vendor.test>".into(),
                from_email: "legal@vendor.test".into(),
                from_name: "Vendor Legal".into(),
                subject: "MSA Redlines".into(),
                snippet: "Please review section 4.".into(),
                date_utc: Some(Utc::now()),
                ..Default::default()
            }],
        )
        .await
        .expect("upsert cached");

        let wf1 = svc
            .create_followup(
                ws,
                user,
                CreateFollowupInput {
                    account_id: Some(acct.id),
                    kind: FOLLOWUP_KIND_WAITING_FOR.into(),
                    due_at: Some(Utc::now() + Duration::hours(24)),
                    subject: "Budget Approval".into(),
                    counterparty_email: "cfo@company.test".into(),
                    message_id: "<sent-budget-1@icloud.com>".into(),
                    note: "Need sign-off before Monday".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("wf1");
        let wf2 = svc
            .create_followup(
                ws,
                user,
                CreateFollowupInput {
                    account_id: Some(acct.id),
                    kind: FOLLOWUP_KIND_WAITING_FOR.into(),
                    due_at: Some(Utc::now() + Duration::hours(48)),
                    subject: "Design Handoff".into(),
                    counterparty_email: "designer@studio.test".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("wf2");

        let summary = |uid, mid: &str, irt: &str, from: &str, subj: &str| MessageSummary {
            uid,
            message_id: mid.into(),
            in_reply_to: irt.into(),
            from_email: from.into(),
            subject: subj.into(),
            ..Default::default()
        };

        // A self-sent message with the same Message-ID must NOT resolve wf1.
        let n = svc
            .detect_replies_for_messages(
                ws,
                user,
                acct.id,
                &[summary(
                    300,
                    "<sent-budget-1@icloud.com>",
                    "",
                    "liam@icloud.com",
                    "Budget Approval",
                )],
            )
            .await
            .expect("detect self");
        assert_eq!(n, 0);

        let n = svc
            .detect_replies_for_messages(
                ws,
                user,
                acct.id,
                &[
                    summary(
                        301,
                        "<reply-budget@company.test>",
                        "<sent-budget-1@icloud.com>",
                        "cfo@company.test",
                        "Re: Budget Approval",
                    ),
                    summary(
                        302,
                        "<reply-design@studio.test>",
                        "",
                        "designer@studio.test",
                        "Re: Fwd: Design Handoff",
                    ),
                ],
            )
            .await
            .expect("detect replies");
        assert_eq!(n, 2);

        let replied = svc
            .list_followups(
                ws,
                user,
                FOLLOWUP_STATUS_REPLIED,
                FOLLOWUP_KIND_WAITING_FOR,
                10,
            )
            .await
            .expect("replied");
        assert_eq!(replied.len(), 2);
        for r in &replied {
            assert!(r.resolved_at.is_some(), "resolved_at on {}", r.id);
            assert!(r.id == wf1.id || r.id == wf2.id);
        }

        // Snooze: active (future) hides the cached message, then becomes due.
        let snz = svc
            .create_followup(
                ws,
                user,
                CreateFollowupInput {
                    account_id: Some(acct.id),
                    kind: FOLLOWUP_KIND_SNOOZE.into(),
                    due_at: Some(Utc::now() + Duration::hours(2)),
                    subject: "MSA Redlines".into(),
                    folder: "INBOX".into(),
                    imap_uid: 201,
                    message_id: "<contract-1@vendor.test>".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("snooze");
        assert_eq!(snz.status, FOLLOWUP_STATUS_ACTIVE);
        let visible = svc
            .list_messages(ws, user, &ListMessagesFilter::default())
            .await
            .expect("visible");
        assert!(visible.is_empty(), "snoozed message hidden");

        sqlx::query("UPDATE mail_followups SET due_at = $1 WHERE id = $2")
            .bind(Utc::now() - Duration::minutes(5))
            .bind(snz.id)
            .execute(&svc.pool)
            .await
            .expect("backdate");
        let due = svc.list_due_followups(ws, user, 10).await.expect("due");
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, snz.id);
        assert_eq!(due[0].status, FOLLOWUP_STATUS_DUE);

        let dismissed = svc
            .update_followup(
                ws,
                user,
                snz.id,
                UpdateFollowupInput {
                    status: Some(FOLLOWUP_STATUS_DISMISSED.into()),
                    ..Default::default()
                },
            )
            .await
            .expect("dismiss");
        assert_eq!(dismissed.status, FOLLOWUP_STATUS_DISMISSED);
        assert!(dismissed.resolved_at.is_some());
        let visible = svc
            .list_messages(ws, user, &ListMessagesFilter::default())
            .await
            .expect("visible");
        assert_eq!(visible.len(), 1);
        env.db.close().await;
    }

    // Go TestNewsletterDigestScreenerAndSSRFUnsubscribe.
    #[tokio::test]
    async fn newsletter_digest_screener_and_ssrf_unsubscribe() {
        let Some(env) = setup_env(false).await else {
            return;
        };
        let (svc, ws, user) = (&env.svc, env.ws, env.user);
        let acct = svc
            .create_account(ws, user, icloud_input("secret"))
            .await
            .expect("create account");
        let now = Utc::now();
        let digest_msg = |uid, subj: &str, ago: i64, seen| CachedMessageInput {
            uid,
            from_email: "news@digest.example.com".into(),
            from_name: "Morning Digest".into(),
            subject: subj.into(),
            date_utc: Some(now - Duration::hours(ago)),
            seen,
            is_newsletter: true,
            list_unsubscribe_url: "https://digest.example.com/unsub/abc".into(),
            list_unsubscribe_post: "List-Unsubscribe=One-Click".into(),
            ..Default::default()
        };
        svc.upsert_cached_messages(
            ws,
            user,
            acct.id,
            "INBOX",
            &[
                digest_msg(401, "Monday Edition", 2, false),
                digest_msg(402, "Tuesday Edition", 1, true),
                CachedMessageInput {
                    uid: 403,
                    from_email: "alerts@club.example.com".into(),
                    from_name: "Club Alerts".into(),
                    subject: "Monthly Meetup".into(),
                    date_utc: Some(now - Duration::hours(3)),
                    is_newsletter: true,
                    list_unsubscribe_url: "mailto:unsub@club.example.com".into(),
                    ..Default::default()
                },
            ],
        )
        .await
        .expect("upsert newsletters");

        let digest = svc
            .get_newsletter_digest(ws, user, 50)
            .await
            .expect("digest");
        assert_eq!((digest.total_messages, digest.total_senders), (3, 2));
        let g = &digest.groups[0];
        assert_eq!(g.sender_email, "news@digest.example.com");
        assert_eq!((g.message_count, g.unread_count), (2, 1));
        assert!(g.one_click_supported);

        let sd = svc
            .set_sender_decision(
                ws,
                user,
                "news@digest.example.com",
                SENDER_DECISION_NEWSLETTER,
                "Keep in digest",
            )
            .await
            .expect("set decision");
        assert_eq!(sd.decision, SENDER_DECISION_NEWSLETTER);
        assert_eq!(
            svc.list_sender_decisions(ws, user)
                .await
                .expect("list")
                .len(),
            1
        );

        for bad in [
            "http://digest.example.com/unsub",
            "https://localhost/unsub",
            "https://127.0.0.1/unsub",
            "https://[::1]/unsub",
            "https://10.0.0.1/unsub",
            "https://192.168.1.50/unsub",
            "https://169.254.169.254/latest/meta-data/",
            "https://metadata.google.internal/computeMetadata/v1/",
            "javascript:alert(1)",
        ] {
            let r = svc
                .unsubscribe_sender(
                    ws,
                    user,
                    "news@digest.example.com",
                    bad,
                    "List-Unsubscribe=One-Click",
                    false,
                )
                .await;
            assert!(r.is_err(), "SSRF guard must reject {bad:?}");
        }

        let dry = svc
            .unsubscribe_sender(ws, user, "news@digest.example.com", "", "", true)
            .await
            .expect("dry-run");
        assert_eq!(dry.method, "dry_run");
        assert!(dry.one_click && !dry.executed);
        assert_eq!(dry.url, "https://digest.example.com/unsub/abc");

        let mailto = svc
            .unsubscribe_sender(ws, user, "alerts@club.example.com", "", "", false)
            .await
            .expect("mailto");
        assert_eq!(mailto.method, "mailto");
        assert_eq!(mailto.decision, SENDER_DECISION_UNSUBSCRIBED);
        env.db.close().await;
    }
}
