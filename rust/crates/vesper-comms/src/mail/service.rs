//! Mail Butler service: accounts, contacts, rules, triage log, IMAP
//! operations and background polling.
//! Ported from `server/internal/mail/service.go`.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_db::models::{MailAccount, MailRule, MailTriageLog};

use super::client::CachedMessageInput;
use super::queries::{
    self, CreateMailRuleParams, CreateMailTriageLogParams, EnqueueMailTriageParams,
    UpsertMailAccountParams,
};
use super::smtp::Sender;
use super::types::{
    AccountCredentials, Client, ContactsFetcher, DEFAULT_CARDDAV_URL, DEFAULT_FOLDER,
    DEFAULT_IMAP_HOST, DEFAULT_IMAP_PORT, DEFAULT_POLL_INTERVAL, ImapDialer, Mailbox,
    MessageSummary, Result, SearchQuery, clean_folders, email_domain, internal, normalize_email,
};

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

pub const CONTACTS_SYNC_INTERVAL_SECS: i64 = 15 * 60;
pub const MAX_POLL_BATCH: i32 = 30;
pub const MAX_APPLY_BATCH: i32 = 50;

/// Emitted after Mail Butler records a triage decision (Go `MailTriagedEvent`).
#[derive(Debug, Clone)]
pub struct MailTriagedEvent {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub account_id: Uuid,
    pub log_id: Uuid,
    pub uid: u32,
    pub from_email: String,
    pub from_name: String,
    pub subject: String,
    pub source_folder: String,
    pub target_folder: String,
    pub action: String,
    pub tier: String,
    pub reason: String,
    pub dry_run: bool,
}

/// Callback invoked (spawned, fire-and-forget) for each triage decision.
pub type OnMailTriagedFn =
    Arc<dyn Fn(MailTriagedEvent) -> futures_util::future::BoxFuture<'static, ()> + Send + Sync>;

/// Manages Mail Butler accounts, contacts, rules, IMAP operations, and
/// background polling (Go `mail.Service`).
#[derive(Clone)]
pub struct Service {
    pub pool: PgPool,
    /// Go `Box`; `None` means `SECRETS_KEY` is not configured.
    pub secret_box: Option<Arc<SecretBox>>,
    /// Go `NewIMAP`; `None` dials a real TLS connection.
    pub new_imap: Option<Arc<dyn ImapDialer>>,
    /// Go `NewCardDAV`; `None` uses the real CardDAV fetcher.
    pub new_carddav: Option<Arc<dyn ContactsFetcher>>,
    /// Go `NewSender`; `None` uses the real SMTP sender.
    pub new_sender: Option<Arc<dyn Sender>>,
    pub on_mail_triaged: Option<OnMailTriagedFn>,
}

/// Encryption scope for a user's mail credentials (Go `secretScope`).
pub fn secret_scope(user_id: Uuid) -> String {
    format!("mail:account:{user_id}")
}

impl Service {
    pub fn new(pool: PgPool, secret_box: Option<Arc<SecretBox>>) -> Self {
        Self {
            pool,
            secret_box,
            new_imap: None,
            new_carddav: None,
            new_sender: None,
            on_mail_triaged: None,
        }
    }

    /// Decrypts the stored password and returns connection parameters
    /// (Go `credentialsFor`).
    pub fn credentials_for(&self, acct: &MailAccount) -> Result<AccountCredentials> {
        let Some(secret_box) = self.secret_box.as_deref() else {
            return Err(AppError::conflict("SECRETS_KEY is not configured"));
        };
        let pw = secret_box
            .open(
                acct.workspace_id,
                &secret_scope(acct.user_id),
                &acct.password_nonce,
                &acct.password_ciphertext,
            )
            .map_err(|e| internal(e.to_string()))?;
        Ok(AccountCredentials {
            email: acct.email.clone(),
            password: String::from_utf8_lossy(&pw).into_owned(),
            auth_mode: acct.auth_mode.clone(),
            imap_host: acct.imap_host.clone(),
            imap_port: acct.imap_port,
            smtp_host: acct.smtp_host.clone(),
            smtp_port: acct.smtp_port,
            carddav_url: acct.carddav_url.clone(),
        })
    }

    /// Go `accountCredentials` (alias of [`Service::credentials_for`]).
    pub fn account_credentials(&self, acct: &MailAccount) -> Result<AccountCredentials> {
        self.credentials_for(acct)
    }

    /// Opens an IMAP connection via the injected dialer or a real TLS dial.
    pub async fn dial_imap(&self, creds: &AccountCredentials) -> Result<Arc<dyn Client>> {
        match &self.new_imap {
            Some(d) => d.dial(creds).await,
            None => super::imap::dial_imap(creds).await,
        }
    }

    /// The CardDAV fetcher in use (Go `carddav()`).
    pub fn carddav(&self) -> Arc<dyn ContactsFetcher> {
        match &self.new_carddav {
            Some(c) => c.clone(),
            None => Arc::new(super::carddav::CardDavFetcher),
        }
    }

    /// The outbound sender in use (Go `sender()`).
    pub fn sender(&self) -> Arc<dyn Sender> {
        match &self.new_sender {
            Some(s) => s.clone(),
            None => Arc::new(super::smtp::SmtpSender::default()),
        }
    }
}

