//! Outbound SMTP config, thread reading, attachments, and human-gated email
//! drafts. Ported from `server/internal/mail/compose.go`.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::MailDraft;

use super::mime::{AttachmentPart, ParsedMessage, ThreadMessage, ThreadView, parse_message};
use super::service::Service;
use super::smtp::{
    DEFAULT_SMTP_PORT, DraftMessage, build_rfc822, default_smtp_for_imap, validate_address,
};
use super::types::{Result, SearchQuery};

pub const DRAFT_STATUS_PENDING_APPROVAL: &str = "pending_approval";
pub const DRAFT_STATUS_SAVED_TO_IMAP: &str = "saved_to_imap";
pub const DRAFT_STATUS_SENT: &str = "sent";
pub const DRAFT_STATUS_REJECTED: &str = "rejected";

const MAX_THREAD_MESSAGES: usize = 20;

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Stored and effective outbound SMTP settings for a user's account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmtpConfig {
    pub smtp_host: String,
    pub smtp_port: i32,
    pub effective_host: String,
    pub effective_port: i32,
}

/// A human-gated outbound email draft or reply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub session_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub persona_id: Option<Uuid>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body_text: String,
    pub in_reply_to: String,
    pub references_hdr: String,
    pub thread_folder: String,
    pub thread_uid: u32,
    pub status: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub imap_draft_uid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sent_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Editable fields when creating, proposing, or updating a draft.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DraftInput {
    pub session_id: Option<Uuid>,
    pub persona_id: Option<Uuid>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body_text: String,
    pub in_reply_to: String,
    pub references_hdr: String,
    pub thread_folder: String,
    pub thread_uid: u32,
    pub reason: String,
}

/// Go `resolveSMTP`: effective host/port with IMAP-derived defaults.
pub fn resolve_smtp(imap_host: &str, smtp_host: &str, smtp_port: i32) -> (String, i32) {
    let (def_host, def_port) = default_smtp_for_imap(imap_host);
    let mut host = smtp_host.trim().to_string();
    let mut port = smtp_port;
    if host.is_empty() {
        host = def_host;
        if port <= 0 {
            port = def_port;
        }
    }
    if port <= 0 {
        port = DEFAULT_SMTP_PORT;
    }
    (host, port)
}

fn sanitize_header_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
        .replace('\0', "")
        .trim()
        .to_string()
}

fn normalize_msg_id(id: &str) -> String {
    let id = id.trim();
    let id = id.strip_prefix('<').unwrap_or(id);
    let id = id.strip_suffix('>').unwrap_or(id);
    id.trim().to_lowercase()
}

/// Go `normalizeSubject` in compose.go (re:/fwd:/fw: only, case preserved).
fn normalize_subject(subj: &str) -> String {
    let mut s = subj.trim().to_string();
    loop {
        let lower = s.to_lowercase();
        let mut trimmed = s.clone();
        for prefix in ["re:", "fwd:", "fw:"] {
            if lower.starts_with(prefix) {
                trimmed = s[prefix.len()..].trim().to_string();
                break;
            }
        }
        if trimmed == s {
            break;
        }
        s = trimmed;
    }
    s.trim().to_string()
}

fn to_thread_message(folder: &str, uid: u32, p: &ParsedMessage) -> ThreadMessage {
    ThreadMessage {
        uid,
        folder: folder.to_string(),
        from: p.from.clone(),
        to: p.to.clone(),
        cc: p.cc.clone(),
        subject: p.subject.clone(),
        date: p.date,
        message_id: p.message_id.clone(),
        in_reply_to: p.in_reply_to.clone(),
        references: p.references.clone(),
        text_body: p.text_body.clone(),
        html_body: p.html_body.clone(),
        // Raw attachment bytes are stripped from thread views.
        attachments: p
            .attachments
            .iter()
            .map(|a| AttachmentPart {
                part_id: a.part_id.clone(),
                filename: a.filename.clone(),
                content_type: a.content_type.clone(),
                size: a.size,
                data: Vec::new(),
            })
            .collect(),
    }
}

