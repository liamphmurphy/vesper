//! Messaging Bridge service: per-workspace config, triage codes, security
//! boundaries, rate limiting, and pluggable transports.
//! Ported from `server/internal/msgbridge/service.go`.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::bridge::{
    AlertPayload, ExternalMessageId, IMessageAdapter, InboundMessage, SignalAdapter, Transport,
    TransportHealth, format_alert_text,
};
use super::security::{in_quiet_hours, is_allowlisted, normalize_sender, scrub_secrets};
use super::triage::{CommandKind, ParsedCommand, generate_triage_code, parse_inbound};

const MAX_NOTIFICATIONS_PER_HOUR: usize = 30;

/// Per-workspace Messaging Bridge configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct Config {
    pub workspace_id: Uuid,
    pub enabled: bool,
    pub transport: String,
    pub allowlisted_senders: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_space_id: Option<Uuid>,
    pub quiet_hours_enabled: bool,
    pub quiet_hours_start: String,
    pub quiet_hours_end: String,
    pub coalesce_window_sec: i32,
    pub high_risk_confirm: bool,
    pub updated_at: DateTime<Utc>,
}

/// A Needs You item assigned a short Crockford Base32 triage code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct TriageItem {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub code: String,
    pub item_kind: String,
    pub item_id: String,
    pub title: String,
    pub high_risk: bool,
    pub pending_confirm: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// Executes an approval or rejection against Vesper's domain API.
pub type TriageActionFn = Arc<
    dyn Fn(Uuid, TriageItem, bool) -> Pin<Box<dyn Future<Output = Result<(), AppError>> + Send>>
        + Send
        + Sync,
>;

/// Routes a free-form inbound message into a Space/Persona chat turn.
pub type ChatRouteFn = Arc<
    dyn Fn(
            Uuid,
            Option<Uuid>,
            String,
            String,
            String,
        ) -> Pin<Box<dyn Future<Output = Result<String, AppError>> + Send>>
        + Send
        + Sync,
>;

/// Returned by [`Service::handle_inbound`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboundResult {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<ParsedCommand>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reply: String,
}

type ClockFn = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

#[derive(Default)]
struct Callbacks {
    on_triage: Option<TriageActionFn>,
    on_chat: Option<ChatRouteFn>,
}

/// Manages Messaging Bridge config, triage codes, security boundaries,
/// rate limiting, and pluggable transports.
pub struct Service {
    pub(crate) pool: Option<PgPool>,
    transports: HashMap<String, Arc<dyn Transport>>,
    now: RwLock<ClockFn>,
    callbacks: RwLock<Callbacks>,
    sent_times: Mutex<HashMap<Uuid, Vec<DateTime<Utc>>>>,
}

impl Service {
    pub fn new(pool: Option<PgPool>, transports: Vec<Arc<dyn Transport>>) -> Self {
        let mut tm: HashMap<String, Arc<dyn Transport>> = HashMap::new();
        for t in transports {
            tm.insert(t.name().to_string(), t);
        }
        tm.entry("imessage".to_string())
            .or_insert_with(|| Arc::new(IMessageAdapter::default()));
        tm.entry("signal".to_string())
            .or_insert_with(|| Arc::new(SignalAdapter::default()));
        Self {
            pool,
            transports: tm,
            now: RwLock::new(Arc::new(Utc::now)),
            callbacks: RwLock::new(Callbacks::default()),
            sent_times: Mutex::new(HashMap::new()),
        }
    }

    pub fn set_clock(&self, clock: impl Fn() -> DateTime<Utc> + Send + Sync + 'static) {
        if let Ok(mut guard) = self.now.write() {
            *guard = Arc::new(clock);
        }
    }

    fn current_time(&self) -> DateTime<Utc> {
        self.now
            .read()
            .map(|f| f())
            .unwrap_or_else(|_| Utc::now())
    }

    pub fn set_callbacks(
        &self,
        on_triage: Option<TriageActionFn>,
        on_chat: Option<ChatRouteFn>,
    ) {
        if let Ok(mut guard) = self.callbacks.write() {
            guard.on_triage = on_triage;
            guard.on_chat = on_chat;
        }
    }