/// Fields for saving the user's Mail Butler configuration (Go `UpsertAccountInput`).
#[derive(Debug, Clone, Default)]
pub struct UpsertAccountInput {
    pub enabled: bool,
    pub dry_run: bool,
    pub email: String,
    /// Optional on update if already stored.
    pub password: String,
    pub imap_host: String,
    pub imap_port: i32,
    pub carddav_url: String,
    pub default_folder: String,
    pub allowed_folders: Vec<String>,
    pub triage_policy: String,
    pub pinned_model: String,
    pub poll_interval_seconds: i32,
}

/// IMAP and CardDAV connectivity check results.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TestResult {
    pub imap_ok: bool,
    pub imap_error: String,
    pub carddav_ok: bool,
    pub carddav_error: String,
    pub contacts_count: usize,
}

impl Service {
    /// Saves or updates the user's Mail Butler configuration.
    pub async fn upsert_account(
        &self,
        ws: Uuid,
        user: Uuid,
        input: UpsertAccountInput,
    ) -> Result<MailAccount> {
        let Some(secret_box) = self.secret_box.as_deref() else {
            return Err(AppError::conflict(
                "SECRETS_KEY is not configured; cannot encrypt mail password",
            ));
        };
        let email = normalize_email(&input.email);
        if email.is_empty() || !email.contains('@') {
            return Err(AppError::invalid(
                "email",
                "a valid email address is required",
            ));
        }
        let mut imap_host = input.imap_host.trim().to_string();
        if imap_host.is_empty() {
            imap_host = DEFAULT_IMAP_HOST.to_string();
        }
        let mut imap_port = input.imap_port;
        if imap_port <= 0 {
            imap_port = DEFAULT_IMAP_PORT;
        }
        if !(1..=65535).contains(&imap_port) {
            return Err(AppError::invalid(
                "imap_port",
                "must be between 1 and 65535",
            ));
        }
        let mut carddav_url = input.carddav_url.trim().to_string();
        if carddav_url.is_empty() {
            carddav_url = DEFAULT_CARDDAV_URL.to_string();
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

        let existing = queries::get_mail_account(&self.pool, ws, user)
            .await
            .map_err(db)?;

        let pw = input.password.trim();
        let (nonce, ct) = if pw.is_empty() {
            // Ensure an account already exists with a stored password.
            if existing.is_none() {
                return Err(AppError::invalid(
                    "password",
                    "an iCloud App-Specific Password is required",
                ));
            }
            (Vec::new(), Vec::new())
        } else {
            let sealed = secret_box
                .seal(ws, &secret_scope(user), pw.as_bytes())
                .map_err(|e| internal(format!("seal mail password: {e}")))?;
            (sealed.nonce, sealed.ciphertext)
        };

        let params = UpsertMailAccountParams {
            workspace_id: ws,
            user_id: user,
            enabled: input.enabled,
            dry_run: input.dry_run,
            email,
            imap_host,
            imap_port,
            carddav_url,
            password_nonce: nonce,
            password_ciphertext: ct,
            default_folder,
            allowed_folders: allowed,
            triage_policy: input.triage_policy.trim().to_string(),
            pinned_model: input.pinned_model.trim().to_string(),
            poll_interval_seconds: poll_sec,
        };
        match existing {
            Some(existing) => queries::update_mail_account_by_id(&self.pool, existing.id, &params)
                .await
                .map_err(db),
            None => queries::upsert_mail_account(&self.pool, &params)
                .await
                .map_err(db),
        }
    }

    /// Returns the user's Mail Butler account, or `None` (Go `pgx.ErrNoRows`).
    pub async fn get_account(&self, ws: Uuid, user: Uuid) -> Result<Option<MailAccount>> {
        queries::get_mail_account(&self.pool, ws, user)
            .await
            .map_err(db)
    }

    /// Removes the user's Mail Butler account and cached state.
    pub async fn delete_account(&self, ws: Uuid, user: Uuid) -> Result<()> {
        queries::delete_mail_account(&self.pool, ws, user)
            .await
            .map_err(db)
    }

    async fn require_account(&self, ws: Uuid, user: Uuid) -> Result<MailAccount> {
        self.get_account(ws, user)
            .await?
            .ok_or_else(AppError::not_found)
    }

    /// Checks IMAP and CardDAV connectivity for the saved account.
    pub async fn test_account(&self, ws: Uuid, user: Uuid) -> Result<TestResult> {
        let acct = self.require_account(ws, user).await?;
        let creds = self.credentials_for(&acct)?;
        let mut out = TestResult::default();
        match self.dial_imap(&creds).await {
            Err(e) => out.imap_error = e.to_string(),
            Ok(ic) => {
                match ic.test_connection().await {
                    Err(e) => out.imap_error = e.to_string(),
                    Ok(()) => out.imap_ok = true,
                }
                ic.close().await;
            }
        }
        match self.carddav().fetch_contacts(&creds).await {
            Err(e) => out.carddav_error = e.to_string(),
            Ok(contacts) => {
                out.carddav_ok = true;
                out.contacts_count = contacts.len();
            }
        }
        Ok(out)
    }

    /// Refreshes the account's cached Apple Contacts emails via CardDAV.
    pub async fn sync_contacts(&self, acct: &MailAccount) -> Result<usize> {
        let creds = self.credentials_for(acct)?;
        let contacts = self.carddav().fetch_contacts(&creds).await?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        queries::delete_mail_contacts(&mut *tx, acct.id)
            .await
            .map_err(db)?;
        for c in &contacts {
            queries::upsert_mail_contact(&mut *tx, acct.id, &c.email, &c.display_name)
                .await
                .map_err(db)?;
        }
        queries::touch_mail_account_contacts_synced(&mut *tx, acct.id)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(contacts.len())
    }

    pub(crate) async fn require_enabled_account(
        &self,
        ws: Uuid,
        user: Uuid,
    ) -> Result<(MailAccount, AccountCredentials)> {
        let Some(acct) = self.get_account(ws, user).await? else {
            return Err(AppError::conflict(
                "mail butler is not configured yet (enable it in Settings -> Mail)",
            ));
        };
        if !acct.enabled {
            return Err(AppError::conflict(
                "mail butler is disabled (enable it in Settings -> Mail)",
            ));
        }
        let creds = self.credentials_for(&acct)?;
        Ok((acct, creds))
    }

    /// Lists all IMAP folders for the user's account.
    pub async fn list_mailboxes(&self, ws: Uuid, user: Uuid) -> Result<Vec<Mailbox>> {
        let (_, creds) = self.require_enabled_account(ws, user).await?;
        let ic = self.dial_imap(&creds).await?;
        let res = ic.list_mailboxes().await;
        ic.close().await;
        res
    }

    /// Creates an IMAP folder on the mail server.
    pub async fn create_mailbox(&self, ws: Uuid, user: Uuid, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() || name.eq_ignore_ascii_case("INBOX") {
            return Err(AppError::invalid("name", "invalid mailbox name"));
        }
        let (_, creds) = self.require_enabled_account(ws, user).await?;
        let ic = self.dial_imap(&creds).await?;
        let res = ic.create_mailbox(name).await;
        ic.close().await;
        res
    }

    /// Renames an IMAP folder on the mail server.
    pub async fn rename_mailbox(
        &self,
        ws: Uuid,
        user: Uuid,
        old_name: &str,
        new_name: &str,
    ) -> Result<()> {
        let (old_name, new_name) = (old_name.trim(), new_name.trim());
        if old_name.is_empty()
            || new_name.is_empty()
            || old_name.eq_ignore_ascii_case("INBOX")
            || new_name.eq_ignore_ascii_case("INBOX")
        {
            return Err(AppError::invalid("name", "invalid mailbox name"));
        }
        let (_, creds) = self.require_enabled_account(ws, user).await?;
        let ic = self.dial_imap(&creds).await?;
        let res = ic.rename_mailbox(old_name, new_name).await;
        ic.close().await;
        res
    }

    /// Searches an IMAP mailbox and returns newest-first summaries.
    pub async fn search_messages(
        &self,
        ws: Uuid,
        user: Uuid,
        q: &SearchQuery,
    ) -> Result<Vec<MessageSummary>> {
        let (_, creds) = self.require_enabled_account(ws, user).await?;
        let ic = self.dial_imap(&creds).await?;
        let res = ic.search(q).await;
        ic.close().await;
        res
    }

    /// Moves specific UIDs between IMAP folders and records them in the
    /// triage log as manual actions.
    pub async fn move_messages(
        &self,
        ws: Uuid,
        user: Uuid,
        source_folder: &str,
        uids: &[u32],
        target_folder: &str,
        reason: &str,
    ) -> Result<()> {
        if uids.is_empty() {
            return Err(AppError::invalid("uids", "at least one UID is required"));
        }
        let source_folder = if source_folder.is_empty() {
            "INBOX"
        } else {
            source_folder
        };
        let target_folder = target_folder.trim();
        if target_folder.is_empty() {
            return Err(AppError::invalid("target_folder", "is required"));
        }
        let (acct, creds) = self.require_enabled_account(ws, user).await?;
        let ic = self.dial_imap(&creds).await?;
        let res = async {
            ensure_mailbox_exists(ic.as_ref(), target_folder).await?;
            ic.move_by_uid(source_folder, uids, target_folder).await
        }
        .await;
        ic.close().await;
        res?;
        let reason = if reason.is_empty() {
            "Moved via Vesper chat"
        } else {
            reason
        };
        for u in uids {
            let _ = queries::create_mail_triage_log(
                &self.pool,
                &CreateMailTriageLogParams {
                    account_id: acct.id,
                    imap_uid: i64::from(*u),
                    source_folder: source_folder.to_string(),
                    action: "move".into(),
                    target_folder: target_folder.to_string(),
                    tier: "manual".into(),
                    reason: reason.to_string(),
                    dry_run: false,
                    ..Default::default()
                },
            )
            .await;
        }
        Ok(())
    }
}

/// Validates and normalizes a deterministic triage rule.
#[derive(Debug, Clone, Default)]
pub struct RuleInput {
    pub priority: i32,
    pub name: String,
    pub match_field: String,
    pub match_value: String,
    pub action: String,
    pub target_folder: String,
    pub enabled: bool,
}

const VALID_MATCH_FIELDS: [&str; 4] = ["from_email", "from_domain", "subject", "list_id"];

pub fn validate_rule_input(mut input: RuleInput) -> Result<RuleInput> {
    input.name = input.name.trim().to_string();
    input.match_field = input.match_field.trim().to_string();
    input.match_value = input.match_value.trim().to_lowercase();
    input.action = input.action.trim().to_string();
    input.target_folder = input.target_folder.trim().to_string();
    if !VALID_MATCH_FIELDS.contains(&input.match_field.as_str()) {
        return Err(AppError::invalid(
            "match_field",
            "must be one of from_email, from_domain, subject, list_id",
        ));
    }
    if input.match_value.is_empty() {
        return Err(AppError::invalid("match_value", "is required"));
    }
    if input.action != "keep" && input.action != "move" {
        return Err(AppError::invalid("action", "must be keep or move"));
    }
    if input.action == "move" && input.target_folder.is_empty() {
        return Err(AppError::invalid(
            "target_folder",
            "is required when action is move",
        ));
    }
    if input.action == "keep" {
        input.target_folder.clear();
    }
    if input.priority == 0 {
        input.priority = 100;
    }
    Ok(input)
}

impl Service {
    /// All deterministic rules for the user's account.
    pub async fn list_rules(&self, ws: Uuid, user: Uuid) -> Result<Vec<MailRule>> {
        let Some(acct) = self.get_account(ws, user).await? else {
            return Ok(Vec::new());
        };
        queries::list_mail_rules(&self.pool, acct.id)
            .await
            .map_err(db)
    }

