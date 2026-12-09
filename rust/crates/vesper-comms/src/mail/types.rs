//! Shared mail types, constants, and the IMAP / CardDAV client traits.
//! Ported from `server/internal/mail/types.go`.
//!
//! Go returned plain `error`s (wrapped with `%w`); the port returns
//! [`AppError`] everywhere: validation failures keep their `Invalid` /
//! `Conflict` / `NotFound` shape and anything else is `AppError::Internal`
//! carrying the same message text Go formatted.

use std::collections::HashSet;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use vesper_core::error::AppError;

/// Result alias used across the mail module.
pub type Result<T> = std::result::Result<T, AppError>;

/// Builds an `AppError::Internal` from a message (Go `fmt.Errorf`).
pub fn internal(msg: impl Into<String>) -> AppError {
    AppError::internal(msg.into())
}

pub const DEFAULT_IMAP_HOST: &str = "imap.mail.me.com";
pub const DEFAULT_IMAP_PORT: i32 = 993;
pub const DEFAULT_CARDDAV_URL: &str = "https://contacts.icloud.com/";
pub const DEFAULT_FOLDER: &str = "Low Priority";
pub const DEFAULT_POLL_INTERVAL: i32 = 60;
pub const MAX_SNIPPET_RUNES: usize = 600;
pub const MAX_TRIAGE_ATTEMPTS: i32 = 3;

/// Starter set of non-inbox folders the classifier may move mail into.
pub const DEFAULT_ALLOWED_FOLDERS: [&str; 3] = ["Low Priority", "Newsletters", "Receipts"];

/// Used when the user hasn't customized their plain-English triage instructions.
pub const DEFAULT_TRIAGE_POLICY: &str = "Keep in INBOX:
- Personal emails from real humans, friends, family, or colleagues
- Important notices: bills, invoices, statements, payment due notices, banking/financial alerts, tax documents, medical/dental/insurance notices, government mail, travel/flight confirmations, account security alerts, and direct order/delivery problems

Move out of INBOX:
- Newsletters, digests, blogs, and mailing lists -> Newsletters
- Routine purchase receipts and shipping confirmations -> Receipts
- Marketing, promotions, sales, cold outreach, and low-priority automated notifications -> Low Priority";

/// One IMAP folder on the mail server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mailbox {
    pub name: String,
    pub delimiter: String,
    pub messages: u32,
    pub unseen: u32,
}

/// Metadata and short plain-text snippet fetched for search results or triage.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MessageSummary {
    pub uid: u32,
    pub uid_validity: u32,
    pub message_id: String,
    pub in_reply_to: String,
    pub from_email: String,
    pub from_name: String,
    pub to_addrs: Vec<String>,
    pub cc_addrs: Vec<String>,
    pub subject: String,
    pub list_id: String,
    pub list_unsubscribe: bool,
    pub list_unsubscribe_url: String,
    pub list_unsubscribe_post: String,
    pub seen: bool,
    pub flagged: bool,
    pub has_attachments: bool,
    pub raw_size: i64,
    pub snippet: String,
    /// `None` is Go's zero `time.Time`.
    pub received_at: Option<DateTime<Utc>>,
}

/// Newly arrived INBOX messages since the last poll.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InboxFetchResult {
    pub uid_validity: u32,
    pub max_uid: u32,
    pub messages: Vec<MessageSummary>,
}

/// One email address synced from CardDAV (Apple Contacts).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Contact {
    pub email: String,
    pub display_name: String,
}

/// Filters IMAP search.
#[derive(Debug, Clone, Default)]
pub struct SearchQuery {
    /// Defaults to "INBOX".
    pub mailbox: String,
    pub from: String,
    pub subject: String,
    pub text: String,
    pub unseen: bool,
    /// Defaults to 25, max 100.
    pub limit: i32,
}

/// Decrypted connection parameters for one account.
#[derive(Clone, Default)]
pub struct AccountCredentials {
    pub email: String,
    pub password: String,
    /// "password" (default) or "oauth2".
    pub auth_mode: String,
    pub imap_host: String,
    pub imap_port: i32,
    pub smtp_host: String,
    pub smtp_port: i32,
    pub carddav_url: String,
}

impl std::fmt::Debug for AccountCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountCredentials")
            .field("email", &self.email)
            .field("password", &"<redacted>")
            .field("auth_mode", &self.auth_mode)
            .field("imap_host", &self.imap_host)
            .field("imap_port", &self.imap_port)
            .field("smtp_host", &self.smtp_host)
            .field("smtp_port", &self.smtp_port)
            .field("carddav_url", &self.carddav_url)
            .finish()
    }
}

