//! Co-Pilot Browser Mode classification and database operations, ported from
//! `server/internal/browserext/copilot.go`.

use std::net::IpAddr;
use std::sync::LazyLock;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{BrowserCopilotCommand, BrowserShare, ChatSession};

use super::policy::{
    BrowserExtError, MAX_SCREENSHOT_BYTES, MAX_TEXT_RUNES, MAX_TITLE_RUNES, check_url, clip,
    host_covered, md_link, normalize_host,
};
use super::shares::{
    STOP_NEVER_SHARE, Service, ServiceError, append_system, cancel_pending_copilot_for_chat,
    cancel_pending_copilot_for_share, cancel_pending_copilot_for_tab,
    clear_browser_share_screenshot, err_stopped, set_browser_share_screenshot,
    stop_browser_shares_for_chat, stop_browser_shares_for_tab, stopped_note,
};

/// High-impact Co-Pilot action gate reasons.
pub const GATE_FORM_SUBMIT: &str = "form_submit";
pub const GATE_EXTERNAL_NAVIGATION: &str = "external_navigation";
pub const GATE_FILE_UPLOAD: &str = "file_upload";
pub const GATE_DESTRUCTIVE_ACTION: &str = "destructive_action";
pub const GATE_CAPTCHA: &str = "captcha";

/// Co-Pilot pause reasons stored in `browser_shares.copilot_pause_reason`.
pub const PAUSE_TAKE_OVER: &str = "takeover";
pub const PAUSE_CAPTCHA: &str = "captcha";

/// `CoPilotCommand` statuses.
pub const CMD_PENDING: &str = "pending";
pub const CMD_AWAITING_APPROVAL: &str = "awaiting_approval";
pub const CMD_APPROVED: &str = "approved";
pub const CMD_RUNNING: &str = "running";
pub const CMD_COMPLETED: &str = "completed";
pub const CMD_DENIED: &str = "denied";
pub const CMD_FAILED: &str = "failed";
pub const CMD_CANCELED: &str = "canceled";

/// Bounding box of a Set-of-Mark target in viewport pixels.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CoPilotRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// One numbered interactive Set-of-Mark element on a delegated tab.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CoPilotElement {
    pub id: i32,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, rename = "type")]
    pub kind_type: String,
    #[serde(default)]
    pub href: String,
    #[serde(default)]
    pub placeholder: String,
    #[serde(default)]
    pub value_present: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expanded: Option<bool>,
    #[serde(default)]
    pub sensitive: bool,
    #[serde(default)]
    pub gated_reason: String,
    #[serde(default)]
    pub in_form: bool,
    #[serde(default)]
    pub rect: CoPilotRect,
}

/// Live Co-Pilot delegation state for a shared browser tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoPilotState {
    pub share_id: Uuid,
    pub chat_id: Uuid,
    pub chat_title: String,
    pub tab_id: String,
    pub url: String,
    pub title: String,
    pub origin_host: String,
    pub enabled: bool,
    pub paused: bool,
    pub pause_reason: String,
    pub updated_at: DateTime<Utc>,
}

/// One queued, gated, or completed DOM observation/action command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoPilotCommand {
    pub id: Uuid,
    pub share_id: Uuid,
    pub chat_id: Uuid,
    pub tab_id: String,
    pub kind: String,
    pub payload: serde_json::Value,
    pub status: String,
    pub gate_reason: String,
    pub gate_summary: String,
    pub result: serde_json::Value,
    pub error: String,
    pub created_at: DateTime<Utc>,
}

/// What the Mac app / browser reports back after executing a Co-Pilot command.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CoPilotCommandResultInput {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub screenshot: String,
    #[serde(default)]
    pub elements: Vec<CoPilotElement>,
    #[serde(default)]
    pub captcha_detected: bool,
    #[serde(default)]
    pub captcha_reason: String,
    #[serde(default)]
    pub action_summary: String,
    #[serde(default)]
    pub error: String,
}

/// Structured JSON stored in `browser_copilot_commands.result`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CoPilotStoredResult {
    pub ok: bool,
    pub url: String,
    pub title: String,
    pub text: String,
    pub elements: Vec<CoPilotElement>,
    pub captcha_detected: bool,
    pub captcha_reason: String,
    pub action_summary: String,
    pub has_screenshot: bool,
}

static DESTRUCTIVE_ACTION_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(buy|purchase|checkout|place\s+order|order\s+now|pay|payment|confirm\s+payment|delete|remove|destroy|transfer|wire|send|submit|publish|sign\s+out|log\s+out|close\s+account|authorize)\b").ok()
});

static SENSITIVE_INPUT_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(password|passcode|passphrase|pin|cvv|cvc|security[\s_-]*code|card[\s_-]*number|credit[\s_-]*card|debit[\s_-]*card|ssn|social[\s_-]*security|routing[\s_-]*number|account[\s_-]*number|one[\s_-]?time[\s_-]?(code|password)|otp|2fa|secret|api[\s_-]*key)\b").ok()
});

/// Reports whether a Set-of-Mark element is a password, payment, identity, or
/// secret input that personas must never type into.
pub fn is_sensitive_input(el: Option<&CoPilotElement>) -> bool {
    let Some(el) = el else {
        return false;
    };
    if el.sensitive || el.kind_type.trim().eq_ignore_ascii_case("password") {
        return true;
    }
    let Some(re) = SENSITIVE_INPUT_RE.as_ref() else {
        return false;
    };
    for field in [&el.label, &el.placeholder, &el.role, &el.kind_type] {
        if !field.is_empty() && re.is_match(field) {
            return true;
        }
    }
    false
}

/// Returns a short human-readable label for a Set-of-Mark element.
pub fn element_display_label(el: Option<&CoPilotElement>) -> String {
    let Some(el) = el else {
        return "element".to_owned();
    };
    for candidate in [&el.label, &el.placeholder, &el.href, &el.role, &el.tag] {
        let s = candidate.trim();
        if !s.is_empty() {
            let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
            let (clipped, _) = clip(&collapsed, 80);
            return clipped;
        }
    }
    format!("element #{}", el.id)
}

fn same_origin_or_subdomain(origin: &str, target: &str) -> bool {
    if origin.is_empty() || target.is_empty() {
        return true;
    }
    origin == target || host_covered(target, origin)
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().to_lowercase();
    let h = h.strip_suffix('.').unwrap_or(&h);
    if h == "localhost" || h.ends_with(".localhost") {
        return true;
    }
    h.parse::<IpAddr>().is_ok_and(|addr| addr.is_loopback())
}