    /// Adds a deterministic rule to the user's account.
    pub async fn create_rule(&self, ws: Uuid, user: Uuid, input: RuleInput) -> Result<MailRule> {
        let acct = self.require_account(ws, user).await?;
        let input = validate_rule_input(input)?;
        queries::create_mail_rule(
            &self.pool,
            &CreateMailRuleParams {
                account_id: acct.id,
                priority: input.priority,
                name: input.name,
                match_field: input.match_field,
                match_value: input.match_value,
                action: input.action,
                target_folder: input.target_folder,
                enabled: input.enabled,
            },
        )
        .await
        .map_err(db)
    }

    /// Removes a deterministic rule by ID.
    pub async fn delete_rule(&self, ws: Uuid, user: Uuid, rule_id: Uuid) -> Result<()> {
        let acct = self.require_account(ws, user).await?;
        match queries::delete_mail_rule(&self.pool, rule_id, acct.id)
            .await
            .map_err(db)?
        {
            Some(_) => Ok(()),
            None => Err(AppError::not_found()),
        }
    }

    /// Recent triage actions for the user's account.
    pub async fn list_triage_log(
        &self,
        ws: Uuid,
        user: Uuid,
        limit: i32,
    ) -> Result<Vec<MailTriageLog>> {
        let Some(acct) = self.get_account(ws, user).await? else {
            return Ok(Vec::new());
        };
        let limit = if limit <= 0 { 50 } else { limit.min(200) };
        queries::list_mail_triage_log(&self.pool, acct.id, limit)
            .await
            .map_err(db)
    }

