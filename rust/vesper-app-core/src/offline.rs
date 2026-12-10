//! Async offline-first mutation worker backed by `vesper-client`'s
//! `OqOfflineQueue` and `vesper-transport`'s `VesperHttpClient`.

use std::sync::Arc;

use serde_json::{Value, json};
use uuid::Uuid;
use vesper_client::store::query_offline::{
    OqActionKind, OqActionRecord, OqFlushDecision, OqOfflineQueue, oq_classify_http_flush_error,
    oq_should_queue_http_status,
};
use vesper_transport::{Method, TransportError, VesperHttpClient};

use crate::error::{AppCoreError, Result};
use crate::query::unix_now_ms;

/// Outcome of an offline-capable mutation attempt.
#[derive(Debug, Clone, PartialEq)]
pub enum OfflineMutationOutcome {
    /// Sent live to the server and succeeded immediately.
    Sent(Value),
    /// Transient transport/server failure occurred; action was persisted in `OqOfflineQueue`.
    Queued(OqActionRecord),
}

/// Summary of one FIFO offline-queue flush pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlushReport {
    pub succeeded: usize,
    pub retried: usize,
    pub dropped: usize,
}

/// Executes offline-capable mutations and replays persisted `OqOfflineQueue`
/// actions in FIFO order upon reconnect.
#[derive(Clone)]
pub struct OfflineQueueWorker {
    http: VesperHttpClient,
    queue: Arc<OqOfflineQueue>,
}

impl OfflineQueueWorker {
    pub fn new(http: VesperHttpClient, queue: Arc<OqOfflineQueue>) -> Self {
        Self { http, queue }
    }

    pub fn queue(&self) -> &Arc<OqOfflineQueue> {
        &self.queue
    }

    pub fn pending_count(&self) -> u64 {
        self.queue.count()
    }

    pub fn list_pending(&self) -> Vec<OqActionRecord> {
        self.queue.list()
    }