/// Abstracts IMAP operations so `Service` is testable without a live server
/// (Go `mail.Client`). Methods take `&self`; implementations hold their
/// connection behind interior mutability.
pub trait Client: Send + Sync {
    fn close(&self) -> BoxFuture<'_, ()>;
    fn test_connection(&self) -> BoxFuture<'_, Result<()>>;
    fn list_mailboxes(&self) -> BoxFuture<'_, Result<Vec<Mailbox>>>;
    fn create_mailbox<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>>;
    fn rename_mailbox<'a>(
        &'a self,
        old_name: &'a str,
        new_name: &'a str,
    ) -> BoxFuture<'a, Result<()>>;
    fn search<'a>(&'a self, q: &'a SearchQuery) -> BoxFuture<'a, Result<Vec<MessageSummary>>>;
    fn fetch_new_inbox(
        &self,
        last_uid_validity: u32,
        last_seen_uid: u32,
        limit: i32,
    ) -> BoxFuture<'_, Result<InboxFetchResult>>;
    fn move_by_uid<'a>(
        &'a self,
        source_folder: &'a str,
        uids: &'a [u32],
        target_folder: &'a str,
    ) -> BoxFuture<'a, Result<()>>;
    fn move_by_message_id<'a>(
        &'a self,
        source_folder: &'a str,
        message_id: &'a str,
        target_folder: &'a str,
    ) -> BoxFuture<'a, Result<bool>>;
    fn fetch_message<'a>(&'a self, folder: &'a str, uid: u32) -> BoxFuture<'a, Result<Vec<u8>>>;
    fn append_draft<'a>(&'a self, folder: &'a str, raw: &'a [u8]) -> BoxFuture<'a, Result<u32>>;
    /// Go's optional `SyncClient` type assertion: `Some` when the client can
    /// also sync whole folders and set flags.
    fn as_sync(&self) -> Option<&dyn SyncClient> {
        None
    }
}

/// Optional extension of [`Client`] for full folder syncing and flag updates.
pub trait SyncClient: Send + Sync {
    fn fetch_folder_messages<'a>(
        &'a self,
        folder: &'a str,
        limit: i32,
    ) -> BoxFuture<'a, Result<Vec<MessageSummary>>>;
    fn set_message_flags<'a>(
        &'a self,
        folder: &'a str,
        uid: u32,
        seen: Option<bool>,
        flagged: Option<bool>,
    ) -> BoxFuture<'a, Result<()>>;
}

/// Opens authenticated IMAP connections (Go `Service.NewIMAP`).
pub trait ImapDialer: Send + Sync {
    fn dial<'a>(&'a self, creds: &'a AccountCredentials) -> BoxFuture<'a, Result<Arc<dyn Client>>>;
}

/// Abstracts CardDAV contact syncing.
pub trait ContactsFetcher: Send + Sync {
    fn fetch_contacts<'a>(
        &'a self,
        creds: &'a AccountCredentials,
    ) -> BoxFuture<'a, Result<Vec<Contact>>>;
}

/// Lowercases and trims an email address.
pub fn normalize_email(raw: &str) -> String {
    raw.trim().to_lowercase()
}

/// Extracts the lowercased domain after '@', or "".
pub fn email_domain(addr: &str) -> String {
    let addr = normalize_email(addr);
    match addr.rfind('@') {
        Some(at) if at + 1 < addr.len() => addr[at + 1..].to_string(),
        _ => String::new(),
    }
}

/// Collapses whitespace and truncates a plain-text body preview to
/// `max_runes` characters (`<= 0` means [`MAX_SNIPPET_RUNES`]).
pub fn sanitize_snippet(s: &str, max_runes: usize) -> String {
    let joined = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let max = if max_runes == 0 {
        MAX_SNIPPET_RUNES
    } else {
        max_runes
    };
    if joined.chars().count() > max {
        joined.chars().take(max).collect()
    } else {
        joined
    }
}

/// Trims, deduplicates, and removes INBOX from allowed folder lists.
pub fn clean_folders(input: &[String], fallback: &str) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::with_capacity(input.len() + 1);
    let mut add = |f: &str| {
        let f = f.trim();
        if f.is_empty() || f.eq_ignore_ascii_case("INBOX") {
            return;
        }
        if seen.insert(f.to_lowercase()) {
            out.push(f.to_string());
        }
    };
    for f in input {
        add(f);
    }
    add(fallback);
    if out.is_empty() {
        out.push(DEFAULT_FOLDER.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(normalize_email("  A@B.Com "), "a@b.com");
        assert_eq!(email_domain("Bob@Example.COM"), "example.com");
        assert_eq!(email_domain("bob@"), "");
        assert_eq!(email_domain("nobody"), "");
        assert_eq!(sanitize_snippet("a \n b\t c", 0), "a b c");
        assert_eq!(sanitize_snippet("héllo wörld", 5), "héllo");
        let got = clean_folders(
            &["inbox".into(), " Receipts ".into(), "receipts".into()],
            "Low Priority",
        );
        assert_eq!(got, vec!["Receipts", "Low Priority"]);
        assert_eq!(clean_folders(&[], "INBOX"), vec![DEFAULT_FOLDER]);
    }
}
