//! Background Needs You dispatcher and inbound transport listener loop.
//! Ported from `server/internal/msgbridge/loop.go`.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use uuid::Uuid;
use vesper_core::error::AppError;

use super::bridge::{AlertPayload, InboundMessage, Transport};
use super::security::scrub_secrets;
use super::service::{Service, TriageItem};

const DEFAULT_NEEDS_YOU_POLL_INTERVAL: Duration = Duration::from_secs(15);

impl Service {
    /// Idempotently assigns a Crockford triage code for a Needs You item and
    /// dispatches an outbound alert to the workspace's configured bridge
    /// transport. Returns `(item, sent, send_error)`.
    pub async fn notify_needs_you(
        &self,
        ws_id: Uuid,
        item_kind: &str,
        item_id: &str,
        title: &str,
        high_risk: bool,
    ) -> Result<(TriageItem, bool, Option<String>), AppError> {
        if let Some(ref pool) = self.pool {
            let existing: Option<TriageItem> = sqlx::query_as(
                "SELECT id, workspace_id, code, item_kind, item_id, title, high_risk,
                        pending_confirm, snoozed_until, resolved_at, created_at
                 FROM messaging_bridge_triage_codes
                 WHERE workspace_id = $1 AND item_kind = $2 AND item_id = $3 AND resolved_at IS NULL
                 LIMIT 1",
            )
            .bind(ws_id)
            .bind(item_kind)
            .bind(item_id)
            .fetch_optional(pool)
            .await
            .map_err(AppError::internal)?;
            if let Some(item) = existing {
                return Ok((item, false, None));
            }
        }

        let item = self
            .assign_triage_code(ws_id, item_kind, item_id, title, high_risk)
            .await?;

        let mut body = format!("[{}] {}", item.code, item.title);
        if high_risk {
            body.push_str(&format!(
                "\nHigh-risk action. Reply `approve {}` then `confirm {}` or `reject {}`.",
                item.code, item.code, item.code
            ));
        } else {
            body.push_str(&format!(
                "\nReply `approve {}`, `reject {}`, or `snooze {} 1h`.",
                item.code, item.code, item.code
            ));
        }

        match self
            .send_notification(ws_id, &format!("Needs You ({item_kind})"), &body, false)
            .await
        {
            Ok(_) => Ok((item, true, None)),
            Err(e) => Ok((item, false, Some(e.to_string()))),
        }
    }

    /// Runs background inbound transport listeners and the Needs You outbound
    /// dispatcher loop until `shutdown` signals `true`.
    pub async fn start(self: Arc<Self>, mut shutdown: watch::Receiver<bool>) {
        for tr in self.all_transports() {
            if let Ok(rx) = tr.receive().await {
                let svc = Arc::clone(&self);
                let sub_shutdown = shutdown.clone();
                tokio::spawn(async move {
                    svc.consume_inbound(tr, rx, sub_shutdown).await;
                });
            }
        }

        let mut ticker = tokio::time::interval(DEFAULT_NEEDS_YOU_POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;
        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        return;
                    }
                }
                _ = ticker.tick() => {
                    let _ = self.sync_needs_you().await;
                }
            }
        }
    }

    async fn consume_inbound(
        &self,
        tr: Arc<dyn Transport>,
        mut rx: mpsc::Receiver<InboundMessage>,
        mut shutdown: watch::Receiver<bool>,
    ) {
        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        return;
                    }
                }
                maybe_msg = rx.recv() => {
                    let Some(msg) = maybe_msg else {
                        return;
                    };
                    let Ok(ws_ids) = self.enabled_workspaces_for_transport(tr.name()).await else {
                        continue;
                    };
                    for ws_id in ws_ids {
                        let Ok(res) = self.handle_inbound(ws_id, &msg).await else {
                            continue;
                        };
                        if !res.accepted || res.reply.trim().is_empty() {
                            continue;
                        }
                        let _ = tr
                            .send_alert(AlertPayload {
                                recipient: msg.sender.clone(),
                                title: String::new(),
                                body: scrub_secrets(&res.reply),
                                triage_code: String::new(),
                                high_risk: false,
                            })
                            .await;
                    }
                }
            }
        }
    }

    async fn enabled_workspaces_for_transport(
        &self,
        transport: &str,
    ) -> Result<Vec<Uuid>, AppError> {
        let Some(ref pool) = self.pool else {
            return Ok(Vec::new());
        };
        sqlx::query_scalar::<_, Uuid>(
            "SELECT workspace_id FROM messaging_bridge_configs
             WHERE enabled = TRUE AND transport = $1",
        )
        .bind(transport)
        .fetch_all(pool)
        .await
        .map_err(AppError::internal)
    }

    /// Scans enabled workspaces for pending approvals and skill proposals that
    /// have not yet been assigned a triage code and dispatches alerts.
    pub async fn sync_needs_you(&self) -> Result<(), AppError> {
        let Some(ref pool) = self.pool else {
            return Ok(());
        };
        let ws_ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT workspace_id FROM messaging_bridge_configs
             WHERE enabled = TRUE AND cardinality(allowlisted_senders) > 0",
        )
        .fetch_all(pool)
        .await
        .map_err(AppError::internal)?;

        for ws_id in ws_ids {
            self.sync_workspace_approvals(ws_id).await?;
            self.sync_workspace_skill_proposals(ws_id).await?;
        }
        Ok(())
    }

    async fn sync_workspace_approvals(&self, ws_id: Uuid) -> Result<(), AppError> {
        let Some(ref pool) = self.pool else {
            return Ok(());
        };
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT a.id::text, COALESCE(NULLIF(a.action_summary, ''), 'Approval requested'), a.scope
             FROM approval_requests a
             WHERE a.workspace_id = $1 AND a.state = 'pending'
               AND NOT EXISTS (
                 SELECT 1 FROM messaging_bridge_triage_codes t
                 WHERE t.workspace_id = a.workspace_id
                   AND t.item_kind = 'approval'
                   AND t.item_id = a.id::text
                   AND t.resolved_at IS NULL
               )
             ORDER BY a.created_at ASC
             LIMIT 20",
        )
        .bind(ws_id)
        .fetch_all(pool)
        .await
        .map_err(AppError::internal)?;

        for (id, summary, scope) in rows {
            let lower = scope.to_ascii_lowercase();
            let high_risk =
                lower.contains("push") || lower.contains("delete") || lower.contains("write");
            let _ = self
                .notify_needs_you(ws_id, "approval", &id, &summary, high_risk)
                .await;
        }
        Ok(())
    }

    async fn sync_workspace_skill_proposals(&self, ws_id: Uuid) -> Result<(), AppError> {
        let Some(ref pool) = self.pool else {
            return Ok(());
        };
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT p.id::text, p.name, p.scope
             FROM skill_proposals p
             WHERE p.workspace_id = $1 AND p.status = 'pending' AND p.guard_status = 'clean'
               AND NOT EXISTS (
                 SELECT 1 FROM messaging_bridge_triage_codes t
                 WHERE t.workspace_id = p.workspace_id
                   AND t.item_kind = 'skill_proposal'
                   AND t.item_id = p.id::text
                   AND t.resolved_at IS NULL
               )
             ORDER BY p.created_at ASC
             LIMIT 20",
        )
        .bind(ws_id)
        .fetch_all(pool)
        .await
        .map_err(AppError::internal)?;

        for (id, name, scope) in rows {
            let _ = self
                .notify_needs_you(
                    ws_id,
                    "skill_proposal",
                    &id,
                    &format!("Skill proposal: {name} ({scope})"),
                    false,
                )
                .await;
        }
        Ok(())
    }
}