    /// Dismisses triage log entries without deleting historical rows. When
    /// `explicit` is false all active entries are dismissed; when true only
    /// `ids` (and an empty list changes nothing).
    pub async fn clear_triage_log(
        &self,
        ws: Uuid,
        user: Uuid,
        ids: &[Uuid],
        explicit: bool,
    ) -> Result<Vec<Uuid>> {
        let Some(acct) = self.get_account(ws, user).await? else {
            return Ok(Vec::new());
        };
        if explicit {
            if ids.is_empty() {
                return Ok(Vec::new());
            }
            if ids.len() > 500 {
                return Err(AppError::invalid("ids", "at most 500 triage log ids"));
            }
            return queries::dismiss_mail_triage_log_by_ids(&self.pool, acct.id, ids)
                .await
                .map_err(db);
        }
        queries::dismiss_all_mail_triage_log(&self.pool, acct.id)
            .await
            .map_err(db)
    }

    /// Restores previously dismissed triage log entries (Undo).
    pub async fn restore_triage_log(&self, ws: Uuid, user: Uuid, ids: &[Uuid]) -> Result<()> {
        if ids.is_empty() {
            return Err(AppError::invalid(
                "ids",
                "at least one triage log id is required",
            ));
        }
        if ids.len() > 500 {
            return Err(AppError::invalid("ids", "at most 500 triage log ids"));
        }
        let Some(acct) = self.get_account(ws, user).await? else {
            return Ok(());
        };
        queries::restore_mail_triage_log_by_ids(&self.pool, acct.id, ids)
            .await
            .map_err(db)
    }