fn belongs_to_thread(m: &ParsedMessage, thread_ids: &HashSet<String>, norm_subj: &str) -> bool {
    for id in std::iter::once(&m.message_id)
        .chain(std::iter::once(&m.in_reply_to))
        .chain(m.references.iter())
    {
        let id = normalize_msg_id(id);
        if !id.is_empty() && thread_ids.contains(&id) {
            return true;
        }
    }
    !norm_subj.is_empty() && normalize_subject(&m.subject).eq_ignore_ascii_case(norm_subj)
}

fn clean_address_slice(input: &[String]) -> std::result::Result<Vec<String>, String> {
    let mut out = Vec::with_capacity(input.len());
    for raw in input {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        validate_address(raw)?;
        out.push(raw.to_string());
    }
    Ok(out)
}

fn decode_strings(v: &serde_json::Value) -> Vec<String> {
    serde_json::from_value::<Vec<String>>(v.clone()).unwrap_or_default()
}

impl From<MailDraft> for Draft {
    fn from(d: MailDraft) -> Self {
        Self {
            id: d.id,
            workspace_id: d.workspace_id,
            user_id: d.user_id,
            session_id: d.session_id,
            persona_id: d.persona_id,
            to: decode_strings(&d.to_addrs),
            cc: decode_strings(&d.cc_addrs),
            bcc: decode_strings(&d.bcc_addrs),
            subject: d.subject,
            body_text: d.body_text,
            in_reply_to: d.in_reply_to,
            references_hdr: d.references_hdr,
            thread_folder: d.thread_folder,
            thread_uid: u32::try_from(d.thread_uid).unwrap_or(0),
            status: d.status,
            reason: d.reason,
            imap_draft_uid: d
                .imap_draft_uid
                .and_then(|u| u32::try_from(u).ok())
                .filter(|u| *u > 0),
            sent_at: d.sent_at,
            created_at: d.created_at,
            updated_at: d.updated_at,
        }
    }
}

const DRAFT_SELECT_COLS: &str = "
    id, workspace_id, user_id, session_id, persona_id,
    to_addrs, cc_addrs, bcc_addrs,
    subject, body_text, in_reply_to, references_hdr,
    thread_folder, thread_uid,
    status, reason, imap_draft_uid, sent_at,
    created_at, updated_at, account_id";

impl Service {
    /// Stored and effective SMTP settings for the user's mail account.
    pub async fn get_smtp_config(&self, ws: Uuid, user: Uuid) -> Result<SmtpConfig> {
        let row: Option<(String, String, i32)> = sqlx::query_as(
            "SELECT imap_host, smtp_host, smtp_port FROM mail_accounts WHERE workspace_id = $1 AND user_id = $2",
        )
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let (imap_host, smtp_host, smtp_port) = row.ok_or_else(AppError::not_found)?;
        let (eff_host, eff_port) = resolve_smtp(&imap_host, &smtp_host, smtp_port);
        Ok(SmtpConfig {
            smtp_host,
            smtp_port,
            effective_host: eff_host,
            effective_port: eff_port,
        })
    }

    /// Updates `smtp_host` and `smtp_port` on the user's mail account.
    pub async fn update_smtp_config(
        &self,
        ws: Uuid,
        user: Uuid,
        smtp_host: &str,
        smtp_port: i32,
    ) -> Result<SmtpConfig> {
        let smtp_host = smtp_host.trim().to_string();
        if smtp_host.len() > 255 || smtp_host.contains([' ', '\t', '\r', '\n']) {
            return Err(AppError::invalid("smtp_host", "invalid SMTP hostname"));
        }
        let smtp_port = if smtp_port == 0 {
            DEFAULT_SMTP_PORT
        } else {
            smtp_port
        };
        if !(1..=65535).contains(&smtp_port) {
            return Err(AppError::invalid(
                "smtp_port",
                "must be between 1 and 65535",
            ));
        }
        let imap_host: Option<String> = sqlx::query_scalar(
            "UPDATE mail_accounts
             SET smtp_host = $1, smtp_port = $2, updated_at = now()
             WHERE workspace_id = $3 AND user_id = $4
             RETURNING imap_host",
        )
        .bind(&smtp_host)
        .bind(smtp_port)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let imap_host = imap_host.ok_or_else(AppError::not_found)?;
        let (eff_host, eff_port) = resolve_smtp(&imap_host, &smtp_host, smtp_port);
        Ok(SmtpConfig {
            smtp_host,
            smtp_port,
            effective_host: eff_host,
            effective_port: eff_port,
        })
    }