    pub fn transport(&self, name: &str) -> Option<Arc<dyn Transport>> {
        self.transports
            .get(name)
            .or_else(|| self.transports.get("imessage"))
            .cloned()
    }

    pub(crate) fn all_transports(&self) -> Vec<Arc<dyn Transport>> {
        self.transports.values().cloned().collect()
    }

    pub fn health(&self) -> Vec<TransportHealth> {
        let mut out = Vec::with_capacity(self.transports.len());
        for name in ["imessage", "signal"] {
            if let Some(t) = self.transports.get(name) {
                out.push(t.health());
            }
        }
        out
    }

    pub async fn get_config(&self, ws_id: Uuid) -> Result<Config, AppError> {
        let default_cfg = Config {
            workspace_id: ws_id,
            enabled: false,
            transport: "imessage".to_string(),
            allowlisted_senders: Vec::new(),
            default_space_id: None,
            quiet_hours_enabled: true,
            quiet_hours_start: "22:00".to_string(),
            quiet_hours_end: "07:00".to_string(),
            coalesce_window_sec: 45,
            high_risk_confirm: true,
            updated_at: DateTime::UNIX_EPOCH,
        };
        let Some(ref pool) = self.pool else {
            return Ok(default_cfg);
        };
        let row: Option<Config> = sqlx::query_as(
            "SELECT workspace_id, enabled, transport, allowlisted_senders, default_space_id,
                    quiet_hours_enabled, quiet_hours_start, quiet_hours_end,
                    coalesce_window_sec, high_risk_confirm, updated_at
             FROM messaging_bridge_configs
             WHERE workspace_id = $1",
        )
        .bind(ws_id)
        .fetch_optional(pool)
        .await
        .map_err(AppError::internal)?;
        Ok(row.unwrap_or(default_cfg))
    }