fn effective_port(u: Option<&Url>) -> Option<u16> {
    let u = u?;
    u.port_or_known_default()
}

fn is_default_port_pair(a: u16, b: u16) -> bool {
    (a == 80 && b == 443) || (a == 443 && b == 80)
}

fn resolve_dest_url(current_url: &str, raw_dest: &str) -> Option<(Url, String)> {
    let raw_dest = raw_dest.trim();
    if raw_dest.is_empty() {
        return None;
    }
    let dest = match Url::parse(raw_dest) {
        Ok(u) => u,
        Err(_) => {
            if current_url.is_empty() {
                return None;
            }
            let base = Url::parse(current_url).ok()?;
            base.join(raw_dest).ok()?
        }
    };
    if !matches!(dest.scheme(), "http" | "https") {
        return None;
    }
    let host_raw = dest.host_str()?.trim_matches(['[', ']']);
    let host = normalize_host(host_raw)?;
    Some((dest, host))
}

/// Checks whether a Co-Pilot action requires explicit human approval before
/// execution. Priority order:
/// 1. `file_upload`
/// 2. `form_submit`
/// 3. `external_navigation`
/// 4. `destructive_action`
pub fn classify_action_gate(
    origin_host: &str,
    current_url: &str,
    kind: &str,
    el: Option<&CoPilotElement>,
    target_url: &str,
    text: &str,
) -> (String, String) {
    let label = element_display_label(el);

    // 1. file_upload
    if let Some(el) = el
        && ((el.tag.eq_ignore_ascii_case("input") && el.kind_type.eq_ignore_ascii_case("file"))
            || el.gated_reason == GATE_FILE_UPLOAD)
    {
        return (
            GATE_FILE_UPLOAD.to_owned(),
            format!("Upload a file via {label:?}"),
        );
    }

    // 2. form_submit
    if let Some(el) = el
        && (el.kind_type.eq_ignore_ascii_case("submit")
            || (el.tag.eq_ignore_ascii_case("input") && el.kind_type.eq_ignore_ascii_case("image"))
            || (el.tag.eq_ignore_ascii_case("button")
                && el.in_form
                && !el.kind_type.eq_ignore_ascii_case("button")
                && !el.kind_type.eq_ignore_ascii_case("reset"))
            || el.gated_reason == GATE_FORM_SUBMIT)
    {
        return (
            GATE_FORM_SUBMIT.to_owned(),
            format!("Submit form via {label:?}"),
        );
    }
    if kind == "type"
        && text.contains(['\r', '\n'])
        && el.is_none_or(|e| !e.tag.eq_ignore_ascii_case("textarea"))
    {
        return (
            GATE_FORM_SUBMIT.to_owned(),
            format!("Type and submit form in {label:?}"),
        );
    }

    // 3. external_navigation
    let cur_url = if !current_url.trim().is_empty() {
        Url::parse(current_url.trim()).ok()
    } else {
        None
    };
    let origin = normalize_host(origin_host).or_else(|| {
        if current_url.is_empty() {
            None
        } else {
            resolve_dest_url("", current_url).map(|(_, h)| h)
        }
    });
    let dest_raw = if kind == "navigate" {
        target_url
    } else if let Some(el) = el
        && !el.href.trim().is_empty()
    {
        el.href.as_str()
    } else {
        ""
    };
    if !dest_raw.is_empty()
        && let Some(origin) = origin
        && let Some((dest_url, dest_host)) = resolve_dest_url(current_url, dest_raw)
    {
        if is_loopback_host(&origin) || is_loopback_host(&dest_host) {
            if origin != dest_host {
                return (
                    GATE_EXTERNAL_NAVIGATION.to_owned(),
                    format!("Navigate off {origin} to {dest_host}"),
                );
            }
            if let (Some(cp), Some(dp)) = (
                effective_port(cur_url.as_ref()),
                effective_port(Some(&dest_url)),
            ) && cp != dp
            {
                return (
                    GATE_EXTERNAL_NAVIGATION.to_owned(),
                    format!("Navigate off {origin}:{cp} to {dest_host}:{dp}"),
                );
            }
        } else {
            if !same_origin_or_subdomain(&origin, &dest_host) {
                return (
                    GATE_EXTERNAL_NAVIGATION.to_owned(),
                    format!("Navigate off {origin} to {dest_host}"),
                );
            }
            if let (Some(cp), Some(dp)) = (
                effective_port(cur_url.as_ref()),
                effective_port(Some(&dest_url)),
            ) && cp != dp
                && !is_default_port_pair(cp, dp)
            {
                return (
                    GATE_EXTERNAL_NAVIGATION.to_owned(),
                    format!("Navigate off {origin}:{cp} to {dest_host}:{dp}"),
                );
            }
        }
    }

    // 4. destructive_action
    if let Some(el) = el {
        if el.gated_reason == GATE_DESTRUCTIVE_ACTION {
            return (
                GATE_DESTRUCTIVE_ACTION.to_owned(),
                format!("Perform high-impact action {label:?}"),
            );
        }
        if let Some(re) = DESTRUCTIVE_ACTION_RE.as_ref() {
            for field in [&el.label, &el.role, &el.href, &el.kind_type] {
                if let Some(m) = re.find(field) {
                    return (
                        GATE_DESTRUCTIVE_ACTION.to_owned(),
                        format!(
                            "Perform high-impact action {label:?} ({})",
                            m.as_str().trim().to_lowercase()
                        ),
                    );
                }
            }
        }
    }

    (String::new(), String::new())
}

fn state_from_share(sh: &BrowserShare, chat_title: String) -> CoPilotState {
    CoPilotState {
        share_id: sh.id,
        chat_id: sh.chat_id,
        chat_title,
        tab_id: sh.tab_id.clone(),
        url: sh.url.clone(),
        title: sh.title.clone(),
        origin_host: sh.origin_host.clone(),
        enabled: sh.copilot_enabled && sh.stopped_at.is_none(),
        paused: sh.copilot_paused,
        pause_reason: sh.copilot_pause_reason.clone(),
        updated_at: sh.snapshot_at.unwrap_or(sh.started_at),
    }
}