    /// Fetches the target message by folder/UID, parses its MIME content and
    /// attachments, and gathers up to 20 related thread messages from the same
    /// folder using Message-ID / In-Reply-To / References or normalized
    /// Subject. Raw attachment bytes are stripped from the returned view.
    pub async fn read_thread(
        &self,
        ws: Uuid,
        user: Uuid,
        folder: &str,
        uid: u32,
    ) -> Result<ThreadView> {
        let folder = match folder.trim() {
            "" => "INBOX".to_string(),
            f => f.to_string(),
        };
        if uid == 0 {
            return Err(AppError::invalid("uid", "must be a positive message UID"));
        }
        let (_, creds) = self.require_enabled_account(ws, user).await?;
        let ic = self.dial_imap(&creds).await?;
        let res = async {
            let raw = ic.fetch_message(&folder, uid).await?;
            let target = parse_message(&raw)?;

            let mut messages = vec![to_thread_message(&folder, uid, &target)];
            let mut thread_ids: HashSet<String> = HashSet::new();
            let add_ids = |ids: &mut HashSet<String>, m: &ParsedMessage| {
                for id in std::iter::once(&m.message_id)
                    .chain(std::iter::once(&m.in_reply_to))
                    .chain(m.references.iter())
                {
                    let id = normalize_msg_id(id);
                    if !id.is_empty() {
                        ids.insert(id);
                    }
                }
            };
            add_ids(&mut thread_ids, &target);

            let norm_subj = normalize_subject(&target.subject);
            if !norm_subj.is_empty()
                && let Ok(candidates) = ic
                    .search(&SearchQuery {
                        mailbox: folder.clone(),
                        subject: norm_subj.clone(),
                        limit: (MAX_THREAD_MESSAGES * 2) as i32,
                        ..Default::default()
                    })
                    .await
            {
                let mut seen_uids: HashSet<u32> = HashSet::from([uid]);
                for cand in candidates {
                    if messages.len() >= MAX_THREAD_MESSAGES {
                        break;
                    }
                    if cand.uid == 0 || !seen_uids.insert(cand.uid) {
                        continue;
                    }
                    let Ok(cand_raw) = ic.fetch_message(&folder, cand.uid).await else {
                        continue;
                    };
                    let Ok(parsed) = parse_message(&cand_raw) else {
                        continue;
                    };
                    if !belongs_to_thread(&parsed, &thread_ids, &norm_subj) {
                        continue;
                    }
                    add_ids(&mut thread_ids, &parsed);
                    messages.push(to_thread_message(&folder, cand.uid, &parsed));
                }
            }

            messages.sort_by(|a, b| match (a.date, b.date) {
                (Some(da), Some(db)) if da != db => da.cmp(&db),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                _ => a.uid.cmp(&b.uid),
            });

            Ok::<ThreadView, AppError>(ThreadView {
                folder: folder.clone(),
                target_uid: uid,
                subject: target.subject.clone(),
                messages,
            })
        }
        .await;
        ic.close().await;
        res
    }