    pub async fn update_config(&self, mut cfg: Config) -> Result<Config, AppError> {
        if cfg.transport.is_empty() {
            cfg.transport = "imessage".to_string();
        }
        if cfg.transport != "imessage" && cfg.transport != "signal" {
            return Err(AppError::invalid(
                "transport",
                format!("unsupported transport {:?}", cfg.transport),
            ));
        }
        if cfg.coalesce_window_sec <= 0 {
            cfg.coalesce_window_sec = 45;
        }
        if cfg.quiet_hours_start.is_empty() {
            cfg.quiet_hours_start = "22:00".to_string();
        }
        if cfg.quiet_hours_end.is_empty() {
            cfg.quiet_hours_end = "07:00".to_string();
        }
        cfg.allowlisted_senders = cfg
            .allowlisted_senders
            .iter()
            .map(|raw| normalize_sender(raw))
            .filter(|norm| !norm.is_empty())
            .collect();

        let Some(ref pool) = self.pool else {
            cfg.updated_at = self.current_time();
            return Ok(cfg);
        };
        let updated_at: DateTime<Utc> = sqlx::query_scalar(
            "INSERT INTO messaging_bridge_configs (
                workspace_id, enabled, transport, allowlisted_senders, default_space_id,
                quiet_hours_enabled, quiet_hours_start, quiet_hours_end,
                coalesce_window_sec, high_risk_confirm, updated_at
             ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,now())
             ON CONFLICT (workspace_id) DO UPDATE SET
                enabled = EXCLUDED.enabled,
                transport = EXCLUDED.transport,
                allowlisted_senders = EXCLUDED.allowlisted_senders,
                default_space_id = EXCLUDED.default_space_id,
                quiet_hours_enabled = EXCLUDED.quiet_hours_enabled,
                quiet_hours_start = EXCLUDED.quiet_hours_start,
                quiet_hours_end = EXCLUDED.quiet_hours_end,
                coalesce_window_sec = EXCLUDED.coalesce_window_sec,
                high_risk_confirm = EXCLUDED.high_risk_confirm,
                updated_at = now()
             RETURNING updated_at",
        )
        .bind(cfg.workspace_id)
        .bind(cfg.enabled)
        .bind(&cfg.transport)
        .bind(&cfg.allowlisted_senders)
        .bind(cfg.default_space_id)
        .bind(cfg.quiet_hours_enabled)
        .bind(&cfg.quiet_hours_start)
        .bind(&cfg.quiet_hours_end)
        .bind(cfg.coalesce_window_sec)
        .bind(cfg.high_risk_confirm)
        .fetch_one(pool)
        .await
        .map_err(AppError::internal)?;
        cfg.updated_at = updated_at;
        Ok(cfg)
    }

    pub async fn assign_triage_code(
        &self,
        ws_id: Uuid,
        item_kind: &str,
        item_id: &str,
        title: &str,
        high_risk: bool,
    ) -> Result<TriageItem, AppError> {
        let mut item = TriageItem {
            id: Uuid::new_v4(),
            workspace_id: ws_id,
            code: generate_triage_code(),
            item_kind: item_kind.to_string(),
            item_id: item_id.to_string(),
            title: scrub_secrets(title),
            high_risk,
            pending_confirm: false,
            snoozed_until: None,
            resolved_at: None,
            created_at: self.current_time(),
        };
        let Some(ref pool) = self.pool else {
            return Ok(item);
        };
        let created_at: DateTime<Utc> = sqlx::query_scalar(
            "INSERT INTO messaging_bridge_triage_codes
                (id, workspace_id, code, item_kind, item_id, title, high_risk)
             VALUES ($1,$2,$3,$4,$5,$6,$7)
             RETURNING created_at",
        )
        .bind(item.id)
        .bind(item.workspace_id)
        .bind(&item.code)
        .bind(&item.item_kind)
        .bind(&item.item_id)
        .bind(&item.title)
        .bind(item.high_risk)
        .fetch_one(pool)
        .await
        .map_err(AppError::internal)?;
        item.created_at = created_at;
        Ok(item)
    }

    pub async fn list_pending_triage(&self, ws_id: Uuid) -> Result<Vec<TriageItem>, AppError> {
        let Some(ref pool) = self.pool else {
            return Ok(Vec::new());
        };
        sqlx::query_as::<_, TriageItem>(
            "SELECT id, workspace_id, code, item_kind, item_id, title, high_risk,
                    pending_confirm, snoozed_until, resolved_at, created_at
             FROM messaging_bridge_triage_codes
             WHERE workspace_id = $1 AND resolved_at IS NULL
             ORDER BY created_at DESC
             LIMIT 50",
        )
        .bind(ws_id)
        .fetch_all(pool)
        .await
        .map_err(AppError::internal)
    }

    /// Enforces the strict sender allowlist BEFORE persistence or LLM invocation,
    /// executes deterministic triage commands with 0 LLM tokens, and routes
    /// free-form text to the configured default Space (or `#space`/`@persona`).
    pub async fn handle_inbound(
        &self,
        ws_id: Uuid,
        msg: &InboundMessage,
    ) -> Result<InboundResult, AppError> {
        let cfg = self.get_config(ws_id).await?;
        if !cfg.enabled || !is_allowlisted(&msg.sender, &cfg.allowlisted_senders) {
            return Ok(InboundResult {
                accepted: false,
                command: None,
                reply: String::new(),
            });
        }

        if let Some(ref pool) = self.pool {
            let _ = sqlx::query(
                "INSERT INTO messaging_bridge_messages
                    (workspace_id, direction, transport, sender, body, external_id, status)
                 VALUES ($1, 'inbound', $2, $3, $4, $5, 'received')",
            )
            .bind(ws_id)
            .bind(&msg.transport)
            .bind(normalize_sender(&msg.sender))
            .bind(scrub_secrets(&msg.body))
            .bind(&msg.external_id)
            .execute(pool)
            .await;
        }

        let cmd = parse_inbound(&msg.body);
        match cmd.kind {
            CommandKind::Pending => {
                let items = self.list_pending_triage(ws_id).await?;
                if items.is_empty() {
                    return Ok(InboundResult {
                        accepted: true,
                        command: Some(cmd),
                        reply: "No pending Needs You items.".to_string(),
                    });
                }
                let lines: Vec<String> = items
                    .iter()
                    .enumerate()
                    .map(|(i, it)| {
                        let tag = if it.high_risk { " [high-risk]" } else { "" };
                        format!("{}. [{}] {}{}", i + 1, it.code, it.title, tag)
                    })
                    .collect();
                Ok(InboundResult {
                    accepted: true,
                    command: Some(cmd),
                    reply: lines.join("\n"),
                })
            }
            CommandKind::Approve
            | CommandKind::Confirm
            | CommandKind::Reject
            | CommandKind::Snooze => self.handle_triage_command(ws_id, &cfg, cmd).await,
            CommandKind::Chat => {
                let on_chat = self.callbacks.read().ok().and_then(|c| c.on_chat.clone());
                if let Some(cb) = on_chat {
                    let reply = cb(
                        ws_id,
                        cfg.default_space_id,
                        cmd.space_slug.clone(),
                        cmd.persona.clone(),
                        cmd.prompt_text.clone(),
                    )
                    .await?;
                    Ok(InboundResult {
                        accepted: true,
                        command: Some(cmd),
                        reply: scrub_secrets(&reply),
                    })
                } else {
                    Ok(InboundResult {
                        accepted: true,
                        command: Some(cmd),
                        reply: "Routed to Space chat.".to_string(),
                    })
                }
            }
        }
    }

    async fn handle_triage_command(
        &self,
        ws_id: Uuid,
        cfg: &Config,
        cmd: ParsedCommand,
    ) -> Result<InboundResult, AppError> {
        let Some(ref pool) = self.pool else {
            return Ok(InboundResult {
                accepted: true,
                reply: format!("Processed {} {}.", cmd.kind, cmd.code),
                command: Some(cmd),
            });
        };

        let item: Option<TriageItem> = sqlx::query_as(
            "SELECT id, workspace_id, code, item_kind, item_id, title, high_risk,
                    pending_confirm, snoozed_until, resolved_at, created_at
             FROM messaging_bridge_triage_codes
             WHERE workspace_id = $1 AND code = $2 AND resolved_at IS NULL",
        )
        .bind(ws_id)
        .bind(&cmd.code)
        .fetch_optional(pool)
        .await
        .map_err(AppError::internal)?;

        let Some(item) = item else {
            return Ok(InboundResult {
                accepted: true,
                reply: format!("No open item for code {}.", cmd.code),
                command: Some(cmd),
            });
        };

        let on_triage = self.callbacks.read().ok().and_then(|c| c.on_triage.clone());

        match cmd.kind {
            CommandKind::Approve => {
                if item.high_risk && cfg.high_risk_confirm && !item.pending_confirm {
                    let _ = sqlx::query(
                        "UPDATE messaging_bridge_triage_codes SET pending_confirm = TRUE WHERE id = $1",
                    )
                    .bind(item.id)
                    .execute(pool)
                    .await;
                    return Ok(InboundResult {
                        accepted: true,
                        command: Some(cmd),
                        reply: format!(
                            "[{}] High-risk action ({}): {}. Reply `confirm {}` to proceed.",
                            item.code, item.item_kind, item.title, item.code
                        ),
                    });
                }
                if let Some(cb) = on_triage {
                    cb(ws_id, item.clone(), true).await?;
                }
                let _ = sqlx::query(
                    "UPDATE messaging_bridge_triage_codes SET resolved_at = now() WHERE id = $1",
                )
                .bind(item.id)
                .execute(pool)
                .await;
                Ok(InboundResult {
                    accepted: true,
                    command: Some(cmd),
                    reply: format!("Approved [{}]: {}.", item.code, item.title),
                })
            }
            CommandKind::Confirm => {
                if let Some(cb) = on_triage {
                    cb(ws_id, item.clone(), true).await?;
                }
                let _ = sqlx::query(
                    "UPDATE messaging_bridge_triage_codes
                     SET resolved_at = now(), pending_confirm = FALSE
                     WHERE id = $1",
                )
                .bind(item.id)
                .execute(pool)
                .await;
                Ok(InboundResult {
                    accepted: true,
                    command: Some(cmd),
                    reply: format!("Confirmed & approved [{}]: {}.", item.code, item.title),
                })
            }
            CommandKind::Reject => {
                if let Some(cb) = on_triage {
                    cb(ws_id, item.clone(), false).await?;
                }
                let _ = sqlx::query(
                    "UPDATE messaging_bridge_triage_codes SET resolved_at = now() WHERE id = $1",
                )
                .bind(item.id)
                .execute(pool)
                .await;
                Ok(InboundResult {
                    accepted: true,
                    command: Some(cmd),
                    reply: format!("Rejected [{}]: {}.", item.code, item.title),
                })
            }
            CommandKind::Snooze => {
                let dur = cmd.duration.unwrap_or(Duration::from_secs(3600));
                let until = self.current_time()
                    + chrono::Duration::from_std(dur).unwrap_or_else(|_| chrono::Duration::hours(1));
                let _ = sqlx::query(
                    "UPDATE messaging_bridge_triage_codes SET snoozed_until = $2 WHERE id = $1",
                )
                .bind(item.id)
                .bind(until)
                .execute(pool)
                .await;
                Ok(InboundResult {
                    accepted: true,
                    command: Some(cmd),
                    reply: format!(
                        "Snoozed [{}] until {}.",
                        item.code,
                        until.format("%d %b %y %H:%M UTC")
                    ),
                })
            }
            _ => Ok(InboundResult {
                accepted: true,
                command: Some(cmd),
                reply: String::new(),
            }),
        }
    }

    /// Sends a secret-scrubbed, rate-limited alert to the first allowlisted
    /// recipient on the configured transport.
    pub async fn send_notification(
        &self,
        ws_id: Uuid,
        title: &str,
        body: &str,
        bypass_quiet_hours: bool,
    ) -> Result<ExternalMessageId, AppError> {
        let cfg = self.get_config(ws_id).await?;
        if !cfg.enabled {
            return Err(AppError::conflict("messaging bridge is disabled"));
        }
        if cfg.allowlisted_senders.is_empty() {
            return Err(AppError::conflict("no allowlisted recipient configured"));
        }
        let now = self.current_time();
        if !bypass_quiet_hours
            && cfg.quiet_hours_enabled
            && in_quiet_hours(now, &cfg.quiet_hours_start, &cfg.quiet_hours_end)
        {
            return Err(AppError::conflict("suppressed by quiet hours"));
        }
        if !self.allow_rate(ws_id, now) {
            return Err(AppError::conflict(
                "rate limit exceeded for channel notifications",
            ));
        }

        let payload = AlertPayload {
            recipient: cfg.allowlisted_senders[0].clone(),
            title: scrub_secrets(title),
            body: scrub_secrets(body),
            triage_code: String::new(),
            high_risk: false,
        };
        let tr = self
            .transport(&cfg.transport)
            .ok_or_else(|| AppError::internal("no transport available"))?;
        let send_res = tr.send_alert(payload.clone()).await;
        let (ext_id, status) = match &send_res {
            Ok(id) => (id.clone(), "sent"),
            Err(_) => (String::new(), "failed"),
        };

        if let Some(ref pool) = self.pool {
            let _ = sqlx::query(
                "INSERT INTO messaging_bridge_messages
                    (workspace_id, direction, transport, sender, body, external_id, status)
                 VALUES ($1, 'outbound', $2, $3, $4, $5, $6)",
            )
            .bind(ws_id)
            .bind(tr.name())
            .bind(&payload.recipient)
            .bind(format_alert_text(&payload))
            .bind(&ext_id)
            .bind(status)
            .execute(pool)
            .await;
        }
        send_res.map_err(AppError::internal)
    }

    pub async fn send_test_alert(&self, ws_id: Uuid) -> Result<ExternalMessageId, AppError> {
        self.send_notification(
            ws_id,
            "Vesper Test Alert",
            "Messaging Bridge is connected and ready for Needs You triage.",
            true,
        )
        .await
    }

    fn allow_rate(&self, ws_id: Uuid, now: DateTime<Utc>) -> bool {
        let Ok(mut guard) = self.sent_times.lock() else {
            return true;
        };
        let cutoff = now - chrono::Duration::hours(1);
        let entry = guard.entry(ws_id).or_default();
        entry.retain(|ts| *ts > cutoff);
        if entry.len() >= MAX_NOTIFICATIONS_PER_HOUR {
            return false;
        }
        entry.push(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::msgbridge::bridge::PolledMessage;
    use crate::msgbridge::security::Coalescer;
    use chrono::TimeZone;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FakeTransport {
        name: String,
        sent: Mutex<Vec<AlertPayload>>,
    }

    impl FakeTransport {
        fn new(name: &str) -> Arc<Self> {
            Arc::new(Self {
                name: name.to_string(),
                sent: Mutex::new(Vec::new()),
            })
        }

        fn sent(&self) -> Vec<AlertPayload> {
            self.sent.lock().unwrap().clone()
        }
    }

    impl Transport for FakeTransport {
        fn name(&self) -> &str {
            &self.name
        }

        fn send_alert(
            &self,
            payload: AlertPayload,
        ) -> Pin<Box<dyn Future<Output = Result<ExternalMessageId, String>> + Send + '_>> {
            self.sent.lock().unwrap().push(payload);
            Box::pin(async { Ok("fake-1".to_string()) })
        }

        fn receive(
            &self,
        ) -> Pin<
            Box<
                dyn Future<Output = Result<tokio::sync::mpsc::Receiver<InboundMessage>, String>>
                    + Send
                    + '_,
            >,
        > {
            Box::pin(async {
                let (_tx, rx) = tokio::sync::mpsc::channel(1);
                Ok(rx)
            })
        }

        fn health(&self) -> TransportHealth {
            TransportHealth {
                name: self.name.clone(),
                available: true,
                status: "ready".to_string(),
                detail: String::new(),
            }
        }
    }

    #[test]
    fn parse_inbound_commands() {
        let cases = [
            ("pending", CommandKind::Pending, "", "", "", ""),
            ("list", CommandKind::Pending, "", "", "", ""),
            ("approve a14k", CommandKind::Approve, "A14K", "", "", ""),
            ("confirm B07Z", CommandKind::Confirm, "B07Z", "", "", ""),
            ("reject [c92x]", CommandKind::Reject, "C92X", "", "", ""),
            ("snooze A14K 2h", CommandKind::Snooze, "A14K", "", "", ""),
            (
                "#vesper @Judy check the build",
                CommandKind::Chat,
                "",
                "vesper",
                "Judy",
                "check the build",
            ),
            (
                "@Iris summarize today",
                CommandKind::Chat,
                "",
                "",
                "Iris",
                "summarize today",
            ),
            ("hello there", CommandKind::Chat, "", "", "", "hello there"),
        ];
        for (input, kind, code, space, persona, prompt) in cases {
            let got = parse_inbound(input);
            assert_eq!(got.kind, kind, "input={input}");
            assert_eq!(got.code, code, "input={input}");
            assert_eq!(got.space_slug, space, "input={input}");
            assert_eq!(got.persona, persona, "input={input}");
            assert_eq!(got.prompt_text, prompt, "input={input}");
        }
    }

    #[test]
    fn scrub_secrets_redacts_tokens() {
        let input = concat!(
            "Push failed with Bearer eyJhbGciOiJIUzI1NiJ9.abcdef123456 and ",
            "ghp",
            "_1234567890abcdefghij123456 and password=supersecretvalue"
        );
        let out = scrub_secrets(input);
        for leak in ["eyJhbGciOiJIUzI1NiJ9", "ghp_1234567890", "supersecretvalue"] {
            assert!(!out.contains(leak), "leaked {leak} in {out}");
        }
        assert!(out.contains("[REDACTED]"));
    }

    #[test]
    fn allowlist_quiet_hours_and_coalescer() {
        let allow = ["+1 (555) 123-4567", "liam@example.com"];
        assert!(is_allowlisted("+15551234567", &allow));
        assert!(is_allowlisted("LIAM@example.com", &allow));
        assert!(!is_allowlisted("+15559999999", &allow));

        let night = Utc.with_ymd_and_hms(2026, 12, 2, 23, 30, 0).unwrap();
        let day = Utc.with_ymd_and_hms(2026, 12, 2, 14, 0, 0).unwrap();
        assert!(in_quiet_hours(night, "22:00", "07:00"));
        assert!(!in_quiet_hours(day, "22:00", "07:00"));

        let c = Coalescer::new(Duration::from_secs(45));
        let t0 = Utc.with_ymd_and_hms(2026, 12, 2, 12, 0, 0).unwrap();
        c.add(
            AlertPayload {
                recipient: "+15551234567".to_string(),
                triage_code: "A14K".to_string(),
                title: "Push PR".to_string(),
                ..AlertPayload::default()
            },
            t0,
        );
        c.add(
            AlertPayload {
                recipient: "+15551234567".to_string(),
                triage_code: "B07Z".to_string(),
                title: "Mail draft".to_string(),
                ..AlertPayload::default()
            },
            t0 + chrono::Duration::seconds(10),
        );
        assert!(c.flush(t0 + chrono::Duration::seconds(20), false).is_none());
        let digest = c
            .flush(t0 + chrono::Duration::seconds(50), false)
            .expect("digest");
        assert!(digest.title.contains("2 updates"));
        assert!(digest.body.contains("A14K"));
        assert!(digest.body.contains("B07Z"));
    }

    #[tokio::test]
    async fn imessage_adapter_receive_polls_and_advances_row_id() {
        let adapter = IMessageAdapter {
            platform_override: Some("darwin".to_string()),
            poll_interval: Some(Duration::from_millis(10)),
            poll_messages: Some(Arc::new(|since_row_id| {
                Box::pin(async move {
                    if since_row_id == 0 {
                        Ok(vec![PolledMessage {
                            row_id: 101,
                            sender: "+15551234567".to_string(),
                            body: "pending".to_string(),
                            received_at: Some(Utc::now()),
                        }])
                    } else {
                        Ok(Vec::new())
                    }
                })
            })),
            ..IMessageAdapter::default()
        };

        let mut rx = adapter.receive().await.unwrap();
        let msg = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("timeout")
            .expect("message");
        assert_eq!(msg.transport, "imessage");
        assert_eq!(msg.sender, "+15551234567");
        assert_eq!(msg.body, "pending");
        assert_eq!(msg.external_id, "imsg-row-101");
    }

    #[tokio::test]
    async fn notify_needs_you_assigns_code_without_pool() {
        let svc = Service::new(None, Vec::new());
        let (item, sent, send_err) = svc
            .notify_needs_you(
                Uuid::new_v4(),
                "approval",
                "req-1",
                "Push branch feat/demo",
                true,
            )
            .await
            .unwrap();
        assert_eq!(item.code.len(), 4);
        assert!(item.high_risk);
        assert!(!sent);
        assert!(send_err.is_some());
    }

    #[tokio::test]
    async fn service_db_lifecycle_and_high_risk_confirm() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let ws_id: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name) VALUES ('msgbridge-test', 'MsgBridge Test') RETURNING id",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();

        let fake = FakeTransport::new("imessage");
        let svc = Service::new(Some(db.pool.clone()), vec![fake.clone()]);
        svc.set_clock(|| Utc.with_ymd_and_hms(2026, 12, 2, 14, 0, 0).unwrap());

        svc.update_config(Config {
            workspace_id: ws_id,
            enabled: true,
            transport: "imessage".to_string(),
            allowlisted_senders: vec!["+1 555-000-1111".to_string()],
            default_space_id: None,
            quiet_hours_enabled: true,
            quiet_hours_start: "22:00".to_string(),
            quiet_hours_end: "07:00".to_string(),
            coalesce_window_sec: 45,
            high_risk_confirm: true,
            updated_at: Utc::now(),
        })
        .await
        .unwrap();

        // Non-allowlisted sender is silently dropped.
        let drop_res = svc
            .handle_inbound(
                ws_id,
                &InboundMessage {
                    transport: "imessage".to_string(),
                    sender: "+15559998888".to_string(),
                    body: "pending".to_string(),
                    external_id: String::new(),
                    received_at: Utc::now(),
                },
            )
            .await
            .unwrap();
        assert!(!drop_res.accepted);

        // High-risk 2-step confirm flow.
        let item = svc
            .assign_triage_code(
                ws_id,
                "request_push",
                "push-123",
                "Push feat/bridge to origin",
                true,
            )
            .await
            .unwrap();
        let approved_count = Arc::new(AtomicUsize::new(0));
        let ac_clone = Arc::clone(&approved_count);
        let expected_code = item.code.clone();
        svc.set_callbacks(
            Some(Arc::new(move |_ws, got, approve| {
                let ac = Arc::clone(&ac_clone);
                let code = expected_code.clone();
                Box::pin(async move {
                    if approve && got.code == code {
                        ac.fetch_add(1, Ordering::SeqCst);
                    }
                    Ok(())
                })
            })),
            None,
        );

        let res1 = svc
            .handle_inbound(
                ws_id,
                &InboundMessage {
                    transport: "imessage".to_string(),
                    sender: "+15550001111".to_string(),
                    body: format!("approve {}", item.code),
                    external_id: String::new(),
                    received_at: Utc::now(),
                },
            )
            .await
            .unwrap();
        assert!(res1.accepted);
        assert!(res1.reply.contains(&format!("confirm {}", item.code)));
        assert_eq!(approved_count.load(Ordering::SeqCst), 0);

        let res2 = svc
            .handle_inbound(
                ws_id,
                &InboundMessage {
                    transport: "imessage".to_string(),
                    sender: "+15550001111".to_string(),
                    body: format!("confirm {}", item.code),
                    external_id: String::new(),
                    received_at: Utc::now(),
                },
            )
            .await
            .unwrap();
        assert!(res2.accepted);
        assert_eq!(approved_count.load(Ordering::SeqCst), 1);

        // Outbound notification scrubs secrets.
        svc.send_notification(
            ws_id,
            "Alert",
            concat!("Token ghp", "_1234567890abcdefghij123456"),
            false,
        )
        .await
        .unwrap();
        let sent = fake.sent();
        assert_eq!(sent.len(), 1);
        assert!(!sent[0].body.contains("ghp_"));
    }

    #[tokio::test]
    async fn sync_needs_you_queries_real_approvals_and_skill_proposals() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let ws_id: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name) VALUES ('mb-sync', 'MB Sync') RETURNING id",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let user_id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (workspace_id, email, name, initials, password_hash)
             VALUES ($1, 'mb@example.com', 'MB User', 'MU', 'hash') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let agent_id: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle)
             VALUES ($1, 'Bridge Agent', 'bridge-agent') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let chat_id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model)
             VALUES ($1, 'Bridge Chat', $2, $3, 'codex', 'test') RETURNING id",
        )
        .bind(ws_id)
        .bind(user_id)
        .bind(agent_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let run_id: Uuid = sqlx::query_scalar(
            "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose)
             VALUES ($1, $2, 'managed', 'running', '{}'::jsonb, 'codex', 'test', 'chat') RETURNING id",
        )
        .bind(ws_id)
        .bind(agent_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let approval_id: Uuid = sqlx::query_scalar(
            "INSERT INTO approval_requests (workspace_id, run_id, chat_id, agent_id, scope, action_summary, state)
             VALUES ($1, $2, $3, $4, 'git:push', 'Push fix/sql-guardrails', 'pending') RETURNING id",
        )
        .bind(ws_id)
        .bind(run_id)
        .bind(chat_id)
        .bind(agent_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let skill_prop_id: Uuid = sqlx::query_scalar(
            "INSERT INTO skill_proposals (workspace_id, scope, target_id, name, description, body, guard_status, status)
             VALUES ($1, 'global', 'default', 'pr-rigor', 'PR rigor', 'body', 'clean', 'pending') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();

        let tr = FakeTransport::new("imessage");
        let svc = Service::new(Some(db.pool.clone()), vec![tr.clone()]);
        svc.set_clock(|| Utc.with_ymd_and_hms(2026, 12, 3, 14, 0, 0).unwrap());

        svc.update_config(Config {
            workspace_id: ws_id,
            enabled: true,
            transport: "imessage".to_string(),
            allowlisted_senders: vec!["+15551234567".to_string()],
            default_space_id: None,
            quiet_hours_enabled: false,
            quiet_hours_start: "22:00".to_string(),
            quiet_hours_end: "07:00".to_string(),
            coalesce_window_sec: 45,
            high_risk_confirm: true,
            updated_at: Utc::now(),
        })
        .await
        .unwrap();

        svc.sync_needs_you().await.unwrap();

        let items = svc.list_pending_triage(ws_id).await.unwrap();
        assert_eq!(items.len(), 2);
        let ap = items.iter().find(|it| it.item_kind == "approval").unwrap();
        assert_eq!(ap.item_id, approval_id.to_string());
        assert!(ap.high_risk);
        let sp = items
            .iter()
            .find(|it| it.item_kind == "skill_proposal")
            .unwrap();
        assert_eq!(sp.item_id, skill_prop_id.to_string());
        assert!(!sp.high_risk);
        assert_eq!(tr.sent().len(), 2);
    }
}