    /// Moves a previously moved message back to its source folder (unless it
    /// was a dry-run entry), marks the entry undone, and optionally adds a
    /// high-priority keep rule for the sender.
    pub async fn undo_triage_log(
        &self,
        ws: Uuid,
        user: Uuid,
        log_id: Uuid,
        pin_sender: bool,
    ) -> Result<MailTriageLog> {
        let acct = self.require_account(ws, user).await?;
        let entry = queries::get_mail_triage_log(&self.pool, log_id, acct.id)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        if entry.undone_at.is_some() {
            return Ok(entry);
        }
        if entry.action == "move" && !entry.dry_run && !entry.target_folder.is_empty() {
            let creds = self.credentials_for(&acct)?;
            let ic = self.dial_imap(&creds).await?;
            let res = async {
                let mut moved = false;
                if !entry.message_id.is_empty() {
                    moved = ic
                        .move_by_message_id(
                            &entry.target_folder,
                            &entry.message_id,
                            &entry.source_folder,
                        )
                        .await?;
                }
                if !moved && entry.imap_uid > 0 {
                    let _ = ic
                        .move_by_uid(
                            &entry.target_folder,
                            &[u32::try_from(entry.imap_uid).unwrap_or(0)],
                            &entry.source_folder,
                        )
                        .await;
                }
                Ok::<(), AppError>(())
            }
            .await;
            ic.close().await;
            res?;
        }
        let updated = queries::mark_mail_triage_log_undone(&self.pool, log_id, acct.id)
            .await
            .map_err(db)?
            // Concurrent undo: the row is already marked.
            .unwrap_or(entry.clone());
        if pin_sender && !entry.from_email.is_empty() {
            let _ = queries::create_mail_rule(
                &self.pool,
                &CreateMailRuleParams {
                    account_id: acct.id,
                    priority: 10,
                    name: format!("Keep {}", entry.from_email),
                    match_field: "from_email".into(),
                    match_value: normalize_email(&entry.from_email),
                    action: "keep".into(),
                    target_folder: String::new(),
                    enabled: true,
                },
            )
            .await;
        }
        Ok(updated)
    }
}

/// Outcome of Tier-1 (Contacts + explicit rules) evaluation. `matched ==
/// false` means the message should go to Tier-2 LLM triage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeterministicDecision {
    pub matched: bool,
    /// "keep" or "move"
    pub action: String,
    pub target_folder: String,
    /// "contact" or "rule"
    pub tier: String,
    pub reason: String,
}

/// Checks Apple Contacts first, then explicit rules in priority order.
pub fn evaluate_deterministic(
    msg: &MessageSummary,
    is_contact: bool,
    rules: &[MailRule],
) -> DeterministicDecision {
    if is_contact {
        return DeterministicDecision {
            matched: true,
            action: "keep".into(),
            tier: "contact".into(),
            reason: "Sender is in Apple Contacts".into(),
            ..Default::default()
        };
    }
    let from_email = normalize_email(&msg.from_email);
    let from_domain = email_domain(&from_email);
    let subject_lower = msg.subject.to_lowercase();
    let list_id_lower = msg.list_id.to_lowercase();

    for r in rules {
        if !r.enabled {
            continue;
        }
        let val = r.match_value.trim().to_lowercase();
        if val.is_empty() {
            continue;
        }
        let matched = match r.match_field.as_str() {
            "from_email" => from_email == val,
            "from_domain" => from_domain == val || from_domain.ends_with(&format!(".{val}")),
            "subject" => subject_lower.contains(&val),
            "list_id" => !list_id_lower.is_empty() && list_id_lower.contains(&val),
            _ => false,
        };
        if matched {
            let label = if r.name.is_empty() {
                format!("{}={}", r.match_field, r.match_value)
            } else {
                r.name.clone()
            };
            return DeterministicDecision {
                matched: true,
                action: r.action.clone(),
                target_folder: r.target_folder.clone(),
                tier: "rule".into(),
                reason: format!("Matched rule: {label}"),
            };
        }
    }
    DeterministicDecision::default()
}

impl Service {
    /// Syncs contacts if stale, polls new INBOX messages, runs Tier-1 triage,
    /// queues unknown senders for the runner, and applies decided Tier-2
    /// items from the runner.
    pub async fn poll_account(&self, acct: &MailAccount) -> Result<()> {
        if !acct.enabled {
            return Ok(());
        }
        let stale = match acct.last_contacts_synced_at {
            None => true,
            Some(t) => (Utc::now() - t).num_seconds() >= CONTACTS_SYNC_INTERVAL_SECS,
        };
        if stale {
            match self.sync_contacts(acct).await {
                Err(e) => tracing::warn!(account = %acct.id, err = %e, "mail contacts sync failed"),
                Ok(n) => tracing::info!(account = %acct.id, count = n, "mail contacts synced"),
            }
        }

        let creds = match self.credentials_for(acct) {
            Ok(c) => c,
            Err(e) => {
                let _ =
                    queries::update_mail_account_error(&self.pool, acct.id, &e.to_string()).await;
                return Err(e);
            }
        };
        let ic = match self.dial_imap(&creds).await {
            Ok(ic) => ic,
            Err(e) => {
                let _ =
                    queries::update_mail_account_error(&self.pool, acct.id, &e.to_string()).await;
                return Err(e);
            }
        };
        let res = self.poll_account_with(ic.as_ref(), acct).await;
        ic.close().await;
        res
    }