fn command_from_model(row: BrowserCopilotCommand, tab_id: String) -> CoPilotCommand {
    CoPilotCommand {
        id: row.id,
        share_id: row.share_id,
        chat_id: row.chat_id,
        tab_id,
        kind: row.kind,
        payload: row.payload,
        status: row.status,
        gate_reason: row.gate_reason,
        gate_summary: row.gate_summary,
        result: row.result,
        error: row.error,
        created_at: row.created_at,
    }
}

#[derive(sqlx::FromRow)]
struct ShareWithChatTitle {
    #[sqlx(flatten)]
    share: BrowserShare,
    chat_title: String,
}

#[derive(sqlx::FromRow)]
struct CommandWithTab {
    #[sqlx(flatten)]
    cmd: BrowserCopilotCommand,
    tab_id: String,
}

/// Parameters for [`Service::set_copilot`].
#[derive(Debug, Clone, Default)]
pub struct SetCoPilotParams {
    pub enabled: bool,
    pub paused: bool,
    pub pause_reason: String,
    pub share_id: Option<Uuid>,
    pub tab_id: String,
    pub raw_url: String,
    pub title: String,
}

impl Service {
    /// Verifies `raw_url` against the never-share lists. If blocked, stops the
    /// share with [`STOP_NEVER_SHARE`], disables Co-Pilot, and cancels pending
    /// commands.
    pub async fn check_never_share_or_stop(
        &self,
        user_id: Uuid,
        share_id: Uuid,
        raw_url: &str,
    ) -> Result<bool, ServiceError> {
        if raw_url.trim().is_empty() {
            return Ok(false);
        }
        let mine = self.never_share_list(user_id).await?;
        if check_url(raw_url, &mine).is_ok() {
            return Ok(false);
        }
        match self.stop(user_id, share_id, STOP_NEVER_SHARE).await {
            Ok(_) | Err(ServiceError::App(AppError::NotFound)) => Ok(true),
            Err(e) => Err(e),
        }
    }

    /// Toggles Co-Pilot Browser Mode on a chat's active browser tab (or creates
    /// an active share when `tab_id` + `raw_url` are supplied).
    pub async fn set_copilot(
        &self,
        ws: Uuid,
        user_id: Uuid,
        chat_id: Uuid,
        params: SetCoPilotParams,
    ) -> Result<CoPilotState, ServiceError> {
        let mine = self.never_share_list(user_id).await?;
        let tab_id = params.tab_id.trim().to_owned();
        let raw_url = params.raw_url.trim().to_owned();
        let collapsed_title = params
            .title
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let (title, _) = clip(&collapsed_title, MAX_TITLE_RUNES);

        if params.enabled && !raw_url.is_empty() {
            check_url(&raw_url, &mine)?;
        }

        let mut tx = self.pool.begin().await?;
        let chat: Option<ChatSession> =
            sqlx::query_as("SELECT * FROM chat_sessions WHERE id = $1 AND workspace_id = $2")
                .bind(chat_id)
                .bind(ws)
                .fetch_optional(&mut *tx)
                .await?;
        let Some(chat) = chat.filter(|c| c.created_by == user_id && !c.archived) else {
            return Err(ServiceError::App(AppError::invalid(
                "chat_id",
                "not one of your open chats",
            )));
        };

        let mut found: Option<BrowserShare> = None;
        if let Some(sid) = params.share_id.filter(|id| !id.is_nil()) {
            let loaded: Option<BrowserShare> =
                sqlx::query_as("SELECT * FROM browser_shares WHERE id = $1 AND user_id = $2")
                    .bind(sid)
                    .bind(user_id)
                    .fetch_optional(&mut *tx)
                    .await?;
            if let Some(sh) = loaded
                && sh.chat_id == chat.id
                && sh.stopped_at.is_none()
            {
                found = Some(sh);
            }
        }
        if found.is_none() {
            found = sqlx::query_as(
                "SELECT * FROM browser_shares WHERE chat_id = $1 AND user_id = $2 AND stopped_at IS NULL",
            )
            .bind(chat.id)
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;
        }

        if !params.enabled {
            let Some(sh) = found else {
                tx.commit().await?;
                return Ok(CoPilotState {
                    share_id: Uuid::nil(),
                    chat_id: chat.id,
                    chat_title: chat.title,
                    tab_id: String::new(),
                    url: String::new(),
                    title: String::new(),
                    origin_host: String::new(),
                    enabled: false,
                    paused: false,
                    pause_reason: String::new(),
                    updated_at: Utc::now(),
                });
            };
            let sh: BrowserShare = sqlx::query_as(
                r#"
                UPDATE browser_shares
                SET copilot_enabled = false, copilot_paused = false, copilot_pause_reason = '',
                    snapshot_at = now()
                WHERE id = $1 AND user_id = $2 AND stopped_at IS NULL
                RETURNING *
                "#,
            )
            .bind(sh.id)
            .bind(user_id)
            .fetch_one(&mut *tx)
            .await?;
            cancel_pending_copilot_for_share(&mut tx, sh.id, "Co-Pilot Browser Mode was disabled.")
                .await?;
            append_system(
                &mut tx,
                chat.id,
                "Co-Pilot Browser Mode disabled for this tab.",
            )
            .await?;
            tx.commit().await?;
            return Ok(state_from_share(&sh, chat.title));
        }

        let sh = if let Some(sh) = found {
            let check_target = if raw_url.is_empty() {
                sh.url.as_str()
            } else {
                raw_url.as_str()
            };
            let origin_host = match check_url(check_target, &mine) {
                Ok(h) => h,
                Err(_) => {
                    let _ = sqlx::query(
                        r#"
                        UPDATE browser_shares
                        SET stopped_at = now(), stop_reason = $3,
                            copilot_enabled = false, copilot_paused = false, copilot_pause_reason = ''
                        WHERE id = $1 AND user_id = $2 AND stopped_at IS NULL
                        "#,
                    )
                    .bind(sh.id)
                    .bind(user_id)
                    .bind(STOP_NEVER_SHARE)
                    .execute(&mut *tx)
                    .await;
                    let _ = cancel_pending_copilot_for_share(
                        &mut tx,
                        sh.id,
                        stopped_note(STOP_NEVER_SHARE),
                    )
                    .await;
                    let _ = clear_browser_share_screenshot(&mut tx, sh.id).await;
                    let _ = append_system(&mut tx, chat.id, stopped_note(STOP_NEVER_SHARE)).await;
                    tx.commit().await?;
                    return Err(ServiceError::Policy(BrowserExtError::NotShareable));
                }
            };
            sqlx::query_as::<_, BrowserShare>(
                r#"
                UPDATE browser_shares
                SET
                  copilot_enabled = true,
                  copilot_paused = $3,
                  copilot_pause_reason = $4,
                  until = 'stop',
                  origin_host = CASE WHEN $5::text <> '' THEN $5::text ELSE origin_host END,
                  url = CASE WHEN $6::text <> '' THEN $6::text ELSE url END,
                  title = CASE WHEN $7::text <> '' THEN $7::text ELSE title END,
                  snapshot_at = now()
                WHERE id = $1 AND user_id = $2 AND stopped_at IS NULL
                RETURNING *
                "#,
            )
            .bind(sh.id)
            .bind(user_id)
            .bind(params.paused)
            .bind(params.pause_reason.trim())
            .bind(&origin_host)
            .bind(&raw_url)
            .bind(&title)
            .fetch_one(&mut *tx)
            .await?
        } else {
            if tab_id.is_empty() || raw_url.is_empty() {
                return Err(ServiceError::App(AppError::conflict(
                    "share a browser tab with this chat first, or provide tab_id and url to enable Co-Pilot",
                )));
            }
            if tab_id.len() > 64 {
                return Err(ServiceError::App(AppError::invalid(
                    "tab_id",
                    "1 to 64 characters",
                )));
            }
            let origin_host = check_url(&raw_url, &mine)?;
            cancel_pending_copilot_for_tab(
                &mut tx,
                user_id,
                &tab_id,
                "the shared browser tab was replaced",
            )
            .await?;
            cancel_pending_copilot_for_chat(
                &mut tx,
                chat.id,
                "the shared browser tab was replaced",
            )
            .await?;
            stop_browser_shares_for_tab(&mut tx, user_id, &tab_id).await?;
            stop_browser_shares_for_chat(&mut tx, chat.id).await?;
            sqlx::query_as::<_, BrowserShare>(
                r#"
                INSERT INTO browser_shares (
                  workspace_id, user_id, chat_id, tab_id, start_url, until, include_screenshot,
                  url, title, page_text, snapshot_at,
                  copilot_enabled, copilot_paused, copilot_pause_reason, origin_host
                )
                VALUES ($1, $2, $3, $4, $5, 'stop', true, $5, $6, '', now(), true, $7, $8, $9)
                RETURNING *
                "#,
            )
            .bind(ws)
            .bind(user_id)
            .bind(chat.id)
            .bind(&tab_id)
            .bind(&raw_url)
            .bind(&title)
            .bind(params.paused)
            .bind(params.pause_reason.trim())
            .bind(&origin_host)
            .fetch_one(&mut *tx)
            .await?
        };

        let label = if sh.title.is_empty() {
            &sh.url
        } else {
            &sh.title
        };
        let note = format!(
            "Co-Pilot Browser Mode enabled for {}. The persona can observe with browser_observe and act with browser_act (high-impact actions require your approval).",
            md_link(label, &sh.url)
        );
        append_system(&mut tx, chat.id, &note).await?;
        tx.commit().await?;
        Ok(state_from_share(&sh, chat.title))
    }

