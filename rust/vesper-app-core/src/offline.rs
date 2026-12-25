//! Async offline-first mutation worker backed by `vesper-client`'s
//! `OqOfflineQueue` and `vesper-transport`'s `VesperHttpClient`.

use std::sync::Arc;

use serde_json::Value;
use vesper_client_store::query_offline::{
    OqActionRecord, OqFlushDecision, OqOfflineQueue, oq_build_replay_request,
    oq_classify_http_flush_error, oq_extract_created_id,
};
use vesper_transport::{Method, TransportError, VesperHttpClient};

use crate::error::{AppCoreError, Result};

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
        let planned = oq_build_replay_request(rec.clone());
        if planned.skip {
            return Ok(None);
        }
        let method = Method::from_bytes(planned.method.as_bytes()).unwrap_or(Method::POST);
        let body: Option<Value> = match planned.body_json {
            Some(raw) => Some(serde_json::from_str(&raw)?),
            None => None,
        };
        let bytes = self
            .http
            .request_bytes(method, &planned.path, body.as_ref(), &[])
            .await?;
        Ok(oq_extract_created_id(bytes))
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