    async fn poll_account_with(&self, ic: &dyn Client, acct: &MailAccount) -> Result<()> {
        // 1. Apply any Tier-2 decisions already produced by the runner.
        if let Err(e) = self.apply_decided(ic, acct).await {
            tracing::warn!(account = %acct.id, err = %e, "mail apply decided failed");
        }

        // 2. Fetch new INBOX messages.
        let fetched = match ic
            .fetch_new_inbox(
                u32::try_from(acct.inbox_uid_validity).unwrap_or(0),
                u32::try_from(acct.last_seen_uid).unwrap_or(0),
                MAX_POLL_BATCH,
            )
            .await
        {
            Ok(f) => f,
            Err(e) => {
                let _ =
                    queries::update_mail_account_error(&self.pool, acct.id, &e.to_string()).await;
                return Err(e);
            }
        };

        if !fetched.messages.is_empty() {
            let cached: Vec<CachedMessageInput> = fetched
                .messages
                .iter()
                .map(CachedMessageInput::from_summary)
                .collect();
            if let Err(e) = self
                .upsert_cached_messages(acct.workspace_id, acct.user_id, acct.id, "INBOX", &cached)
                .await
            {
                tracing::warn!(account = %acct.id, err = %e, "mail cache poll messages failed");
            }
            if let Err(e) = self
                .detect_replies_for_messages(
                    acct.workspace_id,
                    acct.user_id,
                    acct.id,
                    &fetched.messages,
                )
                .await
            {
                tracing::warn!(account = %acct.id, err = %e, "mail radar reply detection failed");
            }
        }
        let _ = self
            .refresh_due_followups(acct.workspace_id, acct.user_id)
            .await;

        let rules = queries::list_mail_rules(&self.pool, acct.id)
            .await
            .map_err(db)?;

        for msg in &fetched.messages {
            let is_contact = queries::is_mail_contact(&self.pool, acct.id, &msg.from_email)
                .await
                .map_err(db)?;
            let dec = evaluate_deterministic(msg, is_contact, &rules);
            if dec.matched {
                if let Err(e) = self
                    .execute_decision(
                        ic,
                        acct,
                        msg,
                        &dec.action,
                        &dec.target_folder,
                        &dec.tier,
                        &dec.reason,
                    )
                    .await
                {
                    tracing::warn!(account = %acct.id, uid = msg.uid, err = %e, "mail tier1 execute failed");
                }
                continue;
            }
            let res = queries::enqueue_mail_triage(
                &self.pool,
                &EnqueueMailTriageParams {
                    account_id: acct.id,
                    workspace_id: acct.workspace_id,
                    user_id: acct.user_id,
                    imap_uid: i64::from(msg.uid),
                    uid_validity: i64::from(msg.uid_validity),
                    message_id: msg.message_id.clone(),
                    from_email: msg.from_email.clone(),
                    from_name: msg.from_name.clone(),
                    subject: msg.subject.clone(),
                    list_unsubscribe: msg.list_unsubscribe,
                    snippet: msg.snippet.clone(),
                    received_at: msg.received_at,
                },
            )
            .await;
            if let Err(e) = res {
                tracing::warn!(account = %acct.id, uid = msg.uid, err = %e, "mail enqueue triage failed");
            }
        }

        queries::update_mail_account_sync_state(
            &self.pool,
            acct.id,
            i64::from(fetched.uid_validity),
            i64::from(fetched.max_uid),
            "",
        )
        .await
        .map_err(db)
    }

    async fn apply_decided(&self, ic: &dyn Client, acct: &MailAccount) -> Result<()> {
        let items = queries::list_decided_mail_triage_items(&self.pool, acct.id, MAX_APPLY_BATCH)
            .await
            .map_err(db)?;
        for it in items {
            let mut action = it.decision_action.clone();
            let mut folder = it.decision_folder.clone();
            if action == "move" {
                folder =
                    resolve_allowed_folder(&folder, &acct.allowed_folders, &acct.default_folder);
            } else {
                action = "keep".into();
                folder = String::new();
            }
            let msg = MessageSummary {
                uid: u32::try_from(it.imap_uid).unwrap_or(0),
                uid_validity: u32::try_from(it.uid_validity).unwrap_or(0),
                message_id: it.message_id.clone(),
                from_email: it.from_email.clone(),
                from_name: it.from_name.clone(),
                subject: it.subject.clone(),
                ..Default::default()
            };
            self.execute_decision(ic, acct, &msg, &action, &folder, "llm", &it.decision_reason)
                .await?;
            queries::mark_mail_triage_applied(&self.pool, it.id)
                .await
                .map_err(db)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_decision(
        &self,
        ic: &dyn Client,
        acct: &MailAccount,
        msg: &MessageSummary,
        action: &str,
        target_folder: &str,
        tier: &str,
        reason: &str,
    ) -> Result<()> {
        if action == "move" && !acct.dry_run {
            ensure_mailbox_exists(ic, target_folder).await?;
            ic.move_by_uid("INBOX", &[msg.uid], target_folder).await?;
        }
        let row = queries::create_mail_triage_log(
            &self.pool,
            &CreateMailTriageLogParams {
                account_id: acct.id,
                imap_uid: i64::from(msg.uid),
                uid_validity: i64::from(msg.uid_validity),
                message_id: msg.message_id.clone(),
                from_email: msg.from_email.clone(),
                from_name: msg.from_name.clone(),
                subject: msg.subject.clone(),
                source_folder: "INBOX".into(),
                action: action.to_string(),
                target_folder: target_folder.to_string(),
                tier: tier.to_string(),
                reason: reason.to_string(),
                dry_run: acct.dry_run,
            },
        )
        .await
        .map_err(db)?;
        if let Some(cb) = &self.on_mail_triaged {
            let ev = MailTriagedEvent {
                workspace_id: acct.workspace_id,
                user_id: acct.user_id,
                account_id: acct.id,
                log_id: row.id,
                uid: msg.uid,
                from_email: msg.from_email.clone(),
                from_name: msg.from_name.clone(),
                subject: msg.subject.clone(),
                source_folder: "INBOX".into(),
                target_folder: target_folder.to_string(),
                action: action.to_string(),
                tier: tier.to_string(),
                reason: reason.to_string(),
                dry_run: acct.dry_run,
            };
            tokio::spawn(cb(ev));
        }
        Ok(())
    }

    /// Polls all enabled Mail Butler accounts on a ticker until `shutdown`
    /// flips to true (or its sender is dropped).
    pub async fn run(&self, tick: Duration, mut shutdown: tokio::sync::watch::Receiver<bool>) {
        let tick = if tick.is_zero() {
            Duration::from_secs(15)
        } else {
            tick
        };
        let mut interval = tokio::time::interval(tick);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                _ = interval.tick() => {}
            }
            if *shutdown.borrow() {
                return;
            }
            self.poll_due().await;
        }
    }

