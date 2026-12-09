//! Pluggable Messaging Bridge transports (iMessage, Signal, and test fakes).
//! Ported from `server/internal/msgbridge/bridge.go`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

/// Identifies a message delivered by a messaging transport.
pub type ExternalMessageId = String;

/// An outbound alert sent to an allowlisted recipient.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertPayload {
    pub recipient: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub triage_code: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub high_risk: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// A message received from an external messaging transport.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboundMessage {
    pub transport: String,
    pub sender: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub external_id: ExternalMessageId,
    pub received_at: DateTime<Utc>,
}

/// Live availability of a Messaging Bridge adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportHealth {
    pub name: String,
    pub available: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// Pluggable Messaging Bridge transport implemented by iMessage, Signal, and test fakes.
pub trait Transport: Send + Sync {
    fn name(&self) -> &str;

    fn send_alert(
        &self,
        payload: AlertPayload,
    ) -> Pin<Box<dyn Future<Output = Result<ExternalMessageId, String>> + Send + '_>>;

    fn receive(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<mpsc::Receiver<InboundMessage>, String>> + Send + '_>>;

    fn health(&self) -> TransportHealth;
}

/// A single row read from an inbound message source (such as macOS `chat.db`).
#[derive(Debug, Clone)]
pub struct PolledMessage {
    pub row_id: i64,
    pub sender: String,
    pub body: String,
    pub received_at: Option<DateTime<Utc>>,
}

/// Hook for intercepting `osascript` / `sqlite3` commands in tests.
pub type ExecCommandFn = Arc<
    dyn Fn(String, Vec<String>) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send>>
        + Send
        + Sync,
>;

/// Hook for overriding the `chat.db` poller in tests.
pub type PollMessagesFn = Arc<
    dyn Fn(i64) -> Pin<Box<dyn Future<Output = Result<Vec<PolledMessage>, String>> + Send>>
        + Send
        + Sync,
>;

/// Delivers alerts via macOS Messages.app (`osascript`) on macOS and polls
/// `~/Library/Messages/chat.db` (read-only) for allowlisted inbound replies.
#[derive(Clone, Default)]
pub struct IMessageAdapter {
    pub exec_command: Option<ExecCommandFn>,
    pub platform_override: Option<String>,
    pub chat_db_path: Option<String>,
    pub poll_interval: Option<Duration>,
    pub poll_messages: Option<PollMessagesFn>,
}

impl IMessageAdapter {
    fn platform(&self) -> &str {
        if let Some(ref p) = self.platform_override
            && !p.is_empty()
        {
            return p.as_str();
        }
        if cfg!(target_os = "macos") {
            "darwin"
        } else {
            std::env::consts::OS
        }
    }

    fn resolved_chat_db_path(&self) -> Option<String> {
        if let Some(ref p) = self.chat_db_path
            && !p.trim().is_empty()
        {
            return Some(p.clone());
        }
        std::env::var("HOME")
            .ok()
            .filter(|h| !h.is_empty())
            .map(|h| format!("{h}/Library/Messages/chat.db"))
    }

    async fn run_cmd(&self, name: &str, args: Vec<String>) -> Result<Vec<u8>, String> {
        if let Some(ref exec) = self.exec_command {
            return exec(name.to_string(), args).await;
        }
        let output = tokio::process::Command::new(name)
            .args(&args)
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            let mut combined = output.stdout;
            combined.extend_from_slice(&output.stderr);
            return Err(format!(
                "exit {}: {}",
                output.status,
                String::from_utf8_lossy(&combined).trim()
            ));
        }
        Ok(output.stdout)
    }

    async fn chat_db_max_row_id(&self) -> Result<i64, String> {
        let Some(db_path) = self.resolved_chat_db_path() else {
            return Err("chat.db path unavailable".to_string());
        };
        let out = self
            .run_cmd(
                "sqlite3",
                vec![
                    "-readonly".to_string(),
                    db_path,
                    "SELECT COALESCE(MAX(ROWID), 0) FROM message;".to_string(),
                ],
            )
            .await?;
        let text = String::from_utf8_lossy(&out);
        Ok(text.trim().parse::<i64>().unwrap_or(0))
    }

    async fn poll_chat_db(&self, since_row_id: i64) -> Result<Vec<PolledMessage>, String> {
        let Some(db_path) = self.resolved_chat_db_path() else {
            return Err("chat.db path unavailable".to_string());
        };
        let query = format!(
            "SELECT m.ROWID, COALESCE(h.id, ''), REPLACE(COALESCE(m.text, ''), char(10), ' ') \
             FROM message m LEFT JOIN handle h ON m.handle_id = h.ROWID \
             WHERE m.ROWID > {since_row_id} AND m.is_from_me = 0 AND m.text IS NOT NULL AND m.text != '' \
             ORDER BY m.ROWID ASC LIMIT 50;"
        );
        let out = self
            .run_cmd(
                "sqlite3",
                vec![
                    "-readonly".to_string(),
                    "-separator".to_string(),
                    "\x1f".to_string(),
                    db_path,
                    query,
                ],
            )
            .await?;
        let text = String::from_utf8_lossy(&out);
        let mut res = Vec::new();
        for line in text.trim().lines() {
            if line.is_empty() {
                continue;
            }
            let mut parts = line.splitn(3, '\x1f');
            let (Some(id_s), Some(sender), Some(body)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let Ok(row_id) = id_s.trim().parse::<i64>() else {
                continue;
            };
            res.push(PolledMessage {
                row_id,
                sender: sender.trim().to_string(),
                body: body.trim().to_string(),
                received_at: Some(Utc::now()),
            });
        }
        Ok(res)
    }
}

impl Transport for IMessageAdapter {
    fn name(&self) -> &str {
        "imessage"
    }