    /// Fetches a message and returns the exact decoded attachment part
    /// (including raw bytes) matching `part_id`.
    pub async fn get_attachment(
        &self,
        ws: Uuid,
        user: Uuid,
        folder: &str,
        uid: u32,
        part_id: &str,
    ) -> Result<AttachmentPart> {
        let folder = match folder.trim() {
            "" => "INBOX".to_string(),
            f => f.to_string(),
        };
        let part_id = part_id.trim();
        if uid == 0 || part_id.is_empty() {
            return Err(AppError::invalid(
                "part",
                "message UID and attachment part ID are required",
            ));
        }
        let (_, creds) = self.require_enabled_account(ws, user).await?;
        let ic = self.dial_imap(&creds).await?;
        let res = async {
            let raw = ic.fetch_message(&folder, uid).await?;
            let parsed = parse_message(&raw)?;
            parsed
                .attachments
                .into_iter()
                .find(|a| a.part_id == part_id)
                .ok_or_else(AppError::not_found)
        }
        .await;
        ic.close().await;
        res
    }

    /// Drafts for the user, optionally filtered by status.
    pub async fn list_drafts(
        &self,
        ws: Uuid,
        user: Uuid,
        status: &str,
        limit: i64,
    ) -> Result<Vec<Draft>> {
        let limit = if limit <= 0 { 50 } else { limit.min(200) };
        let status = status.trim();
        let rows = if status.is_empty() {
            sqlx::query_as::<_, MailDraft>(sqlx::AssertSqlSafe(format!(
                "SELECT {DRAFT_SELECT_COLS}
                 FROM mail_drafts
                 WHERE workspace_id = $1 AND user_id = $2
                 ORDER BY created_at DESC
                 LIMIT $3"
            )))
            .bind(ws)
            .bind(user)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
        } else {
            sqlx::query_as::<_, MailDraft>(sqlx::AssertSqlSafe(format!(
                "SELECT {DRAFT_SELECT_COLS}
                 FROM mail_drafts
                 WHERE workspace_id = $1 AND user_id = $2 AND status = $3
                 ORDER BY created_at DESC
                 LIMIT $4"
            )))
            .bind(ws)
            .bind(user)
            .bind(status)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
        }
        .map_err(db)?;
        Ok(rows.into_iter().map(Draft::from).collect())
    }