    /// Lists all active Co-Pilot tab sessions and pending/approved/awaiting-approval
    /// commands for `user_id` (optionally filtered by `tab_id`).
    pub async fn list_pending_copilot(
        &self,
        user_id: Uuid,
        tab_id: &str,
    ) -> Result<(Vec<CoPilotState>, Vec<CoPilotCommand>), ServiceError> {
        let tab_id = tab_id.trim();
        let rows: Vec<ShareWithChatTitle> = sqlx::query_as(
            r#"
            SELECT s.*, coalesce(c.title, '')::text AS chat_title
            FROM browser_shares s
            LEFT JOIN chat_sessions c ON c.id = s.chat_id
            WHERE s.user_id = $1
              AND s.stopped_at IS NULL
              AND s.copilot_enabled = true
              AND ($2::text = '' OR s.tab_id = $2::text)
            ORDER BY s.started_at DESC
            "#,
        )
        .bind(user_id)
        .bind(tab_id)
        .fetch_all(&self.pool)
        .await?;

        let sessions = rows
            .into_iter()
            .map(|r| state_from_share(&r.share, r.chat_title))
            .collect();

        let cmd_rows: Vec<CommandWithTab> = sqlx::query_as(
            r#"
            SELECT c.*, s.tab_id
            FROM browser_copilot_commands c
            JOIN browser_shares s ON s.id = c.share_id
            WHERE c.user_id = $1
              AND c.status IN ('pending', 'approved', 'awaiting_approval')
              AND s.stopped_at IS NULL
              AND ($2::text = '' OR s.tab_id = $2::text)
            ORDER BY c.created_at ASC
            "#,
        )
        .bind(user_id)
        .bind(tab_id)
        .fetch_all(&self.pool)
        .await?;

        let commands = cmd_rows
            .into_iter()
            .map(|r| command_from_model(r.cmd, r.tab_id))
            .collect();

        Ok((sessions, commands))
    }

