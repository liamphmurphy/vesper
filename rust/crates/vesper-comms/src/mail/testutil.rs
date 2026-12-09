//! Shared fakes for the mail tests (Go `mail_test.go` / `client_test.go`
//! helpers): a recording IMAP client, SMTP sender and CardDAV fetcher plus
//! `setup_env`, which seeds a database and builds a `Service` around them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use base64::Engine;
use futures_util::future::BoxFuture;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;

use super::service::Service;
use super::smtp::Sender;
use super::types::{
    AccountCredentials, Client, Contact, ContactsFetcher, ImapDialer, InboxFetchResult, Mailbox,
    MessageSummary, Result, SearchQuery, SyncClient,
};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedCall {
    pub source: String,
    pub uids: Vec<u32>,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedMsgIdCall {
    pub source: String,
    pub message_id: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagUpdateCall {
    pub folder: String,
    pub uid: u32,
    pub seen: Option<bool>,
    pub flagged: Option<bool>,
}

#[derive(Default)]
pub struct FakeState {
    pub mailboxes: Vec<Mailbox>,
    pub fetched: InboxFetchResult,
    pub search_res: Vec<MessageSummary>,
    pub moved_uids: Vec<MovedCall>,
    pub moved_msg_id: Vec<MovedMsgIdCall>,
    pub created: Vec<String>,
    pub renamed: Vec<(String, String)>,
    /// Key: `folder/uid`.
    pub raw_messages: HashMap<String, Vec<u8>>,
    pub appended_drafts: Vec<(String, Vec<u8>)>,
    pub next_draft_uid: u32,
    pub folder_messages: HashMap<String, Vec<MessageSummary>>,
    pub flag_updates: Vec<FlagUpdateCall>,
}

/// Recording IMAP client. `sync` makes it also a [`SyncClient`] (Go
/// `syncFakeIMAP`).
#[derive(Default)]
pub struct FakeImap {
    pub state: Mutex<FakeState>,
    pub sync: bool,
}

impl FakeImap {
    pub fn st(&self) -> MutexGuard<'_, FakeState> {
        lock(&self.state)
    }
}

impl Client for FakeImap {
    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
    fn test_connection(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn list_mailboxes(&self) -> BoxFuture<'_, Result<Vec<Mailbox>>> {
        Box::pin(async move { Ok(self.st().mailboxes.clone()) })
    }
    fn create_mailbox<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let mut s = self.st();
            s.created.push(name.to_string());
            s.mailboxes.push(Mailbox {
                name: name.to_string(),
                ..Default::default()
            });
            Ok(())
        })
    }
    fn rename_mailbox<'a>(&'a self, old: &'a str, new: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.st().renamed.push((old.to_string(), new.to_string()));
            Ok(())
        })
    }
    fn search<'a>(&'a self, _q: &'a SearchQuery) -> BoxFuture<'a, Result<Vec<MessageSummary>>> {
        Box::pin(async move { Ok(self.st().search_res.clone()) })
    }
    fn fetch_new_inbox(
        &self,
        _v: u32,
        _s: u32,
        _l: i32,
    ) -> BoxFuture<'_, Result<InboxFetchResult>> {
        Box::pin(async move { Ok(self.st().fetched.clone()) })
    }
    fn move_by_uid<'a>(
        &'a self,
        source: &'a str,
        uids: &'a [u32],
        target: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.st().moved_uids.push(MovedCall {
                source: source.to_string(),
                uids: uids.to_vec(),
                target: target.to_string(),
            });
            Ok(())
        })
    }
    fn move_by_message_id<'a>(
        &'a self,
        source: &'a str,
        message_id: &'a str,
        target: &'a str,
    ) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            self.st().moved_msg_id.push(MovedMsgIdCall {
                source: source.to_string(),
                message_id: message_id.to_string(),
                target: target.to_string(),
            });
            Ok(true)
        })
    }
    fn fetch_message<'a>(&'a self, folder: &'a str, uid: u32) -> BoxFuture<'a, Result<Vec<u8>>> {
        Box::pin(async move {
            self.st()
                .raw_messages
                .get(&format!("{folder}/{uid}"))
                .cloned()
                .ok_or_else(AppError::not_found)
        })
    }
    fn append_draft<'a>(&'a self, folder: &'a str, raw: &'a [u8]) -> BoxFuture<'a, Result<u32>> {
        Box::pin(async move {
            let mut s = self.st();
            s.appended_drafts.push((folder.to_string(), raw.to_vec()));
            s.next_draft_uid += 1;
            Ok(s.next_draft_uid)
        })
    }
    fn as_sync(&self) -> Option<&dyn SyncClient> {
        if self.sync { Some(self) } else { None }
    }
}