    pub(crate) async fn poll_due(&self) {
        let accts = match queries::list_enabled_mail_accounts(&self.pool).await {
            Ok(a) => a,
            Err(e) => {
                tracing::warn!(err = %e, "mail poller list accounts");
                return;
            }
        };
        let now = Utc::now();
        for acct in accts {
            let interval = i64::from(acct.poll_interval_seconds).max(15);
            // Poll immediately if decided items are waiting, or when the
            // account's poll interval elapsed.
            let mut due = match acct.last_synced_at {
                None => true,
                Some(t) => (now - t).num_seconds() >= interval,
            };
            if !due {
                due = queries::list_decided_mail_triage_items(&self.pool, acct.id, 1)
                    .await
                    .map(|v| !v.is_empty())
                    .unwrap_or(false);
            }
            if !due {
                continue;
            }
            if let Err(e) = self.poll_account(&acct).await {
                tracing::warn!(account = %acct.id, err = %e, "mail poll failed");
            }
        }
    }
}

/// Picks the folder from `allowed` matching `requested` (case-insensitive),
/// else the account default, else [`DEFAULT_FOLDER`].
pub fn resolve_allowed_folder(requested: &str, allowed: &[String], fallback: &str) -> String {
    let req = requested.trim();
    for f in allowed {
        if f.eq_ignore_ascii_case(req) {
            return f.clone();
        }
    }
    if !fallback.trim().is_empty() {
        return fallback.trim().to_string();
    }
    DEFAULT_FOLDER.to_string()
}