    /// A single draft owned by the user.
    pub async fn get_draft(&self, ws: Uuid, user: Uuid, draft_id: Uuid) -> Result<Draft> {
        sqlx::query_as::<_, MailDraft>(sqlx::AssertSqlSafe(format!(
            "SELECT {DRAFT_SELECT_COLS}
             FROM mail_drafts
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
        )))
        .bind(draft_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?
        .map(Draft::from)
        .ok_or_else(AppError::not_found)
    }

    /// Creates a new pending_approval draft. It NEVER sends email directly or
    /// touches SMTP/IMAP.
    pub async fn propose_draft(&self, ws: Uuid, user: Uuid, input: DraftInput) -> Result<Draft> {
        self.create_draft(ws, user, input).await
    }

    /// Creates a new pending_approval outbound email draft.
    pub async fn create_draft(&self, ws: Uuid, user: Uuid, input: DraftInput) -> Result<Draft> {
        let (to, cc, bcc) = clean_recipients(&input)?;
        let row = sqlx::query_as::<_, MailDraft>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO mail_drafts (
                workspace_id, user_id, session_id, persona_id,
                to_addrs, cc_addrs, bcc_addrs,
                subject, body_text, in_reply_to, references_hdr,
                thread_folder, thread_uid, status, reason
            ) VALUES (
                $1, $2, $3, $4,
                $5, $6, $7,
                $8, $9, $10, $11,
                $12, $13, 'pending_approval', $14
            ) RETURNING {DRAFT_SELECT_COLS}"
        )))
        .bind(ws)
        .bind(user)
        .bind(input.session_id)
        .bind(input.persona_id)
        .bind(serde_json::json!(to))
        .bind(serde_json::json!(cc))
        .bind(serde_json::json!(bcc))
        .bind(sanitize_header_line(&input.subject))
        .bind(&input.body_text)
        .bind(sanitize_header_line(&input.in_reply_to))
        .bind(sanitize_header_line(&input.references_hdr))
        .bind(input.thread_folder.trim())
        .bind(i64::from(input.thread_uid))
        .bind(input.reason.trim())
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        Ok(row.into())
    }

    /// Edits a draft while it is still pending_approval.
    pub async fn update_draft(
        &self,
        ws: Uuid,
        user: Uuid,
        draft_id: Uuid,
        input: DraftInput,
    ) -> Result<Draft> {
        let existing = self.get_draft(ws, user, draft_id).await?;
        if existing.status != DRAFT_STATUS_PENDING_APPROVAL {
            return Err(AppError::conflict(
                "only pending_approval drafts can be edited",
            ));
        }
        let (to, cc, bcc) = clean_recipients(&input)?;
        let row = sqlx::query_as::<_, MailDraft>(sqlx::AssertSqlSafe(format!(
            "UPDATE mail_drafts
             SET to_addrs = $1, cc_addrs = $2, bcc_addrs = $3,
                 subject = $4, body_text = $5,
                 in_reply_to = $6, references_hdr = $7,
                 reason = $8, updated_at = now()
             WHERE id = $9 AND workspace_id = $10 AND user_id = $11 AND status = 'pending_approval'
             RETURNING {DRAFT_SELECT_COLS}"
        )))
        .bind(serde_json::json!(to))
        .bind(serde_json::json!(cc))
        .bind(serde_json::json!(bcc))
        .bind(sanitize_header_line(&input.subject))
        .bind(&input.body_text)
        .bind(sanitize_header_line(&input.in_reply_to))
        .bind(sanitize_header_line(&input.references_hdr))
        .bind(input.reason.trim())
        .bind(draft_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        row.map(Draft::from)
            .ok_or_else(|| AppError::conflict("draft is no longer pending approval"))
    }

    /// Deletes a draft owned by the user.
    pub async fn delete_draft(&self, ws: Uuid, user: Uuid, draft_id: Uuid) -> Result<()> {
        let res = sqlx::query(
            "DELETE FROM mail_drafts WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(draft_id)
        .bind(ws)
        .bind(user)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        if res.rows_affected() == 0 {
            return Err(AppError::not_found());
        }
        Ok(())
    }

    /// Marks a pending_approval draft as rejected so it can never be sent.
    pub async fn reject_draft(
        &self,
        ws: Uuid,
        user: Uuid,
        draft_id: Uuid,
        reason: &str,
    ) -> Result<Draft> {
        let existing = self.get_draft(ws, user, draft_id).await?;
        if existing.status == DRAFT_STATUS_REJECTED {
            return Ok(existing);
        }
        if existing.status != DRAFT_STATUS_PENDING_APPROVAL {
            return Err(AppError::conflict(
                "only pending_approval drafts can be rejected",
            ));
        }
        let reason = match reason.trim() {
            "" => existing.reason.clone(),
            r => r.to_string(),
        };
        let row = sqlx::query_as::<_, MailDraft>(sqlx::AssertSqlSafe(format!(
            "UPDATE mail_drafts
             SET status = 'rejected', reason = $1, updated_at = now()
             WHERE id = $2 AND workspace_id = $3 AND user_id = $4 AND status = 'pending_approval'
             RETURNING {DRAFT_SELECT_COLS}"
        )))
        .bind(reason)
        .bind(draft_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        row.map(Draft::from)
            .ok_or_else(|| AppError::conflict("draft is no longer pending approval"))
    }

    /// Executes a human-approved draft: `imap_draft` appends the RFC 822
    /// message to the Drafts mailbox (status `saved_to_imap`); `send`
    /// submits it via SMTP (status `sent`).
    pub async fn approve_draft(
        &self,
        ws: Uuid,
        user: Uuid,
        draft_id: Uuid,
        mode: &str,
    ) -> Result<Draft> {
        let mode = mode.trim().to_lowercase();
        if mode != "imap_draft" && mode != "send" {
            return Err(AppError::invalid("mode", "must be imap_draft or send"));
        }
        let draft = self.get_draft(ws, user, draft_id).await?;
        if draft.status != DRAFT_STATUS_PENDING_APPROVAL {
            return Err(AppError::conflict(format!(
                "draft cannot be approved from status \"{}\"",
                draft.status
            )));
        }

        let (acct, mut creds) = self.require_enabled_account(ws, user).await?;
        // SMTP config from mail_accounts (defaults derived from the IMAP host).
        if let Ok(cfg) = self.get_smtp_config(ws, user).await {
            creds.smtp_host = cfg.effective_host;
            creds.smtp_port = cfg.effective_port;
        }

        let raw = build_rfc822(
            &acct.email,
            &DraftMessage {
                to: draft.to.clone(),
                cc: draft.cc.clone(),
                bcc: draft.bcc.clone(),
                subject: draft.subject.clone(),
                body_text: draft.body_text.clone(),
                in_reply_to: draft.in_reply_to.clone(),
                references: draft.references_hdr.clone(),
                ..Default::default()
            },
        )
        .map_err(|e| AppError::invalid("draft", e.to_string()))?;

        if mode == "imap_draft" {
            let ic = self.dial_imap(&creds).await?;
            let res = async {
                let mut drafts_folder = "Drafts".to_string();
                if let Ok(boxes) = ic.list_mailboxes().await {
                    match boxes.iter().find(|b| b.name.eq_ignore_ascii_case("Drafts")) {
                        Some(b) => drafts_folder = b.name.clone(),
                        None => {
                            let _ = ic.create_mailbox(&drafts_folder).await;
                        }
                    }
                }
                ic.append_draft(&drafts_folder, &raw).await
            }
            .await;
            ic.close().await;
            let uid = res?;
            let uid_ptr = if uid > 0 { Some(i64::from(uid)) } else { None };
            let row = sqlx::query_as::<_, MailDraft>(sqlx::AssertSqlSafe(format!(
                "UPDATE mail_drafts
                 SET status = 'saved_to_imap', imap_draft_uid = $1, updated_at = now()
                 WHERE id = $2 AND workspace_id = $3 AND user_id = $4 AND status = 'pending_approval'
                 RETURNING {DRAFT_SELECT_COLS}"
            )))
            .bind(uid_ptr)
            .bind(draft_id)
            .bind(ws)
            .bind(user)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
            return row.map(Draft::from).ok_or_else(AppError::not_found);
        }

        let recipients: Vec<String> = draft
            .to
            .iter()
            .chain(draft.cc.iter())
            .chain(draft.bcc.iter())
            .cloned()
            .collect();
        if recipients.is_empty() {
            return Err(AppError::invalid(
                "to",
                "at least one recipient is required to send",
            ));
        }
        self.sender()
            .send(&creds, &acct.email, &recipients, &raw)
            .await?;
        let row = sqlx::query_as::<_, MailDraft>(sqlx::AssertSqlSafe(format!(
            "UPDATE mail_drafts
             SET status = 'sent', sent_at = now(), updated_at = now()
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND status = 'pending_approval'
             RETURNING {DRAFT_SELECT_COLS}"
        )))
        .bind(draft_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        row.map(Draft::from).ok_or_else(AppError::not_found)
    }
}

type Recipients = (Vec<String>, Vec<String>, Vec<String>);

fn clean_recipients(input: &DraftInput) -> Result<Recipients> {
    let to = clean_address_slice(&input.to).map_err(|e| AppError::invalid("to", e))?;
    let cc = clean_address_slice(&input.cc).map_err(|e| AppError::invalid("cc", e))?;
    let bcc = clean_address_slice(&input.bcc).map_err(|e| AppError::invalid("bcc", e))?;
    Ok((to, cc, bcc))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smtp_resolution_and_thread_helpers() {
        assert_eq!(
            resolve_smtp("imap.gmail.com", "", 0),
            ("smtp.gmail.com".to_string(), 587)
        );
        assert_eq!(
            resolve_smtp("imap.gmail.com", "relay.example.com", 0),
            ("relay.example.com".to_string(), 587)
        );
        assert_eq!(normalize_msg_id(" <ABC@x> "), "abc@x");
        assert_eq!(normalize_subject("Re: Fwd: Hello"), "Hello");
        let ids: HashSet<String> = ["a@x".to_string()].into();
        let m = ParsedMessage {
            in_reply_to: "<A@x>".into(),
            subject: "other".into(),
            ..Default::default()
        };
        assert!(belongs_to_thread(&m, &ids, "zzz"));
        let m = ParsedMessage {
            subject: "RE: Topic".into(),
            ..Default::default()
        };
        assert!(belongs_to_thread(&m, &HashSet::new(), "topic"));
        assert!(!belongs_to_thread(&m, &HashSet::new(), "different"));
        assert!(clean_address_slice(&["a@b.com".into(), " ".into()]).is_ok());
        assert!(clean_address_slice(&["a@b.com\r\nBcc: x".into()]).is_err());
    }

    // Go TestReadThreadGetAttachmentAndGatedCompose.
    #[tokio::test]
    async fn read_thread_get_attachment_and_gated_compose() {
        use crate::mail::service::UpsertAccountInput;
        use crate::mail::testutil::setup_env;
        use crate::mail::types::MessageSummary;
        use base64::Engine as _;

        let Some(env) = setup_env(false).await else {
            return;
        };
        let (svc, ws, user, fi, fs) = (&env.svc, env.ws, env.user, &env.imap, &env.sender);
        svc.upsert_account(
            ws,
            user,
            UpsertAccountInput {
                enabled: true,
                dry_run: false,
                email: "liam@icloud.com".into(),
                password: "app-password".into(),
                ..Default::default()
            },
        )
        .await
        .expect("upsert account");

        let cfg = svc.get_smtp_config(ws, user).await.expect("smtp cfg");
        assert_eq!(cfg.effective_host, "smtp.mail.me.com");
        assert_eq!(cfg.effective_port, 587);
        let cfg = svc
            .update_smtp_config(ws, user, "smtp.custom.test", 465)
            .await
            .expect("update smtp");
        assert_eq!(cfg.effective_host, "smtp.custom.test");
        assert_eq!(cfg.effective_port, 465);

        let pdf = b"%PDF-1.4\nreceipt-data".to_vec();
        let msg1 = [
            "From: Alice <alice@example.com>",
            "To: liam@icloud.com",
            "Subject: Contract Review",
            "Date: Mon, 02 Mar 2026 10:00:00 +0000",
            "Message-ID: <thread-1@example.com>",
            "Content-Type: text/plain; charset=utf-8",
            "",
            "Initial contract draft.",
        ]
        .join("\r\n");
        let b64 = base64::engine::general_purpose::STANDARD.encode(&pdf);
        let msg2 = [
            "From: Bob <bob@example.com>",
            "To: liam@icloud.com",
            "Subject: Re: Contract Review",
            "Date: Mon, 02 Mar 2026 11:00:00 +0000",
            "Message-ID: <thread-2@example.com>",
            "In-Reply-To: <thread-1@example.com>",
            "References: <thread-1@example.com>",
            "MIME-Version: 1.0",
            "Content-Type: multipart/mixed; boundary=\"b1\"",
            "",
            "--b1",
            "Content-Type: text/plain; charset=utf-8",
            "",
            "Updated PDF attached.",
            "--b1",
            "Content-Type: application/pdf; name=\"contract.pdf\"",
            "Content-Disposition: attachment; filename=\"contract.pdf\"",
            "Content-Transfer-Encoding: base64",
            "",
            &b64,
            "--b1--",
            "",
        ]
        .join("\r\n");
        {
            let mut st = fi.st();
            st.raw_messages.insert("INBOX/10".into(), msg1.into_bytes());
            st.raw_messages.insert("INBOX/11".into(), msg2.into_bytes());
            st.search_res = vec![
                MessageSummary {
                    uid: 10,
                    subject: "Contract Review".into(),
                    message_id: "<thread-1@example.com>".into(),
                    ..Default::default()
                },
                MessageSummary {
                    uid: 11,
                    subject: "Re: Contract Review".into(),
                    message_id: "<thread-2@example.com>".into(),
                    ..Default::default()
                },
            ];
        }

        let thread = svc
            .read_thread(ws, user, "INBOX", 11)
            .await
            .expect("thread");
        assert_eq!(thread.messages.len(), 2);
        assert_eq!(thread.messages[0].uid, 10);
        assert_eq!(thread.messages[1].uid, 11);
        assert_eq!(thread.messages[1].attachments.len(), 1);
        let meta = &thread.messages[1].attachments[0];
        assert!(meta.data.is_empty(), "ThreadView must not retain raw bytes");

        let att = svc
            .get_attachment(ws, user, "INBOX", 11, &meta.part_id)
            .await
            .expect("attachment");
        assert_eq!(att.filename, "contract.pdf");
        assert_eq!(att.data, pdf);

        // 1. propose_draft never invokes SMTP or IMAP.
        let d1 = svc
            .propose_draft(
                ws,
                user,
                DraftInput {
                    to: vec!["alice@example.com".into()],
                    subject: "Re: Contract Review".into(),
                    body_text: "Looks good to me.".into(),
                    in_reply_to: "<thread-2@example.com>".into(),
                    references_hdr: "<thread-1@example.com> <thread-2@example.com>".into(),
                    thread_folder: "INBOX".into(),
                    thread_uid: 11,
                    reason: "Draft reply requested by user".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("propose");
        assert_eq!(d1.status, DRAFT_STATUS_PENDING_APPROVAL);
        assert!(fs.calls().is_empty() && fi.st().appended_drafts.is_empty());

        // 2. imap_draft appends to IMAP and never invokes SMTP.
        let saved = svc
            .approve_draft(ws, user, d1.id, "imap_draft")
            .await
            .expect("approve imap_draft");
        assert_eq!(saved.status, DRAFT_STATUS_SAVED_TO_IMAP);
        assert!(saved.imap_draft_uid.is_some_and(|u| u != 0));
        assert_eq!(fi.st().appended_drafts.len(), 1);
        assert!(fs.calls().is_empty());

        // 3. send invokes SMTP.
        let d2 = svc
            .propose_draft(
                ws,
                user,
                DraftInput {
                    to: vec!["bob@example.com".into()],
                    cc: vec!["alice@example.com".into()],
                    subject: "Final Sign-off".into(),
                    body_text: "Approved!".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("propose d2");
        let sent = svc
            .approve_draft(ws, user, d2.id, "send")
            .await
            .expect("approve send");
        assert_eq!(sent.status, DRAFT_STATUS_SENT);
        assert!(sent.sent_at.is_some());
        let calls = fs.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].creds.smtp_host, "smtp.custom.test");
        assert_eq!(calls[0].creds.smtp_port, 465);
        assert_eq!(calls[0].from, "liam@icloud.com");
        assert!(calls[0].recipients.iter().any(|r| r == "bob@example.com"));
        assert!(calls[0].recipients.iter().any(|r| r == "alice@example.com"));
        assert!(String::from_utf8_lossy(&calls[0].raw).contains("Approved!"));

        // 4. reject blocks a later send.
        let d3 = svc
            .propose_draft(
                ws,
                user,
                DraftInput {
                    to: vec!["stranger@example.com".into()],
                    subject: "Do not send".into(),
                    body_text: "Nope".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("propose d3");
        let rej = svc
            .reject_draft(ws, user, d3.id, "user declined")
            .await
            .expect("reject");
        assert_eq!(rej.status, DRAFT_STATUS_REJECTED);
        assert!(svc.approve_draft(ws, user, d3.id, "send").await.is_err());
        assert_eq!(fs.calls().len(), 1);
        env.db.close().await;
    }
}