impl SyncClient for FakeImap {
    fn fetch_folder_messages<'a>(
        &'a self,
        folder: &'a str,
        limit: i32,
    ) -> BoxFuture<'a, Result<Vec<MessageSummary>>> {
        Box::pin(async move {
            let mut msgs = self
                .st()
                .folder_messages
                .get(folder)
                .cloned()
                .unwrap_or_default();
            if limit > 0 && msgs.len() > limit as usize {
                msgs.truncate(limit as usize);
            }
            Ok(msgs)
        })
    }
    fn set_message_flags<'a>(
        &'a self,
        folder: &'a str,
        uid: u32,
        seen: Option<bool>,
        flagged: Option<bool>,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.st().flag_updates.push(FlagUpdateCall {
                folder: folder.to_string(),
                uid,
                seen,
                flagged,
            });
            Ok(())
        })
    }
}

pub struct FakeDialer(pub Arc<FakeImap>);

impl ImapDialer for FakeDialer {
    fn dial<'a>(&'a self, _c: &'a AccountCredentials) -> BoxFuture<'a, Result<Arc<dyn Client>>> {
        let c: Arc<dyn Client> = self.0.clone();
        Box::pin(async move { Ok(c) })
    }
}

#[derive(Debug, Clone)]
pub struct SentCall {
    pub creds: AccountCredentials,
    pub from: String,
    pub recipients: Vec<String>,
    pub raw: Vec<u8>,
}

#[derive(Default)]
pub struct FakeSender {
    pub calls: Mutex<Vec<SentCall>>,
}

impl FakeSender {
    pub fn calls(&self) -> Vec<SentCall> {
        lock(&self.calls).clone()
    }
}

impl Sender for FakeSender {
    fn send<'a>(
        &'a self,
        creds: &'a AccountCredentials,
        from: &'a str,
        recipients: &'a [String],
        raw: &'a [u8],
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            lock(&self.calls).push(SentCall {
                creds: creds.clone(),
                from: from.to_string(),
                recipients: recipients.to_vec(),
                raw: raw.to_vec(),
            });
            Ok(())
        })
    }
}

pub struct FakeCardDav {
    pub contacts: Vec<Contact>,
}

impl ContactsFetcher for FakeCardDav {
    fn fetch_contacts<'a>(
        &'a self,
        _c: &'a AccountCredentials,
    ) -> BoxFuture<'a, Result<Vec<Contact>>> {
        Box::pin(async move { Ok(self.contacts.clone()) })
    }
}

pub struct Env {
    pub db: vesper_db::testdb::TestDb,
    pub svc: Service,
    pub ws: Uuid,
    pub user: Uuid,
    pub imap: Arc<FakeImap>,
    pub sender: Arc<FakeSender>,
}

/// Go `setupTestEnv`; `None` when no test database is configured.
pub async fn setup_env(sync: bool) -> Option<Env> {
    let db = match vesper_db::testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("testdb: {e}"),
    };
    vesper_db::seed::run(&db.pool, &vesper_db::seed::Options::default(), |_| {
        Ok::<_, std::convert::Infallible>("$test-hash".to_owned())
    })
    .await
    .expect("seed");
    let u = vesper_db::identity::get_local_user(&db.pool)
        .await
        .expect("local user")
        .expect("user exists");
    let key = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
    let secret_box = SecretBox::new(&key).expect("box").expect("key set");
    let imap = Arc::new(FakeImap {
        state: Mutex::new(FakeState {
            mailboxes: vec![Mailbox {
                name: "INBOX".into(),
                ..Default::default()
            }],
            ..Default::default()
        }),
        sync,
    });
    let sender = Arc::new(FakeSender::default());
    let mut svc = Service::new(db.pool.clone(), Some(Arc::new(secret_box)));
    svc.new_imap = Some(Arc::new(FakeDialer(imap.clone())));
    svc.new_carddav = Some(Arc::new(FakeCardDav {
        contacts: vec![Contact {
            email: "mom@family.test".into(),
            display_name: "Mom".into(),
        }],
    }));
    svc.new_sender = Some(sender.clone());
    Some(Env {
        ws: u.workspace_id,
        user: u.id,
        db,
        svc,
        imap,
        sender,
    })
}

/// A zeroed `MailAccount` row for pure tests that never touch the database.
pub fn blank_account() -> vesper_db::models::MailAccount {
    let now = chrono::Utc::now();
    vesper_db::models::MailAccount {
        id: Uuid::nil(),
        workspace_id: Uuid::nil(),
        user_id: Uuid::nil(),
        enabled: false,
        dry_run: true,
        email: String::new(),
        imap_host: String::new(),
        imap_port: 0,
        carddav_url: String::new(),
        password_nonce: Vec::new(),
        password_ciphertext: Vec::new(),
        default_folder: String::new(),
        allowed_folders: Vec::new(),
        triage_policy: String::new(),
        pinned_model: String::new(),
        poll_interval_seconds: 0,
        inbox_uid_validity: 0,
        last_seen_uid: 0,
        last_synced_at: None,
        last_contacts_synced_at: None,
        last_error: String::new(),
        created_at: now,
        updated_at: now,
        smtp_host: String::new(),
        smtp_port: 0,
        display_name: String::new(),
        provider: String::new(),
        auth_mode: String::new(),
        is_primary: false,
        oauth_token_expires_at: None,
        signature_md: String::new(),
        last_inbox_sync_at: None,
    }
}
