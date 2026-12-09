//! Browser tab share lifecycle, ported from
//! `server/internal/browserext/shares.go`.

use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{BrowserShare, BrowserShareRead, ChatSession};

use super::policy::{
    BrowserExtError, MAX_SCREENSHOT_BYTES, MAX_TEXT_RUNES, MAX_TITLE_RUNES, check_url, clip,
    md_link, same_page,
};

/// Share stop reasons stored in `browser_shares.stop_reason`.
pub const STOP_BY_PERSON: &str = "stopped";
pub const STOP_TAB_CLOSED: &str = "tab_closed";
pub const STOP_LEFT_PAGE: &str = "left_page";
pub const STOP_NEVER_SHARE: &str = "never_share";
pub const STOP_REPLACED: &str = "replaced";

const STOP_REASONS: [&str; 4] = [
    STOP_BY_PERSON,
    STOP_TAB_CLOSED,
    STOP_LEFT_PAGE,
    STOP_NEVER_SHARE,
];

/// Conflict error returned when a share has already ended.
pub fn err_stopped() -> AppError {
    AppError::conflict("sharing this tab has stopped; share it again from the built-in browser")
}

/// Errors returned by [`Service`].
#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    #[error(transparent)]
    App(#[from] AppError),
    #[error(transparent)]
    Policy(#[from] BrowserExtError),
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
}

/// What the extension read from a tab. `screenshot` is JPEG bytes when present.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub url: String,
    pub title: String,
    pub text: String,
    pub screenshot: Option<Vec<u8>>,
    pub incognito: bool,
}

impl Snapshot {
    pub(crate) fn clean(mut self, mine: &[String]) -> Result<Self, ServiceError> {
        if self.incognito {
            return Err(ServiceError::Policy(BrowserExtError::NotShareable));
        }
        check_url(&self.url, mine)?;
        let collapsed: String = self.title.split_whitespace().collect::<Vec<_>>().join(" ");
        let (title, _) = clip(&collapsed, MAX_TITLE_RUNES);
        self.title = title;
        let (text, cut) = clip(&self.text, MAX_TEXT_RUNES);
        if cut {
            self.text = format!(
                "{text}\n\n[Vesper cut the page here: it was longer than {MAX_TEXT_RUNES} characters.]"
            );
        }
        if let Some(shot) = &self.screenshot {
            if shot.len() > MAX_SCREENSHOT_BYTES {
                return Err(ServiceError::App(AppError::invalid(
                    "screenshot",
                    format!("at most {MAX_SCREENSHOT_BYTES} bytes"),
                )));
            }
            if !shot.starts_with(&[0xFF, 0xD8, 0xFF]) {
                return Err(ServiceError::App(AppError::invalid(
                    "screenshot",
                    "must be a JPEG",
                )));
            }
        }
        Ok(self)
    }
}

/// Shares a tab with a chat the person owns.
#[derive(Debug, Clone)]
pub struct StartInput {
    pub chat_id: Uuid,
    pub tab_id: String,
    pub until: String,
    pub include_screenshot: bool,
    pub snapshot: Snapshot,
}

/// Runs the browser share & Co-Pilot lifecycle. Every method takes the acting
/// person's `user_id` and only touches their shares and chats.
#[derive(Debug, Clone)]
pub struct Service {
    pub pool: PgPool,
}