    /// Returns the active, enabled, unpaused Co-Pilot share for a chat along
    /// with its latest Set-of-Mark elements.
    pub async fn get_active_copilot_share(
        &self,
        user_id: Uuid,
        chat_id: Uuid,
    ) -> Result<(BrowserShare, Vec<CoPilotElement>), ServiceError> {
        let share: Option<BrowserShare> = sqlx::query_as(
            "SELECT * FROM browser_shares WHERE chat_id = $1 AND user_id = $2 AND stopped_at IS NULL",
        )
        .bind(chat_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(share) = share else {
            return Err(ServiceError::App(AppError::conflict(
                "no browser tab is shared with this chat right now; ask the person to share a tab and enable Co-Pilot Browser Mode",
            )));
        };
        if !share.copilot_enabled {
            return Err(ServiceError::App(AppError::conflict(
                "this tab is shared read-only (Co-Pilot Browser Mode is off); use browser_snapshot to read it, or ask the person to toggle Co-Pilot on for this tab",
            )));
        }
        if share.copilot_paused {
            if share.copilot_pause_reason == PAUSE_CAPTCHA {
                return Err(ServiceError::App(AppError::conflict(
                    "Co-Pilot is paused because a CAPTCHA or human verification challenge was detected; ask the person to complete it directly in the browser and resume Co-Pilot",
                )));
            }
            return Err(ServiceError::App(AppError::conflict(
                "Co-Pilot is paused because the person took over control of the browser tab; wait for them to resume Co-Pilot before observing or acting again",
            )));
        }
        let elements: Vec<CoPilotElement> =
            serde_json::from_value(share.som_elements.clone()).unwrap_or_default();
        Ok((share, elements))
    }

    /// Queues a new observe or act command on the chat's active Co-Pilot share.
    #[allow(clippy::too_many_arguments)]
    pub async fn enqueue_copilot_command(
        &self,
        ws: Uuid,
        user_id: Uuid,
        chat_id: Uuid,
        persona_id: Option<Uuid>,
        kind: &str,
        payload: serde_json::Value,
        gate_reason: &str,
        gate_summary: &str,
    ) -> Result<CoPilotCommand, ServiceError> {
        let (share, _) = self.get_active_copilot_share(user_id, chat_id).await?;
        let status = if gate_reason.trim().is_empty() {
            CMD_PENDING
        } else {
            CMD_AWAITING_APPROVAL
        };
        let row: BrowserCopilotCommand = sqlx::query_as(
            r#"
            INSERT INTO browser_copilot_commands (
              share_id, workspace_id, user_id, chat_id, persona_id,
              kind, payload, status, gate_reason, gate_summary
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            RETURNING *
            "#,
        )
        .bind(share.id)
        .bind(ws)
        .bind(user_id)
        .bind(chat_id)
        .bind(persona_id)
        .bind(kind)
        .bind(payload)
        .bind(status)
        .bind(gate_reason.trim())
        .bind(gate_summary.trim())
        .fetch_one(&self.pool)
        .await?;
        Ok(command_from_model(row, share.tab_id))
    }

    pub async fn get_copilot_command(
        &self,
        user_id: Uuid,
        cmd_id: Uuid,
    ) -> Result<CoPilotCommand, ServiceError> {
        let row: Option<CommandWithTab> = sqlx::query_as(
            r#"
            SELECT c.*, s.tab_id
            FROM browser_copilot_commands c
            JOIN browser_shares s ON s.id = c.share_id
            WHERE c.id = $1 AND c.user_id = $2
            "#,
        )
        .bind(cmd_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?;
        let row = row.ok_or_else(|| ServiceError::App(AppError::not_found()))?;
        Ok(command_from_model(row.cmd, row.tab_id))
    }

    pub async fn latest_copilot_max_elements(
        &self,
        user_id: Uuid,
        share_id: Uuid,
    ) -> Result<i32, ServiceError> {
        let n: Option<i32> = sqlx::query_scalar(
            r#"
            SELECT coalesce((payload->>'max_elements')::int, 0)::int AS max_elements
            FROM browser_copilot_commands
            WHERE share_id = $1
              AND user_id = $2
              AND payload ? 'max_elements'
              AND (payload->>'max_elements') ~ '^[0-9]+$'
            ORDER BY created_at DESC
            LIMIT 1
            "#,
        )
        .bind(share_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(n.unwrap_or(0))
    }

    pub async fn cancel_copilot_command(
        &self,
        user_id: Uuid,
        cmd_id: Uuid,
        reason: &str,
    ) -> Result<bool, ServiceError> {
        let res = sqlx::query(
            r#"
            UPDATE browser_copilot_commands
            SET status = 'canceled', error = $3, updated_at = now(), completed_at = now()
            WHERE id = $1 AND user_id = $2 AND status IN ('pending', 'awaiting_approval')
            "#,
        )
        .bind(cmd_id)
        .bind(user_id)
        .bind(reason.trim())
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Records the execution result for a Co-Pilot command, enforcing
    /// never-share auto-revoke, CAPTCHA auto-pause, Set-of-Mark persistence,
    /// and optional JPEG screenshot storage.
    pub async fn submit_copilot_result(
        &self,
        user_id: Uuid,
        cmd_id: Uuid,
        in_res: CoPilotCommandResultInput,
    ) -> Result<CoPilotCommand, ServiceError> {
        let existing = self.get_copilot_command(user_id, cmd_id).await?;
        if !matches!(
            existing.status.as_str(),
            CMD_PENDING | CMD_APPROVED | CMD_RUNNING
        ) {
            return Err(ServiceError::App(AppError::conflict(format!(
                "command is already {}",
                existing.status
            ))));
        }

        let share: BrowserShare =
            sqlx::query_as("SELECT * FROM browser_shares WHERE id = $1 AND user_id = $2")
                .bind(existing.share_id)
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await?
                .ok_or_else(|| ServiceError::App(AppError::not_found()))?;
        if share.stopped_at.is_some() {
            let mut conn = self.pool.acquire().await?;
            let _ =
                cancel_pending_copilot_for_share(&mut conn, share.id, &err_stopped().to_string())
                    .await;
            return Err(ServiceError::App(err_stopped()));
        }

        if !in_res.url.trim().is_empty()
            && self
                .check_never_share_or_stop(user_id, share.id, &in_res.url)
                .await?
        {
            return self.get_copilot_command(user_id, cmd_id).await;
        }

        let mut shot: Option<Vec<u8>> = None;
        if !in_res.screenshot.trim().is_empty() {
            let decoded = BASE64_STD.decode(in_res.screenshot.trim()).map_err(|_| {
                ServiceError::App(AppError::invalid("screenshot", "must be base64"))
            })?;
            if decoded.len() > MAX_SCREENSHOT_BYTES {
                return Err(ServiceError::App(AppError::invalid(
                    "screenshot",
                    format!("at most {MAX_SCREENSHOT_BYTES} bytes"),
                )));
            }
            if !decoded.starts_with(&[0xFF, 0xD8, 0xFF]) {
                return Err(ServiceError::App(AppError::invalid(
                    "screenshot",
                    "must be a JPEG",
                )));
            }
            shot = Some(decoded);
        }

        let collapsed_title = in_res
            .title
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let (title, _) = clip(&collapsed_title, MAX_TITLE_RUNES);
        let (clipped_text, cut) = clip(&in_res.text, MAX_TEXT_RUNES);
        let text = if cut {
            format!(
                "{clipped_text}\n\n[Vesper cut the page here: it was longer than {MAX_TEXT_RUNES} characters.]"
            )
        } else {
            clipped_text
        };
        let som_json = serde_json::to_value(&in_res.elements).unwrap_or(serde_json::json!([]));
        let stored_res = CoPilotStoredResult {
            ok: in_res.ok,
            url: in_res.url.trim().to_owned(),
            title: title.clone(),
            text: text.clone(),
            elements: in_res.elements.clone(),
            captcha_detected: in_res.captcha_detected,
            captcha_reason: in_res.captcha_reason.trim().to_owned(),
            action_summary: in_res.action_summary.trim().to_owned(),
            has_screenshot: shot.is_some(),
        };
        let res_json = serde_json::to_value(&stored_res).unwrap_or(serde_json::json!({}));

        let next_status = if in_res.ok { CMD_COMPLETED } else { CMD_FAILED };
        let err_text = if !in_res.ok && in_res.error.trim().is_empty() {
            "browser action failed".to_owned()
        } else {
            in_res.error.trim().to_owned()
        };

        let update_snapshot =
            in_res.ok || !in_res.elements.is_empty() || !in_res.text.trim().is_empty();

        let mut tx = self.pool.begin().await?;
        if update_snapshot {
            let updated_share: Option<BrowserShare> = sqlx::query_as(
                r#"
                UPDATE browser_shares
                SET
                  url = CASE WHEN $3::text <> '' THEN $3::text ELSE url END,
                  title = CASE WHEN $4::text <> '' THEN $4::text ELSE title END,
                  page_text = $5,
                  som_elements = $6,
                  snapshot_at = now()
                WHERE id = $1 AND user_id = $2 AND stopped_at IS NULL
                RETURNING *
                "#,
            )
            .bind(share.id)
            .bind(user_id)
            .bind(in_res.url.trim())
            .bind(&title)
            .bind(&text)
            .bind(&som_json)
            .fetch_optional(&mut *tx)
            .await?;
            if updated_share.is_none() {
                return Err(ServiceError::App(err_stopped()));
            }
        }
        if let Some(jpeg) = &shot {
            set_browser_share_screenshot(&mut tx, share.id, jpeg).await?;
        }
        if in_res.captcha_detected {
            sqlx::query(
                r#"
                UPDATE browser_shares
                SET copilot_paused = true, copilot_pause_reason = $3
                WHERE id = $1 AND user_id = $2 AND stopped_at IS NULL
                "#,
            )
            .bind(share.id)
            .bind(user_id)
            .bind(PAUSE_CAPTCHA)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                r#"
                UPDATE browser_copilot_commands
                SET status = 'canceled', error = $2, updated_at = now(), completed_at = now()
                WHERE share_id = $1 AND id <> $3
                  AND status IN ('pending', 'approved', 'awaiting_approval', 'running')
                "#,
            )
            .bind(share.id)
            .bind("Co-Pilot paused: CAPTCHA or human verification detected.")
            .bind(cmd_id)
            .execute(&mut *tx)
            .await?;

            append_system(
                &mut tx,
                share.chat_id,
                "Co-Pilot paused because the page showed a CAPTCHA or human verification challenge. Complete it directly in the browser, then resume Co-Pilot.",
            )
            .await?;
        }

        let updated: Option<BrowserCopilotCommand> = sqlx::query_as(
            r#"
            UPDATE browser_copilot_commands
            SET status = $3, result = $4, error = $5, updated_at = now(), completed_at = now()
            WHERE id = $1 AND user_id = $2 AND status IN ('pending', 'approved', 'running')
            RETURNING *
            "#,
        )
        .bind(cmd_id)
        .bind(user_id)
        .bind(next_status)
        .bind(&res_json)
        .bind(&err_text)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(updated) = updated else {
            return Err(ServiceError::App(AppError::conflict(
                "command is no longer active",
            )));
        };
        tx.commit().await?;
        Ok(command_from_model(updated, existing.tab_id))
    }

    /// Approves or denies a gated command in `awaiting_approval`.
    pub async fn decide_copilot_command(
        &self,
        user_id: Uuid,
        cmd_id: Uuid,
        approved: bool,
        note: &str,
    ) -> Result<CoPilotCommand, ServiceError> {
        let existing = self.get_copilot_command(user_id, cmd_id).await?;
        if existing.status != CMD_AWAITING_APPROVAL {
            return Err(ServiceError::App(AppError::conflict(format!(
                "command is {}, not awaiting approval",
                existing.status
            ))));
        }
        let (status, err_text) = if approved {
            (CMD_APPROVED, String::new())
        } else {
            let trimmed = note.trim();
            let msg = if trimmed.is_empty() {
                "The person denied this browser action.".to_owned()
            } else {
                trimmed.to_owned()
            };
            (CMD_DENIED, msg)
        };
        let updated: Option<BrowserCopilotCommand> = sqlx::query_as(
            r#"
            UPDATE browser_copilot_commands
            SET
              status = $3,
              error = $4,
              updated_at = now(),
              completed_at = CASE WHEN $3 IN ('denied', 'canceled') THEN now() ELSE completed_at END
            WHERE id = $1 AND user_id = $2 AND status = 'awaiting_approval'
            RETURNING *
            "#,
        )
        .bind(cmd_id)
        .bind(user_id)
        .bind(status)
        .bind(&err_text)
        .fetch_optional(&self.pool)
        .await?;

        let Some(updated) = updated else {
            return Err(ServiceError::App(AppError::conflict(
                "command is no longer awaiting approval",
            )));
        };
        Ok(command_from_model(updated, existing.tab_id))
    }

    /// Immediately pauses Co-Pilot and cancels pending commands when
    /// `resume == false`, or resumes Co-Pilot when `resume == true`.
    pub async fn take_over_copilot(
        &self,
        ws: Uuid,
        user_id: Uuid,
        share_id: Option<Uuid>,
        chat_id: Option<Uuid>,
        tab_id: &str,
        resume: bool,
    ) -> Result<CoPilotState, ServiceError> {
        let tab_id = tab_id.trim();
        let mut tx = self.pool.begin().await?;
        let sh: Option<BrowserShare> = if let Some(sid) = share_id.filter(|id| !id.is_nil()) {
            sqlx::query_as("SELECT * FROM browser_shares WHERE id = $1 AND user_id = $2")
                .bind(sid)
                .bind(user_id)
                .fetch_optional(&mut *tx)
                .await?
        } else if let Some(cid) = chat_id.filter(|id| !id.is_nil()) {
            sqlx::query_as(
                "SELECT * FROM browser_shares WHERE chat_id = $1 AND user_id = $2 AND stopped_at IS NULL",
            )
            .bind(cid)
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?
        } else if !tab_id.is_empty() {
            sqlx::query_as(
                "SELECT * FROM browser_shares WHERE user_id = $1 AND tab_id = $2 AND stopped_at IS NULL",
            )
            .bind(user_id)
            .bind(tab_id)
            .fetch_optional(&mut *tx)
            .await?
        } else {
            return Err(ServiceError::App(AppError::invalid(
                "share_id",
                "provide share_id, chat_id, or tab_id",
            )));
        };

        let Some(sh) = sh else {
            return Err(ServiceError::App(AppError::not_found()));
        };
        if sh.stopped_at.is_some() {
            return Err(ServiceError::App(err_stopped()));
        }

        let paused = !resume;
        let pause_reason = if paused { PAUSE_TAKE_OVER } else { "" };
        let sh: BrowserShare = sqlx::query_as(
            r#"
            UPDATE browser_shares
            SET copilot_paused = $3, copilot_pause_reason = $4
            WHERE id = $1 AND user_id = $2 AND stopped_at IS NULL
            RETURNING *
            "#,
        )
        .bind(sh.id)
        .bind(user_id)
        .bind(paused)
        .bind(pause_reason)
        .fetch_one(&mut *tx)
        .await?;

        if paused {
            cancel_pending_copilot_for_share(
                &mut tx,
                sh.id,
                "The person took over control of the browser tab.",
            )
            .await?;
            append_system(
                &mut tx,
                sh.chat_id,
                "You took over the Co-Pilot browser tab. Persona actions are paused until you resume Co-Pilot.",
            )
            .await?;
        } else {
            append_system(
                &mut tx,
                sh.chat_id,
                "Resumed Co-Pilot Browser Mode for this tab.",
            )
            .await?;
        }

        let chat_title: String = sqlx::query_scalar(
            "SELECT title FROM chat_sessions WHERE id = $1 AND workspace_id = $2",
        )
        .bind(sh.chat_id)
        .bind(ws)
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or_default();

        tx.commit().await?;
        Ok(state_from_share(&sh, chat_title))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browserext::shares::{STOP_BY_PERSON, Snapshot, StartInput};
    use crate::browserext::tokens::{mint_token, token_user};

    #[test]
    fn classify_action_gate_cases() {
        let cases = [
            (
                "file upload",
                "example.com",
                "https://example.com/upload",
                "click",
                Some(CoPilotElement {
                    id: 1,
                    tag: "input".into(),
                    kind_type: "file".into(),
                    label: "Resume".into(),
                    in_form: true,
                    ..Default::default()
                }),
                "",
                "",
                GATE_FILE_UPLOAD,
            ),
            (
                "form submit button",
                "example.com",
                "https://example.com/form",
                "click",
                Some(CoPilotElement {
                    id: 4,
                    tag: "button".into(),
                    label: "Continue".into(),
                    in_form: true,
                    ..Default::default()
                }),
                "",
                "",
                GATE_FORM_SUBMIT,
            ),
            (
                "non-submit button inside form",
                "example.com",
                "https://example.com/form",
                "click",
                Some(CoPilotElement {
                    id: 5,
                    tag: "button".into(),
                    kind_type: "button".into(),
                    label: "Show options".into(),
                    in_form: true,
                    ..Default::default()
                }),
                "",
                "",
                "",
            ),
            (
                "type with newline in input",
                "example.com",
                "https://example.com/search",
                "type",
                Some(CoPilotElement {
                    id: 6,
                    tag: "input".into(),
                    kind_type: "text".into(),
                    label: "Search".into(),
                    ..Default::default()
                }),
                "",
                "vesper\n",
                GATE_FORM_SUBMIT,
            ),
            (
                "type with newline in textarea",
                "example.com",
                "https://example.com/edit",
                "type",
                Some(CoPilotElement {
                    id: 60,
                    tag: "textarea".into(),
                    label: "Description".into(),
                    ..Default::default()
                }),
                "",
                "line1\nline2",
                "",
            ),
            (
                "external navigate",
                "example.com",
                "https://example.com/home",
                "navigate",
                None,
                "https://other-site.org/checkout",
                "",
                GATE_EXTERNAL_NAVIGATION,
            ),
            (
                "subdomain link safe",
                "example.com",
                "https://example.com/home",
                "click",
                Some(CoPilotElement {
                    id: 9,
                    tag: "a".into(),
                    label: "API".into(),
                    href: "https://docs.example.com/api".into(),
                    ..Default::default()
                }),
                "",
                "",
                "",
            ),
            (
                "localhost port switch gated",
                "localhost",
                "http://localhost:3000/app",
                "navigate",
                None,
                "http://localhost:8080/admin",
                "",
                GATE_EXTERNAL_NAVIGATION,
            ),
            (
                "localhost same port safe",
                "localhost",
                "http://localhost:3000/app",
                "click",
                Some(CoPilotElement {
                    id: 94,
                    tag: "a".into(),
                    label: "Details".into(),
                    href: "/settings".into(),
                    ..Default::default()
                }),
                "",
                "",
                "",
            ),
            (
                "http to https upgrade safe",
                "example.com",
                "http://example.com/home",
                "click",
                Some(CoPilotElement {
                    id: 96,
                    tag: "a".into(),
                    label: "Secure".into(),
                    href: "https://example.com/home".into(),
                    ..Default::default()
                }),
                "",
                "",
                "",
            ),
            (
                "destructive place order",
                "shop.example.com",
                "https://shop.example.com/cart",
                "click",
                Some(CoPilotElement {
                    id: 10,
                    tag: "button".into(),
                    kind_type: "button".into(),
                    label: "Place Order".into(),
                    ..Default::default()
                }),
                "",
                "",
                GATE_DESTRUCTIVE_ACTION,
            ),
            (
                "display details not destructive",
                "app.example.com",
                "https://app.example.com/view",
                "click",
                Some(CoPilotElement {
                    id: 13,
                    tag: "button".into(),
                    kind_type: "button".into(),
                    label: "Display details".into(),
                    ..Default::default()
                }),
                "",
                "",
                "",
            ),
        ];

        for (name, origin, cur, kind, el, target, text, want) in cases {
            let (reason, summary) =
                classify_action_gate(origin, cur, kind, el.as_ref(), target, text);
            assert_eq!(reason, want, "case {name}");
            if !want.is_empty() {
                assert!(!summary.trim().is_empty(), "empty summary for {name}");
            }
        }
    }

    #[test]
    fn sensitive_input_detection() {
        let sensitive = [
            CoPilotElement {
                kind_type: "password".into(),
                label: "Your secret".into(),
                ..Default::default()
            },
            CoPilotElement {
                sensitive: true,
                label: "Code".into(),
                ..Default::default()
            },
            CoPilotElement {
                label: "Card Number".into(),
                ..Default::default()
            },
            CoPilotElement {
                placeholder: "Enter CVV".into(),
                ..Default::default()
            },
            CoPilotElement {
                label: "api_key".into(),
                ..Default::default()
            },
        ];
        for el in &sensitive {
            assert!(is_sensitive_input(Some(el)), "expected sensitive: {el:?}");
        }
        assert!(!is_sensitive_input(None));
        assert!(!is_sensitive_input(Some(&CoPilotElement {
            tag: "input".into(),
            kind_type: "search".into(),
            label: "Search articles".into(),
            ..Default::default()
        })));
    }

    #[tokio::test]
    async fn browserext_db_lifecycle_shares_tokens_and_copilot() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb: {e}"),
        };

        let ws_id: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (name, slug) VALUES ('Test', 'test-' || gen_random_uuid()::text) RETURNING id",
        )
        .fetch_one(&db.pool)
        .await
        .expect("workspace");
        let user_id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (workspace_id, name, email, initials, password_hash) VALUES ($1, 'Liam', 'liam@example.com', 'LM', 'x') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(&db.pool)
        .await
        .expect("user");
        let agent_id: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Assistant', 'assistant') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(&db.pool)
        .await
        .expect("agent");
        let chat_id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, effort) VALUES ($1, 'Co-Pilot Chat', $2, $3, 'codex', 'm', 'high') RETURNING id",
        )
        .bind(ws_id)
        .bind(user_id)
        .bind(agent_id)
        .fetch_one(&db.pool)
        .await
        .expect("chat");

        // Token minting & lookup.
        let tok = mint_token(&db.pool, user_id).await.expect("mint");
        assert!(tok.starts_with("vbx_"));
        let looked_up = token_user(&db.pool, &format!("Bearer {tok}"))
            .await
            .expect("lookup");
        assert_eq!(looked_up, user_id);
        assert!(token_user(&db.pool, "Bearer wrong").await.is_err());

        let svc = Service::new(db.pool.clone());
        svc.add_never_share(user_id, "bank.example")
            .await
            .expect("add never share");
        assert_eq!(
            svc.never_share_list(user_id).await.expect("list"),
            vec!["bank.example".to_owned()]
        );

        // Start share, update, read, stop.
        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        let sh = svc
            .start(
                ws_id,
                user_id,
                StartInput {
                    chat_id,
                    tab_id: "tab-1".to_owned(),
                    until: "stop".to_owned(),
                    include_screenshot: true,
                    snapshot: Snapshot {
                        url: "https://example.com/a".to_owned(),
                        title: "Example A".to_owned(),
                        text: "hello".to_owned(),
                        screenshot: Some(jpeg.clone()),
                        incognito: false,
                    },
                },
            )
            .await
            .expect("start");
        let updated = svc
            .update(
                user_id,
                sh.id,
                Snapshot {
                    url: "https://example.com/b".to_owned(),
                    title: "Example B".to_owned(),
                    text: "world".to_owned(),
                    screenshot: Some(jpeg.clone()),
                    incognito: false,
                },
            )
            .await
            .expect("update");
        assert_eq!(updated.url, "https://example.com/b");

        let (read_sh, shot) = svc.read(user_id, chat_id, None).await.expect("read");
        assert_eq!(read_sh.id, sh.id);
        assert_eq!(shot.as_deref(), Some(jpeg.as_slice()));

        // Enable Co-Pilot, enqueue gated & normal commands, decide, submit, take over.
        let state = svc
            .set_copilot(
                ws_id,
                user_id,
                chat_id,
                SetCoPilotParams {
                    enabled: true,
                    share_id: Some(sh.id),
                    ..Default::default()
                },
            )
            .await
            .expect("set_copilot on");
        assert!(state.enabled);

        let cmd = svc
            .enqueue_copilot_command(
                ws_id,
                user_id,
                chat_id,
                None,
                "observe",
                serde_json::json!({"max_elements": 42}),
                "",
                "",
            )
            .await
            .expect("enqueue");
        assert_eq!(cmd.status, CMD_PENDING);
        assert_eq!(
            svc.latest_copilot_max_elements(user_id, sh.id)
                .await
                .expect("max_elements"),
            42
        );

        let gated = svc
            .enqueue_copilot_command(
                ws_id,
                user_id,
                chat_id,
                None,
                "click",
                serde_json::json!({"id": 1}),
                GATE_FORM_SUBMIT,
                "Submit form",
            )
            .await
            .expect("enqueue gated");
        assert_eq!(gated.status, CMD_AWAITING_APPROVAL);

        let (sessions, pending) = svc
            .list_pending_copilot(user_id, "tab-1")
            .await
            .expect("list pending");
        assert_eq!(sessions.len(), 1);
        assert_eq!(pending.len(), 2);

        let approved = svc
            .decide_copilot_command(user_id, gated.id, true, "")
            .await
            .expect("approve");
        assert_eq!(approved.status, CMD_APPROVED);

        let completed = svc
            .submit_copilot_result(
                user_id,
                cmd.id,
                CoPilotCommandResultInput {
                    ok: true,
                    url: "https://example.com/b".to_owned(),
                    title: "Done".to_owned(),
                    text: "body".to_owned(),
                    screenshot: BASE64_STD.encode(&jpeg),
                    ..Default::default()
                },
            )
            .await
            .expect("submit");
        assert_eq!(completed.status, CMD_COMPLETED);

        let paused_state = svc
            .take_over_copilot(ws_id, user_id, Some(sh.id), None, "", false)
            .await
            .expect("take over");
        assert!(paused_state.paused);
        assert_eq!(paused_state.pause_reason, PAUSE_TAKE_OVER);

        let resumed_state = svc
            .take_over_copilot(ws_id, user_id, Some(sh.id), None, "", true)
            .await
            .expect("resume");
        assert!(!resumed_state.paused);

        let stopped = svc
            .stop(user_id, sh.id, STOP_BY_PERSON)
            .await
            .expect("stop");
        assert!(stopped.stopped_at.is_some());

        db.close().await;
    }
}