    fn health(&self) -> TransportHealth {
        if self.platform() != "darwin" {
            return TransportHealth {
                name: self.name().to_string(),
                available: false,
                status: "macos_only".to_string(),
                detail: "iMessage host helper requires Vesper.app running on macOS.".to_string(),
            };
        }
        TransportHealth {
            name: self.name().to_string(),
            available: true,
            status: "ready".to_string(),
            detail: "macOS Messages.app host helper active while Mac is awake.".to_string(),
        }
    }

    fn send_alert(
        &self,
        payload: AlertPayload,
    ) -> Pin<Box<dyn Future<Output = Result<ExternalMessageId, String>> + Send + '_>> {
        Box::pin(async move {
            if self.platform() != "darwin" {
                return Err("imessage transport is only available on macOS".to_string());
            }
            let recipient = payload.recipient.trim();
            if recipient.is_empty() {
                return Err("imessage recipient is required".to_string());
            }
            let text = format_alert_text(&payload);
            let script = r#"on run argv
	set targetHandle to item 1 of argv
	set msgBody to item 2 of argv
	tell application "Messages"
		set targetService to 1st account whose service type = iMessage
		set targetBuddy to participant targetHandle of targetService
		send msgBody to targetBuddy
	end tell
end run"#;
            self.run_cmd(
                "osascript",
                vec![
                    "-e".to_string(),
                    script.to_string(),
                    recipient.to_string(),
                    text,
                ],
            )
            .await
            .map_err(|e| format!("osascript send iMessage: {e}"))?;
            let nanos = Utc::now().timestamp_nanos_opt().unwrap_or(0);
            Ok(format!("imsg-{nanos}"))
        })
    }

    fn receive(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<mpsc::Receiver<InboundMessage>, String>> + Send + '_>>
    {
        let adapter = self.clone();
        Box::pin(async move {
            let (tx, rx) = mpsc::channel(16);
            if adapter.poll_messages.is_none() && adapter.platform() != "darwin" {
                return Ok(rx);
            }
            let interval = adapter
                .poll_interval
                .filter(|d| !d.is_zero())
                .unwrap_or(Duration::from_secs(3));
            let seed_high_water = adapter.poll_messages.is_none();

            tokio::spawn(async move {
                let mut last_row_id = if seed_high_water {
                    adapter.chat_db_max_row_id().await.unwrap_or(0)
                } else {
                    0
                };
                let mut ticker = tokio::time::interval(interval);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                // Consume the immediate first tick so polling starts after one interval,
                // or tick immediately if poll_messages is a fast test fake.
                if seed_high_water {
                    ticker.tick().await;
                }
                loop {
                    tokio::select! {
                        _ = tx.closed() => return,
                        _ = ticker.tick() => {
                            let msgs = match &adapter.poll_messages {
                                Some(poll) => poll(last_row_id).await,
                                None => adapter.poll_chat_db(last_row_id).await,
                            };
                            let Ok(msgs) = msgs else {
                                continue;
                            };
                            for m in msgs {
                                if m.row_id > last_row_id {
                                    last_row_id = m.row_id;
                                }
                                let body = m.body.trim();
                                let sender = m.sender.trim();
                                if body.is_empty() || sender.is_empty() {
                                    continue;
                                }
                                let ts = m.received_at.unwrap_or_else(Utc::now);
                                if tx
                                    .send(InboundMessage {
                                        transport: "imessage".to_string(),
                                        sender: sender.to_string(),
                                        body: body.to_string(),
                                        external_id: format!("imsg-row-{}", m.row_id),
                                        received_at: ts,
                                    })
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                            }
                        }
                    }
                }
            });
            Ok(rx)
        })
    }
}

/// Pluggable `signal-cli` JSON-RPC adapter behind the same [`Transport`] interface.
#[derive(Debug, Clone, Default)]
pub struct SignalAdapter {
    pub rpc_url: String,
}

impl Transport for SignalAdapter {
    fn name(&self) -> &str {
        "signal"
    }

    fn health(&self) -> TransportHealth {
        if self.rpc_url.trim().is_empty() {
            return TransportHealth {
                name: self.name().to_string(),
                available: false,
                status: "unconfigured".to_string(),
                detail: "Configure signal-cli JSON-RPC URL to enable Signal bridge.".to_string(),
            };
        }
        TransportHealth {
            name: self.name().to_string(),
            available: true,
            status: "configured".to_string(),
            detail: "signal-cli JSON-RPC endpoint configured.".to_string(),
        }
    }

    fn send_alert(
        &self,
        _payload: AlertPayload,
    ) -> Pin<Box<dyn Future<Output = Result<ExternalMessageId, String>> + Send + '_>> {
        let configured = !self.rpc_url.trim().is_empty();
        Box::pin(async move {
            if !configured {
                return Err("signal transport is not configured".to_string());
            }
            Err("signal-cli JSON-RPC delivery is not yet connected in this build".to_string())
        })
    }

    fn receive(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<mpsc::Receiver<InboundMessage>, String>> + Send + '_>>
    {
        Box::pin(async move {
            let (_tx, rx) = mpsc::channel(1);
            Ok(rx)
        })
    }
}

/// Formats an [`AlertPayload`] into the plain-text outbound message body.
pub fn format_alert_text(p: &AlertPayload) -> String {
    let mut out = String::new();
    if !p.triage_code.is_empty() {
        out.push('[');
        out.push_str(&p.triage_code);
        out.push_str("] ");
    }
    if !p.title.is_empty() {
        out.push_str(&p.title);
        if !p.body.is_empty() {
            out.push('\n');
        }
    }
    out.push_str(&p.body);
    out.trim().to_string()
}