    /// Sends a quick capture live or queues it in `OqOfflineQueue` when offline
    /// or facing a retryable server error (`429` / `5xx`).
    pub async fn send_or_queue_quick_capture(&self, text: &str) -> Result<OfflineMutationOutcome> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(AppCoreError::InvalidPayload(
                "quick capture text cannot be empty".to_string(),
            ));
        }
        let body = json!({ "content": trimmed });
        match self
            .http
            .request_json::<Value>(Method::POST, "/api/v1/knowledge/capture", Some(&body), &[])
            .await
        {
            Ok(resp) => Ok(OfflineMutationOutcome::Sent(resp)),
            Err(err) if should_queue_transport_error(&err) => {
                let id = Uuid::new_v4().to_string();
                let rec = self
                    .queue
                    .enqueue_quick_capture(id, trimmed.to_string(), unix_now_ms())?
                    .ok_or_else(|| {
                        AppCoreError::InvalidPayload("quick capture text cannot be empty".into())
                    })?;
                Ok(OfflineMutationOutcome::Queued(rec))
            }
            Err(err) => Err(err.into()),
        }
    }

    /// Sends a chat message live or queues it as a `ChatDraft` when offline or
    /// facing a retryable server error (`429` / `5xx`).
    pub async fn send_or_queue_chat_message(
        &self,
        chat_id: &str,
        body_md: &str,
    ) -> Result<OfflineMutationOutcome> {
        let trimmed = body_md.trim();
        if trimmed.is_empty() {
            return Err(AppCoreError::InvalidPayload(
                "chat message body cannot be empty".to_string(),
            ));
        }
        let path = format!("/api/v1/chats/{chat_id}/messages");
        let body = json!({ "body_md": trimmed });
        match self
            .http
            .request_json::<Value>(Method::POST, &path, Some(&body), &[])
            .await
        {
            Ok(resp) => Ok(OfflineMutationOutcome::Sent(resp)),
            Err(err) if should_queue_transport_error(&err) => {
                let id = Uuid::new_v4().to_string();
                let rec = self
                    .queue
                    .enqueue_chat_draft(
                        id,
                        chat_id.to_string(),
                        trimmed.to_string(),
                        unix_now_ms(),
                    )?
                    .ok_or_else(|| {
                        AppCoreError::InvalidPayload("chat message body cannot be empty".into())
                    })?;
                Ok(OfflineMutationOutcome::Queued(rec))
            }
            Err(err) => Err(err.into()),
        }
    }

    /// Flushes queued offline actions in strict FIFO order.
    ///
    /// - Successful actions are removed (and if an action carried a `local_id`
    ///   and the server returned an `id`, dependent queued actions are rewritten
    ///   via [`OqOfflineQueue::rewrite_local_id`]).
    /// - Transient errors (`RetryLater`) mark retry and halt the pass so FIFO
    ///   ordering is preserved for subsequent actions.
    /// - Permanent 4xx errors (`DropPermanent`) remove the failing action so
    ///   later queued items are not head-of-line blocked.
    pub async fn flush_pending(&self) -> Result<FlushReport> {
        let mut report = FlushReport::default();

        while let Some(rec) = self.queue.peek() {
            let _ = self.queue.mark_flushing(rec.id.clone())?;
            match self.dispatch_record(&rec).await {
                Ok(server_id) => {
                    if let (Some(local_id), Some(sid)) = (rec.local_id.as_ref(), server_id)
                        && !local_id.is_empty()
                        && !sid.is_empty()
                    {
                        let _ = self.queue.rewrite_local_id(local_id.clone(), sid)?;
                    }
                    let _ = self.queue.remove(rec.id.clone())?;
                    report.succeeded += 1;
                }
                Err(err) => match classify_flush_error(&err) {
                    OqFlushDecision::RetryLater => {
                        let _ = self.queue.mark_retry(rec.id.clone(), err.to_string())?;
                        report.retried += 1;
                        break;
                    }
                    OqFlushDecision::DropPermanent => {
                        let _ = self.queue.remove(rec.id.clone())?;
                        report.dropped += 1;
                    }
                },
            }
        }

        Ok(report)
    }

    async fn dispatch_record(&self, rec: &OqActionRecord) -> Result<Option<String>> {
        match rec.kind {
            OqActionKind::QuickCapture => {
                let text = rec.text.as_deref().unwrap_or_default();
                let payload = json!({ "content": text });
                let val: Value = self
                    .http
                    .request_json(
                        Method::POST,
                        "/api/v1/knowledge/capture",
                        Some(&payload),
                        &[],
                    )
                    .await?;
                Ok(extract_server_id(&val))
            }
            OqActionKind::ChatDraft => {
                let chat_id = rec
                    .target_id
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| AppCoreError::InvalidPayload("missing chat target_id".into()))?;
                let text = rec.text.as_deref().unwrap_or_default();
                let path = format!("/api/v1/chats/{chat_id}/messages");
                let payload = json!({ "body_md": text });
                let val: Value = self
                    .http
                    .request_json(Method::POST, &path, Some(&payload), &[])
                    .await?;
                Ok(extract_server_id(&val))
            }
            OqActionKind::CreateCalendarEvent => {
                let payload = parse_payload(rec)?;
                let val: Value = self
                    .http
                    .request_json(Method::POST, "/api/v1/calendar/events", Some(&payload), &[])
                    .await?;
                Ok(extract_server_id(&val))
            }
            OqActionKind::UpdateCalendarEvent => {
                let target_id = require_target_id(rec, "calendar event")?;
                let payload = parse_payload(rec)?;
                let path = format!("/api/v1/calendar/events/{target_id}");
                let _: Value = self
                    .http
                    .request_json(Method::PATCH, &path, Some(&payload), &[])
                    .await?;
                Ok(None)
            }
            OqActionKind::DeleteCalendarEvent => {
                let target_id = require_target_id(rec, "calendar event")?;
                let path = format!("/api/v1/calendar/events/{target_id}");
                let _ = self
                    .http
                    .request_bytes(Method::DELETE, &path, Option::<&()>::None, &[])
                    .await?;
                Ok(None)
            }
            OqActionKind::CreateCalendarReminder => {
                let payload = parse_payload(rec)?;
                let val: Value = self
                    .http
                    .request_json(
                        Method::POST,
                        "/api/v1/calendar/reminders",
                        Some(&payload),
                        &[],
                    )
                    .await?;
                Ok(extract_server_id(&val))
            }
            OqActionKind::UpdateCalendarReminder => {
                let target_id = require_target_id(rec, "calendar reminder")?;
                let payload = parse_payload(rec)?;
                let path = format!("/api/v1/calendar/reminders/{target_id}");
                let _: Value = self
                    .http
                    .request_json(Method::PATCH, &path, Some(&payload), &[])
                    .await?;
                Ok(None)
            }
            OqActionKind::DeleteCalendarReminder => {
                let target_id = require_target_id(rec, "calendar reminder")?;
                let path = format!("/api/v1/calendar/reminders/{target_id}");
                let _ = self
                    .http
                    .request_bytes(Method::DELETE, &path, Option::<&()>::None, &[])
                    .await?;
                Ok(None)
            }
            OqActionKind::UpsertSavedPlace => {
                let payload = parse_payload(rec)?;
                let val: Value = self
                    .http
                    .request_json(Method::POST, "/api/v1/saved-places", Some(&payload), &[])
                    .await?;
                Ok(extract_server_id(&val))
            }
            OqActionKind::DeleteSavedPlace => {
                let target_id = require_target_id(rec, "saved place")?;
                let path = format!("/api/v1/saved-places/{target_id}");
                let _ = self
                    .http
                    .request_bytes(Method::DELETE, &path, Option::<&()>::None, &[])
                    .await?;
                Ok(None)
            }
        }
    }
}

fn require_target_id<'a>(rec: &'a OqActionRecord, label: &str) -> Result<&'a str> {
    rec.target_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppCoreError::InvalidPayload(format!("missing {label} target_id")))
}

fn parse_payload(rec: &OqActionRecord) -> Result<Value> {
    let raw = rec.payload_json.as_deref().unwrap_or("{}");
    Ok(serde_json::from_str(raw)?)
}

fn extract_server_id(val: &Value) -> Option<String> {
    val.get("id")
        .or_else(|| val.get("event").and_then(|o| o.get("id")))
        .or_else(|| val.get("reminder").and_then(|o| o.get("id")))
        .or_else(|| val.get("place").and_then(|o| o.get("id")))
        .or_else(|| val.get("message").and_then(|o| o.get("id")))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn should_queue_transport_error(err: &TransportError) -> bool {
    match err {
        TransportError::Network(_) => true,
        TransportError::HttpStatus { status, .. } => {
            u16::try_from(*status).is_ok_and(oq_should_queue_http_status)
        }
        _ => false,
    }
}

fn classify_flush_error(err: &AppCoreError) -> OqFlushDecision {
    match err {
        AppCoreError::Transport(TransportError::Network(_)) => OqFlushDecision::RetryLater,
        AppCoreError::Transport(TransportError::HttpStatus { status, .. }) => {
            match u16::try_from(*status) {
                Ok(code) => oq_classify_http_flush_error(code),
                Err(_) => OqFlushDecision::DropPermanent,
            }
        }
        AppCoreError::Transport(TransportError::Unauthorized { .. }) => OqFlushDecision::RetryLater,
        _ => OqFlushDecision::DropPermanent,
    }
}