impl Service {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Returns the person's own never-share hosts (the built-in ones apply too).
    pub async fn never_share_list(&self, user_id: Uuid) -> Result<Vec<String>, ServiceError> {
        let hosts: Vec<String> = sqlx::query_scalar(
            "SELECT host FROM browser_never_share WHERE user_id = $1 ORDER BY host",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(hosts)
    }

    pub async fn add_never_share(&self, user_id: Uuid, host: &str) -> Result<(), ServiceError> {
        sqlx::query(
            "INSERT INTO browser_never_share (user_id, host) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(user_id)
        .bind(host)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn remove_never_share(&self, user_id: Uuid, host: &str) -> Result<u64, ServiceError> {
        let res = sqlx::query("DELETE FROM browser_never_share WHERE user_id = $1 AND host = $2")
            .bind(user_id)
            .bind(host)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    /// Shares a tab with a chat, ending whatever that tab or chat shared
    /// before, and tells the chat in a system message.
    pub async fn start(
        &self,
        ws: Uuid,
        user_id: Uuid,
        in_req: StartInput,
    ) -> Result<BrowserShare, ServiceError> {
        if in_req.until != "page" && in_req.until != "stop" {
            return Err(ServiceError::App(AppError::invalid(
                "until",
                "page or stop",
            )));
        }
        let tab_id = in_req.tab_id.trim().to_owned();
        if tab_id.is_empty() || tab_id.len() > 64 {
            return Err(ServiceError::App(AppError::invalid(
                "tab_id",
                "1 to 64 characters",
            )));
        }
        let mine = self.never_share_list(user_id).await?;
        let snap = in_req.snapshot.clean(&mine)?;

        let mut tx = self.pool.begin().await?;
        let chat: Option<ChatSession> =
            sqlx::query_as("SELECT * FROM chat_sessions WHERE id = $1 AND workspace_id = $2")
                .bind(in_req.chat_id)
                .bind(ws)
                .fetch_optional(&mut *tx)
                .await?;
        let Some(chat) = chat.filter(|c| c.created_by == user_id && !c.archived) else {
            return Err(ServiceError::App(AppError::invalid(
                "chat_id",
                "not one of your open chats",
            )));
        };

        cancel_pending_copilot_for_tab(
            &mut tx,
            user_id,
            &tab_id,
            "the shared browser tab was replaced",
        )
        .await?;
        cancel_pending_copilot_for_chat(&mut tx, chat.id, "the shared browser tab was replaced")
            .await?;
        stop_browser_shares_for_tab(&mut tx, user_id, &tab_id).await?;
        stop_browser_shares_for_chat(&mut tx, chat.id).await?;

        let share: BrowserShare = sqlx::query_as(
            r#"
            INSERT INTO browser_shares (
                workspace_id, user_id, chat_id, tab_id, start_url, until,
                include_screenshot, url, title, page_text, snapshot_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $5, $8, $9, now())
            RETURNING *
            "#,
        )
        .bind(ws)
        .bind(user_id)
        .bind(chat.id)
        .bind(&tab_id)
        .bind(&snap.url)
        .bind(&in_req.until)
        .bind(in_req.include_screenshot)
        .bind(&snap.title)
        .bind(&snap.text)
        .fetch_one(&mut *tx)
        .await?;

        if in_req.include_screenshot
            && let Some(shot) = &snap.screenshot
        {
            set_browser_share_screenshot(&mut tx, share.id, shot).await?;
        }
        append_system(&mut tx, chat.id, &started_note(&share)).await?;
        tx.commit().await?;
        Ok(share)
    }

    /// Stores a fresh snapshot of a shared tab.
    pub async fn update(
        &self,
        user_id: Uuid,
        share_id: Uuid,
        in_snap: Snapshot,
    ) -> Result<BrowserShare, ServiceError> {
        let share: BrowserShare =
            sqlx::query_as("SELECT * FROM browser_shares WHERE id = $1 AND user_id = $2")
                .bind(share_id)
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await?
                .ok_or_else(|| ServiceError::App(AppError::not_found()))?;
        if share.stopped_at.is_some() {
            return Err(ServiceError::App(err_stopped()));
        }
        let mine = self.never_share_list(user_id).await?;
        let snap = match in_snap.clean(&mine) {
            Ok(s) => s,
            Err(ServiceError::Policy(BrowserExtError::NotShareable)) => {
                self.stop(user_id, share_id, STOP_NEVER_SHARE).await?;
                return Err(ServiceError::App(err_stopped()));
            }
            Err(e) => return Err(e),
        };
        if share.until == "page" && !same_page(&share.start_url, &snap.url) {
            self.stop(user_id, share_id, STOP_LEFT_PAGE).await?;
            return Err(ServiceError::App(err_stopped()));
        }

        let mut tx = self.pool.begin().await?;
        let updated: Option<BrowserShare> = sqlx::query_as(
            r#"
            UPDATE browser_shares
            SET url = $3, title = $4, page_text = $5, snapshot_at = now()
            WHERE id = $1 AND user_id = $2 AND stopped_at IS NULL
            RETURNING *
            "#,
        )
        .bind(share_id)
        .bind(user_id)
        .bind(&snap.url)
        .bind(&snap.title)
        .bind(&snap.text)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(updated) = updated else {
            return Err(ServiceError::App(err_stopped()));
        };
        if updated.include_screenshot
            && let Some(shot) = &snap.screenshot
        {
            set_browser_share_screenshot(&mut tx, updated.id, shot).await?;
        } else {
            clear_browser_share_screenshot(&mut tx, updated.id).await?;
        }
        tx.commit().await?;
        Ok(updated)
    }

    /// Ends a share and tells its chat. Stopping one that already ended returns
    /// it unchanged.
    pub async fn stop(
        &self,
        user_id: Uuid,
        share_id: Uuid,
        reason: &str,
    ) -> Result<BrowserShare, ServiceError> {
        let reason = if reason.is_empty() {
            STOP_BY_PERSON
        } else {
            reason
        };
        if !STOP_REASONS.contains(&reason) {
            return Err(ServiceError::App(AppError::invalid(
                "reason",
                format!("one of {}", STOP_REASONS.join(", ")),
            )));
        }
        let mut tx = self.pool.begin().await?;
        let stopped: Option<BrowserShare> = sqlx::query_as(
            r#"
            UPDATE browser_shares
            SET stopped_at = now(), stop_reason = $3,
                copilot_enabled = false, copilot_paused = false, copilot_pause_reason = ''
            WHERE id = $1 AND user_id = $2 AND stopped_at IS NULL
            RETURNING *
            "#,
        )
        .bind(share_id)
        .bind(user_id)
        .bind(reason)
        .fetch_optional(&mut *tx)
        .await?;

        let share = match stopped {
            Some(sh) => {
                cancel_pending_copilot_for_share(&mut tx, sh.id, stopped_note(reason)).await?;
                clear_browser_share_screenshot(&mut tx, sh.id).await?;
                append_system(&mut tx, sh.chat_id, stopped_note(reason)).await?;
                sh
            }
            None => sqlx::query_as("SELECT * FROM browser_shares WHERE id = $1 AND user_id = $2")
                .bind(share_id)
                .bind(user_id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| ServiceError::App(AppError::not_found()))?,
        };
        tx.commit().await?;
        Ok(share)
    }

    /// `browser_snapshot`: the chat's shared tab as last sent, recorded in the
    /// share's read log. The screenshot is `None` unless the share includes one.
    pub async fn read(
        &self,
        user_id: Uuid,
        chat_id: Uuid,
        persona_id: Option<Uuid>,
    ) -> Result<(BrowserShare, Option<Vec<u8>>), ServiceError> {
        let share: Option<BrowserShare> = sqlx::query_as(
            "SELECT * FROM browser_shares WHERE chat_id = $1 AND user_id = $2 AND stopped_at IS NULL",
        )
        .bind(chat_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(share) = share else {
            return Err(ServiceError::App(AppError::conflict(
                "no browser tab is shared with this chat right now; the person shares one from Vesper's built-in browser",
            )));
        };
        let shot = if share.include_screenshot {
            sqlx::query_scalar::<_, Vec<u8>>(
                "SELECT jpeg FROM browser_share_screenshots WHERE share_id = $1",
            )
            .bind(share.id)
            .fetch_optional(&self.pool)
            .await?
        } else {
            None
        };
        let _read: BrowserShareRead = sqlx::query_as(
            r#"
            INSERT INTO browser_share_reads (share_id, chat_id, persona_id, url)
            VALUES ($1, $2, $3, $4)
            RETURNING *
            "#,
        )
        .bind(share.id)
        .bind(chat_id)
        .bind(persona_id)
        .bind(&share.url)
        .fetch_one(&self.pool)
        .await?;
        Ok((share, shot))
    }
}

pub(crate) fn started_note(sh: &BrowserShare) -> String {
    let title = if sh.title.is_empty() {
        &sh.url
    } else {
        &sh.title
    };
    let until = if sh.until == "page" {
        "until you leave that page"
    } else {
        "until you press Stop in the built-in browser or here"
    };
    format!(
        "You shared a browser tab with this chat: {}. It can be read with browser_snapshot {until}.",
        md_link(title, &sh.url)
    )
}

pub(crate) fn stopped_note(reason: &str) -> &'static str {
    match reason {
        STOP_TAB_CLOSED => "Stopped sharing the browser tab: it was closed.",
        STOP_LEFT_PAGE => "Stopped sharing the browser tab: it left the shared page.",
        STOP_NEVER_SHARE => {
            "Stopped sharing the browser tab: it went to a site that is never shared, or a private window."
        }
        _ => "Stopped sharing the browser tab.",
    }
}

pub(crate) async fn append_system(
    conn: &mut PgConnection,
    chat_id: Uuid,
    body: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        WITH next AS (
          SELECT COALESCE(MAX(m.seq), 0) + 1 AS seq FROM chat_messages m WHERE m.session_id = $1
        ), ins AS (
          INSERT INTO chat_messages (session_id, seq, role, body_md, context_refs, citations)
          SELECT $1, next.seq, 'system', $2, '[]'::jsonb, '[]'::jsonb
          FROM next RETURNING created_at
        )
        UPDATE chat_sessions
        SET last_message_at = (SELECT created_at FROM ins), updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(chat_id)
    .bind(body)
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn set_browser_share_screenshot(
    conn: &mut PgConnection,
    share_id: Uuid,
    jpeg: &[u8],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO browser_share_screenshots (share_id, jpeg) VALUES ($1, $2)
        ON CONFLICT (share_id) DO UPDATE SET jpeg = EXCLUDED.jpeg
        "#,
    )
    .bind(share_id)
    .bind(jpeg)
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn clear_browser_share_screenshot(
    conn: &mut PgConnection,
    share_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM browser_share_screenshots WHERE share_id = $1")
        .bind(share_id)
        .execute(conn)
        .await?;
    Ok(())
}

pub(crate) async fn stop_browser_shares_for_tab(
    conn: &mut PgConnection,
    user_id: Uuid,
    tab_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        UPDATE browser_shares
        SET stopped_at = now(), stop_reason = 'replaced',
            copilot_enabled = false, copilot_paused = false, copilot_pause_reason = ''
        WHERE user_id = $1 AND tab_id = $2 AND stopped_at IS NULL
        "#,
    )
    .bind(user_id)
    .bind(tab_id)
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn stop_browser_shares_for_chat(
    conn: &mut PgConnection,
    chat_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        UPDATE browser_shares
        SET stopped_at = now(), stop_reason = 'replaced',
            copilot_enabled = false, copilot_paused = false, copilot_pause_reason = ''
        WHERE chat_id = $1 AND stopped_at IS NULL
        "#,
    )
    .bind(chat_id)
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn cancel_pending_copilot_for_share(
    conn: &mut PgConnection,
    share_id: Uuid,
    error: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        UPDATE browser_copilot_commands
        SET status = 'canceled', error = $2, updated_at = now(), completed_at = now()
        WHERE share_id = $1 AND status IN ('pending', 'approved', 'awaiting_approval', 'running')
        "#,
    )
    .bind(share_id)
    .bind(error)
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn cancel_pending_copilot_for_tab(
    conn: &mut PgConnection,
    user_id: Uuid,
    tab_id: &str,
    error: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        UPDATE browser_copilot_commands c
        SET status = 'canceled', error = $3, updated_at = now(), completed_at = now()
        FROM browser_shares s
        WHERE c.share_id = s.id
          AND s.user_id = $1
          AND s.tab_id = $2
          AND s.stopped_at IS NULL
          AND c.status IN ('pending', 'approved', 'awaiting_approval', 'running')
        "#,
    )
    .bind(user_id)
    .bind(tab_id)
    .bind(error)
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn cancel_pending_copilot_for_chat(
    conn: &mut PgConnection,
    chat_id: Uuid,
    error: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        UPDATE browser_copilot_commands c
        SET status = 'canceled', error = $2, updated_at = now(), completed_at = now()
        FROM browser_shares s
        WHERE c.share_id = s.id
          AND s.chat_id = $1
          AND s.stopped_at IS NULL
          AND c.status IN ('pending', 'approved', 'awaiting_approval', 'running')
        "#,
    )
    .bind(chat_id)
    .bind(error)
    .execute(conn)
    .await?;
    Ok(())
}
