//! Waiting-For / Snooze radar: durable follow-up trackers, reply detection,
//! and thread-key helpers. Ported from `server/internal/mail/radar.go`.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::MailFollowup;

use super::service::Service;
use super::types::{MessageSummary, Result, internal, normalize_email};

pub const FOLLOWUP_KIND_WAITING_FOR: &str = "waiting_for";
pub const FOLLOWUP_KIND_SNOOZE: &str = "snooze";

pub const FOLLOWUP_STATUS_ACTIVE: &str = "active";
pub const FOLLOWUP_STATUS_DUE: &str = "due";
pub const FOLLOWUP_STATUS_REPLIED: &str = "replied";
pub const FOLLOWUP_STATUS_DISMISSED: &str = "dismissed";

/// A durable Waiting-For or Snooze Radar tracker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Followup {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub account_id: Option<Uuid>,
    pub kind: String,
    pub folder: String,
    pub imap_uid: u32,
    pub message_id: String,
    pub thread_key: String,
    pub subject: String,
    pub counterparty_email: String,
    pub counterparty_name: String,
    pub note: String,
    pub due_at: DateTime<Utc>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub calendar_event_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub resolved_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<MailFollowup> for Followup {
    fn from(f: MailFollowup) -> Self {
        Self {
            id: f.id,
            workspace_id: f.workspace_id,
            user_id: f.user_id,
            account_id: f.account_id,
            kind: f.kind,
            folder: f.folder,
            imap_uid: u32::try_from(f.imap_uid).unwrap_or(0),
            message_id: f.message_id,
            thread_key: f.thread_key,
            subject: f.subject,
            counterparty_email: f.counterparty_email,
            counterparty_name: f.counterparty_name,
            note: f.note,
            due_at: f.due_at,
            status: f.status,
            calendar_event_id: f.calendar_event_id,
            resolved_at: f.resolved_at,
            created_at: f.created_at,
            updated_at: f.updated_at,
        }
    }
}

/// Parameters for creating a Waiting-For or Snooze radar tracker.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateFollowupInput {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub account_id: Option<Uuid>,
    #[serde(default)]
    pub kind: String,
    /// `None` is Go's zero time (rejected).
    #[serde(default)]
    pub due_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub counterparty_email: String,
    #[serde(default)]
    pub counterparty_name: String,
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub imap_uid: u32,
    #[serde(default)]
    pub message_id: String,
    #[serde(default)]
    pub thread_key: String,
    #[serde(default)]
    pub note: String,
}

/// Partial updates for a follow-up tracker.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateFollowupInput {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub due_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub status: Option<String>,
}

/// Trims whitespace and surrounding angle brackets from an RFC 5322
/// Message-ID or In-Reply-To token for reliable comparison.
pub fn normalize_message_id(raw: &str) -> String {
    let mut s = raw.trim();
    // Some headers contain multiple tokens; take the first angle-bracketed one.
    if let Some(start) = s.find('<')
        && let Some(end) = s[start + 1..].find('>')
    {
        s = &s[start + 1..start + 1 + end];
    }
    s.trim()
        .trim_matches(|c| c == '<' || c == '>')
        .to_lowercase()
}

/// Strips repeated Re:/Fwd:/Fw: prefixes and collapses whitespace.
pub fn normalize_subject(subj: &str) -> String {
    let mut s = subj.trim().to_string();
    'outer: loop {
        let lower = s.to_lowercase();
        for pfx in ["re:", "fwd:", "fw:", "aw:", "sv:"] {
            if lower.starts_with(pfx) {
                // All prefixes are ASCII; lowercase preserves byte length for them.
                s = s[pfx.len()..].trim().to_string();
                continue 'outer;
            }
        }
        break;
    }
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Stable thread grouping key from subject, In-Reply-To or Message-ID.
pub fn compute_thread_key(subject: &str, message_id: &str, in_reply_to: &str) -> String {
    let norm = normalize_subject(subject);
    if !norm.is_empty() {
        return format!("subj:{norm}");
    }
    let id = normalize_message_id(in_reply_to);
    if !id.is_empty() {
        return format!("mid:{id}");
    }
    let id = normalize_message_id(message_id);
    if !id.is_empty() {
        return format!("mid:{id}");
    }
    String::new()
}