pub(crate) async fn ensure_mailbox_exists(ic: &dyn Client, name: &str) -> Result<()> {
    let boxes = ic.list_mailboxes().await?;
    if boxes.iter().any(|b| b.name.eq_ignore_ascii_case(name)) {
        return Ok(());
    }
    ic.create_mailbox(name).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::testutil::setup_env;
    use crate::mail::types::{InboxFetchResult, MAX_TRIAGE_ATTEMPTS, MessageSummary};

    fn summary(uid: u32, mid: &str, from: &str, subject: &str) -> MessageSummary {
        MessageSummary {
            uid,
            uid_validity: 42,
            message_id: mid.into(),
            from_email: from.into(),
            subject: subject.into(),
            received_at: Some(Utc::now()),
            ..Default::default()
        }
    }

    // Go TestMailButlerPipelineDryRunLiveAndUndo.
    #[tokio::test]
    async fn mail_butler_pipeline_dry_run_live_and_undo() {
        let Some(env) = setup_env(false).await else {
            return;
        };
        let (svc, ws, user, fi) = (&env.svc, env.ws, env.user, &env.imap);

        // 1. Account is opt-in (enabled=false, dry_run=true).
        let acct = svc
            .upsert_account(
                ws,
                user,
                UpsertAccountInput {
                    enabled: false,
                    dry_run: true,
                    email: "liam@icloud.com".into(),
                    password: "xxxx-xxxx-xxxx-xxxx".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("upsert account");
        assert!(!acct.enabled && acct.dry_run);

        // Updating settings without re-sending the password keeps it.
        let acct = svc
            .upsert_account(
                ws,
                user,
                UpsertAccountInput {
                    enabled: true,
                    dry_run: true,
                    email: "liam@icloud.com".into(),
                    default_folder: "Low Priority".into(),
                    allowed_folders: vec![
                        "Low Priority".into(),
                        "Newsletters".into(),
                        "Receipts".into(),
                    ],
                    ..Default::default()
                },
            )
            .await
            .expect("enable account without password");

        svc.create_rule(
            ws,
            user,
            RuleInput {
                priority: 50,
                name: "Substack".into(),
                match_field: "from_domain".into(),
                match_value: "substack.com".into(),
                action: "move".into(),
                target_folder: "Newsletters".into(),
                enabled: true,
            },
        )
        .await
        .expect("create rule");

        // 3 messages: Apple Contact, rule match, unknown sender.
        let mut promo = summary(
            103,
            "<m3@promo.example>",
            "deals@promo.example",
            "50% off today!",
        );
        promo.list_unsubscribe = true;
        promo.snippet = "Save big on everything".into();
        fi.st().fetched = InboxFetchResult {
            uid_validity: 42,
            max_uid: 103,
            messages: vec![
                summary(101, "<m1@family.test>", "mom@family.test", "Sunday dinner"),
                summary(
                    102,
                    "<m2@substack.com>",
                    "writer@substack.com",
                    "Weekly issue",
                ),
                promo,
            ],
        };

        svc.poll_account(&acct)
            .await
            .expect("poll account (dry-run)");
        assert!(fi.st().moved_uids.is_empty(), "dry-run must not move");

        let logs = svc.list_triage_log(ws, user, 10).await.expect("list logs");
        assert_eq!(logs.len(), 2, "tier-1 log entries");

        let pending = queries::count_pending_mail_triage(&svc.pool, acct.id)
            .await
            .expect("count pending");
        assert_eq!(pending, 1);

        // Runner claims and decides the queued item with a disallowed folder.
        let batch = queries::claim_mail_triage_batch(
            &svc.pool,
            acct.id,
            Utc::now() - chrono::Duration::minutes(5),
            MAX_TRIAGE_ATTEMPTS,
            10,
        )
        .await
        .expect("claim batch");
        assert_eq!(batch.len(), 1);
        queries::save_mail_triage_decision(
            &svc.pool,
            batch[0].id,
            "move",
            "HallucinatedFolder",
            "Promotional marketing email",
        )
        .await
        .expect("save decision");

        // Flip to LIVE and poll again to apply the decided item.
        let acct = svc
            .upsert_account(
                ws,
                user,
                UpsertAccountInput {
                    enabled: true,
                    dry_run: false,
                    email: "liam@icloud.com".into(),
                    default_folder: "Low Priority".into(),
                    allowed_folders: vec![
                        "Low Priority".into(),
                        "Newsletters".into(),
                        "Receipts".into(),
                    ],
                    ..Default::default()
                },
            )
            .await
            .expect("switch to live");
        fi.st().fetched = InboxFetchResult {
            uid_validity: 42,
            max_uid: 103,
            messages: Vec::new(),
        };
        svc.poll_account(&acct).await.expect("poll live");

        {
            let st = fi.st();
            assert_eq!(st.moved_uids.len(), 1);
            assert_eq!(st.moved_uids[0].target, "Low Priority", "fallback folder");
            assert!(
                st.created.iter().any(|c| c == "Low Priority"),
                "{:?}",
                st.created
            );
        }

        let logs = svc.list_triage_log(ws, user, 10).await.expect("logs");
        assert_eq!(logs.len(), 3);
        let llm = &logs[0]; // newest first
        assert_eq!(llm.tier, "llm");
        assert!(!llm.dry_run);
        let undone = svc
            .undo_triage_log(ws, user, llm.id, true)
            .await
            .expect("undo");
        assert!(undone.undone_at.is_some());
        {
            let st = fi.st();
            assert_eq!(st.moved_msg_id.len(), 1);
            assert_eq!(st.moved_msg_id[0].target, "INBOX");
        }
        let rules = svc.list_rules(ws, user).await.expect("rules");
        assert!(
            rules.iter().any(|r| r.match_field == "from_email"
                && r.match_value == "deals@promo.example"
                && r.action == "keep"),
            "undo with pin_sender must create a keep rule"
        );
        env.db.close().await;
    }

    // Go TestCredentialsForPreservesAuthModeAndSMTP.
    #[tokio::test]
    async fn credentials_for_preserves_auth_mode_and_smtp() {
        use base64::Engine as _;
        let key = base64::engine::general_purpose::STANDARD.encode([9u8; 32]);
        let sb = Arc::new(SecretBox::new(&key).expect("box").expect("key"));
        let ws = Uuid::new_v4();
        let user = Uuid::new_v4();
        let sealed = sb
            .seal(ws, &secret_scope(user), b"ya29.oauth-access-token")
            .expect("seal");
        let pool = PgPool::connect_lazy("postgres://unused@127.0.0.1:1/unused").expect("lazy");
        let svc = Service::new(pool, Some(sb));
        for mode in ["xoauth2", "oauth2"] {
            let mut acct = crate::mail::testutil::blank_account();
            acct.workspace_id = ws;
            acct.user_id = user;
            acct.email = "alice@gmail.com".into();
            acct.auth_mode = mode.into();
            acct.imap_host = "imap.gmail.com".into();
            acct.imap_port = 993;
            acct.smtp_host = "smtp.gmail.com".into();
            acct.smtp_port = 587;
            acct.carddav_url = "https://www.googleapis.com/carddav/v1/".into();
            acct.password_nonce = sealed.nonce.clone();
            acct.password_ciphertext = sealed.ciphertext.clone();
            let creds = svc.credentials_for(&acct).expect("credentials");
            assert_eq!(creds.auth_mode, mode);
            assert_eq!(
                (creds.smtp_host.as_str(), creds.smtp_port),
                ("smtp.gmail.com", 587)
            );
            assert_eq!(
                (creds.imap_host.as_str(), creds.imap_port),
                ("imap.gmail.com", 993)
            );
            assert_eq!(creds.password, "ya29.oauth-access-token");
        }
    }
}