pub(crate) const FOLLOWUP_SELECT_COLS: &str = "\
    id, workspace_id, user_id, account_id, kind, folder, imap_uid, \
    message_id, thread_key, subject, counterparty_email, counterparty_name, \
    note, due_at, status, calendar_event_id, resolved_at, created_at, updated_at";

impl Service {
    /// Creates a Waiting-For or Snooze radar tracker. For "snooze" it also
    /// sets `snoozed_until` on any matching cached `mail_messages` row.
    pub async fn create_followup(
        &self,
        ws: Uuid,
        user: Uuid,
        input: CreateFollowupInput,
    ) -> Result<Followup> {
        let kind = input.kind.trim().to_lowercase();
        if kind != FOLLOWUP_KIND_WAITING_FOR && kind != FOLLOWUP_KIND_SNOOZE {
            return Err(AppError::invalid(
                "kind",
                "must be 'waiting_for' or 'snooze'",
            ));
        }
        let Some(due_at) = input.due_at else {
            return Err(AppError::invalid("due_at", "due_at timestamp is required"));
        };
        let mut folder = input.folder.trim().to_string();
        if folder.is_empty() {
            folder = "INBOX".to_string();
        }
        let subject = input.subject.trim().to_string();
        let msg_id = input.message_id.trim().to_string();
        let mut thread_key = input.thread_key.trim().to_string();
        if thread_key.is_empty() {
            thread_key = compute_thread_key(&subject, &msg_id, "");
        }
        let counterparty_email = normalize_email(&input.counterparty_email);
        let counterparty_name = input.counterparty_name.trim().to_string();
        let note = input.note.trim().to_string();

        // Verify account ownership if an account is specified.
        if let Some(account_id) = input.account_id {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM mail_accounts WHERE id = $1 AND workspace_id = $2 AND user_id = $3)",
            )
            .bind(account_id)
            .bind(ws)
            .bind(user)
            .fetch_one(&self.pool)
            .await
            .map_err(AppError::internal)?;
            if !exists {
                return Err(AppError::not_found());
            }
        }

        let status = if due_at > Utc::now() {
            FOLLOWUP_STATUS_ACTIVE
        } else {
            FOLLOWUP_STATUS_DUE
        };

        let sql = format!(
            "INSERT INTO mail_followups (
                workspace_id, user_id, account_id, kind, folder, imap_uid,
                message_id, thread_key, subject, counterparty_email, counterparty_name,
                note, due_at, status
            ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)
            RETURNING {FOLLOWUP_SELECT_COLS}"
        );
        let row = sqlx::query_as::<_, MailFollowup>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ws)
            .bind(user)
            .bind(input.account_id)
            .bind(&kind)
            .bind(&folder)
            .bind(i64::from(input.imap_uid))
            .bind(&msg_id)
            .bind(&thread_key)
            .bind(&subject)
            .bind(&counterparty_email)
            .bind(&counterparty_name)
            .bind(&note)
            .bind(due_at)
            .bind(status)
            .fetch_one(&self.pool)
            .await
            .map_err(AppError::internal)?;
        let f = Followup::from(row);

        if kind == FOLLOWUP_KIND_SNOOZE {
            self.apply_message_snooze(
                ws,
                user,
                f.account_id,
                &f.folder,
                f.imap_uid,
                &f.message_id,
                &f.thread_key,
                Some(f.due_at),
            )
            .await;
        }
        Ok(f)
    }

    /// Best-effort `snoozed_until` update on cached messages (errors ignored,
    /// as in Go).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn apply_message_snooze(
        &self,
        ws: Uuid,
        user: Uuid,
        account_id: Option<Uuid>,
        folder: &str,
        uid: u32,
        message_id: &str,
        thread_key: &str,
        until: Option<DateTime<Utc>>,
    ) {
        if uid > 0
            && let Some(account_id) = account_id
        {
            let _ = sqlx::query(
                "UPDATE mail_messages SET snoozed_until = $1
                 WHERE workspace_id = $2 AND user_id = $3 AND account_id = $4 AND folder = $5 AND imap_uid = $6",
            )
            .bind(until)
            .bind(ws)
            .bind(user)
            .bind(account_id)
            .bind(folder)
            .bind(i64::from(uid))
            .execute(&self.pool)
            .await;
            return;
        }
        if uid > 0 {
            let _ = sqlx::query(
                "UPDATE mail_messages SET snoozed_until = $1
                 WHERE workspace_id = $2 AND user_id = $3 AND folder = $4 AND imap_uid = $5",
            )
            .bind(until)
            .bind(ws)
            .bind(user)
            .bind(folder)
            .bind(i64::from(uid))
            .execute(&self.pool)
            .await;
            return;
        }
        if !message_id.is_empty() {
            let _ = sqlx::query(
                "UPDATE mail_messages SET snoozed_until = $1
                 WHERE workspace_id = $2 AND user_id = $3 AND message_id = $4",
            )
            .bind(until)
            .bind(ws)
            .bind(user)
            .bind(message_id)
            .execute(&self.pool)
            .await;
            return;
        }
        if !thread_key.is_empty() {
            let _ = sqlx::query(
                "UPDATE mail_messages SET snoozed_until = $1
                 WHERE workspace_id = $2 AND user_id = $3 AND thread_key = $4",
            )
            .bind(until)
            .bind(ws)
            .bind(user)
            .bind(thread_key)
            .execute(&self.pool)
            .await;
        }
    }

    /// Transitions any past-due active follow-ups to "due".
    pub async fn refresh_due_followups(&self, ws: Uuid, user: Uuid) -> Result<u64> {
        let res = sqlx::query(
            "UPDATE mail_followups
             SET status = 'due', updated_at = now()
             WHERE workspace_id = $1 AND user_id = $2 AND status = 'active' AND due_at <= now()",
        )
        .bind(ws)
        .bind(user)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;
        Ok(res.rows_affected())
    }

    /// Refreshes due states and returns follow-up trackers matching optional
    /// status and kind filters.
    pub async fn list_followups(
        &self,
        ws: Uuid,
        user: Uuid,
        status_filter: &str,
        kind_filter: &str,
        limit: i64,
    ) -> Result<Vec<Followup>> {
        self.refresh_due_followups(ws, user).await?;
        let limit = if limit <= 0 { 50 } else { limit.min(200) };
        let status_filter = status_filter.trim().to_lowercase();
        let kind_filter = kind_filter.trim().to_lowercase();

        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(format!(
            "SELECT {FOLLOWUP_SELECT_COLS} FROM mail_followups WHERE workspace_id = "
        ));
        qb.push_bind(ws).push(" AND user_id = ").push_bind(user);
        if !status_filter.is_empty() && status_filter != "all" {
            qb.push(" AND status = ").push_bind(status_filter);
        }
        if !kind_filter.is_empty() && kind_filter != "all" {
            qb.push(" AND kind = ").push_bind(kind_filter);
        }
        qb.push(" ORDER BY due_at ASC, created_at DESC LIMIT ")
            .push_bind(limit);
        let rows = qb
            .build_query_as::<MailFollowup>()
            .fetch_all(&self.pool)
            .await
            .map_err(AppError::internal)?;
        Ok(rows.into_iter().map(Followup::from).collect())
    }

    /// Reschedules `due_at`, edits the note, or transitions status.
    pub async fn update_followup(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        input: UpdateFollowupInput,
    ) -> Result<Followup> {
        let sql = format!(
            "SELECT {FOLLOWUP_SELECT_COLS} FROM mail_followups WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
        );
        let existing = sqlx::query_as::<_, MailFollowup>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(ws)
            .bind(user)
            .fetch_optional(&self.pool)
            .await
            .map_err(AppError::internal)?
            .map(Followup::from)
            .ok_or_else(AppError::not_found)?;

        let due_at = input.due_at.unwrap_or(existing.due_at);
        let note = match &input.note {
            Some(n) => n.trim().to_string(),
            None => existing.note.clone(),
        };
        let mut status = existing.status.clone();
        let mut resolved_at = existing.resolved_at;
        if let Some(st) = &input.status {
            let st = st.trim().to_lowercase();
            match st.as_str() {
                FOLLOWUP_STATUS_ACTIVE | FOLLOWUP_STATUS_DUE => {
                    status = st;
                    resolved_at = None;
                }
                FOLLOWUP_STATUS_REPLIED | FOLLOWUP_STATUS_DISMISSED => {
                    status = st;
                    resolved_at = Some(Utc::now());
                }
                _ => {
                    return Err(AppError::invalid(
                        "status",
                        "must be active, due, replied, or dismissed",
                    ));
                }
            }
        } else if input.due_at.is_some() && status == FOLLOWUP_STATUS_DUE && due_at > Utc::now() {
            // Rescheduling a due item into the future reactivates it.
            status = FOLLOWUP_STATUS_ACTIVE.to_string();
        }

        let sql = format!(
            "UPDATE mail_followups
             SET due_at = $1, note = $2, status = $3, resolved_at = $4, updated_at = now()
             WHERE id = $5 AND workspace_id = $6 AND user_id = $7
             RETURNING {FOLLOWUP_SELECT_COLS}"
        );
        let updated: Followup =
            sqlx::query_as::<_, MailFollowup>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(due_at)
                .bind(&note)
                .bind(&status)
                .bind(resolved_at)
                .bind(id)
                .bind(ws)
                .bind(user)
                .fetch_one(&self.pool)
                .await
                .map_err(AppError::internal)?
                .into();

        if updated.kind == FOLLOWUP_KIND_SNOOZE {
            if updated.status == FOLLOWUP_STATUS_DISMISSED
                || updated.status == FOLLOWUP_STATUS_REPLIED
            {
                self.apply_message_snooze(
                    ws,
                    user,
                    updated.account_id,
                    &updated.folder,
                    updated.imap_uid,
                    &updated.message_id,
                    &updated.thread_key,
                    None,
                )
                .await;
            } else if input.due_at.is_some() {
                self.apply_message_snooze(
                    ws,
                    user,
                    updated.account_id,
                    &updated.folder,
                    updated.imap_uid,
                    &updated.message_id,
                    &updated.thread_key,
                    Some(updated.due_at),
                )
                .await;
            }
        }
        Ok(updated)
    }

    /// Checks incoming messages against active/due waiting_for follow-ups and
    /// resolves matched ones as replied. Returns how many were resolved.
    pub async fn detect_replies_for_messages(
        &self,
        ws: Uuid,
        user: Uuid,
        account_id: Uuid,
        msgs: &[MessageSummary],
    ) -> Result<usize> {
        if msgs.is_empty() {
            return Ok(0);
        }

        // The account's own email, so outbound messages don't self-resolve.
        let mut own_email = String::new();
        if !account_id.is_nil() {
            let got: Option<String> = sqlx::query_scalar(
                "SELECT email FROM mail_accounts WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
            )
            .bind(account_id)
            .bind(ws)
            .bind(user)
            .fetch_optional(&self.pool)
            .await
            .unwrap_or(None);
            own_email = normalize_email(&got.unwrap_or_default());
        }

        let sql = format!(
            "SELECT {FOLLOWUP_SELECT_COLS}
             FROM mail_followups
             WHERE workspace_id = $1 AND user_id = $2
               AND kind = 'waiting_for'
               AND status IN ('active', 'due')"
        );
        let open: Vec<Followup> =
            sqlx::query_as::<_, MailFollowup>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(ws)
                .bind(user)
                .fetch_all(&self.pool)
                .await
                .map_err(AppError::internal)?
                .into_iter()
                .map(Followup::from)
                .collect();
        if open.is_empty() {
            return Ok(0);
        }

        let mut resolved: HashSet<Uuid> = HashSet::new();
        for m in msgs {
            let from_email = normalize_email(&m.from_email);
            if !own_email.is_empty() && from_email == own_email {
                continue;
            }
            let msg_id = normalize_message_id(&m.message_id);
            let in_reply_to = normalize_message_id(&m.in_reply_to);
            let norm_subj = normalize_subject(&m.subject);
            let msg_thread_key = compute_thread_key(&m.subject, &m.message_id, &m.in_reply_to);

            for f in &open {
                if resolved.contains(&f.id) {
                    continue;
                }
                let f_msg_id = normalize_message_id(&f.message_id);
                // Never let the tracked message itself resolve its own tracker.
                if !f_msg_id.is_empty() && !msg_id.is_empty() && f_msg_id == msg_id {
                    continue;
                }
                // 1. Direct In-Reply-To match on tracked Message-ID.
                let mut matched =
                    !f_msg_id.is_empty() && !in_reply_to.is_empty() && in_reply_to == f_msg_id;
                // 2. Thread key match (from counterparty, or anyone if unset).
                if !matched
                    && !f.thread_key.is_empty()
                    && !msg_thread_key.is_empty()
                    && f.thread_key == msg_thread_key
                    && (f.counterparty_email.is_empty()
                        || from_email == normalize_email(&f.counterparty_email))
                {
                    matched = true;
                }
                // 3. Normalized subject + counterparty email match.
                if !matched
                    && !f.counterparty_email.is_empty()
                    && from_email == normalize_email(&f.counterparty_email)
                {
                    let f_subj = normalize_subject(&f.subject);
                    if !f_subj.is_empty() && !norm_subj.is_empty() && f_subj == norm_subj {
                        matched = true;
                    }
                }
                if matched {
                    let res = sqlx::query(
                        "UPDATE mail_followups
                         SET status = 'replied', resolved_at = now(), updated_at = now()
                         WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND status IN ('active', 'due')",
                    )
                    .bind(f.id)
                    .bind(ws)
                    .bind(user)
                    .execute(&self.pool)
                    .await
                    .map_err(|e| internal(e.to_string()))?;
                    if res.rows_affected() > 0 {
                        resolved.insert(f.id);
                    }
                }
            }
        }
        Ok(resolved.len())
    }

    /// Refreshes due states and returns trackers that are currently due.
    pub async fn list_due_followups(
        &self,
        ws: Uuid,
        user: Uuid,
        limit: i64,
    ) -> Result<Vec<Followup>> {
        self.list_followups(ws, user, FOLLOWUP_STATUS_DUE, "", limit)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizers() {
        assert_eq!(normalize_message_id(" <ABC@x.com> "), "abc@x.com");
        assert_eq!(normalize_message_id("<a@b> <c@d>"), "a@b");
        assert_eq!(normalize_message_id("plain"), "plain");
        assert_eq!(
            normalize_subject("RE: Fwd:  Re: Hello   World"),
            "hello world"
        );
        assert_eq!(compute_thread_key("Re: Hi", "<m@x>", ""), "subj:hi");
        assert_eq!(compute_thread_key("", "<m@x>", "<r@x>"), "mid:r@x");
        assert_eq!(compute_thread_key("", "<m@x>", ""), "mid:m@x");
        assert_eq!(compute_thread_key("", "", ""), "");
    }
}
