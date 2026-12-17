//! Streaming `/events` SSE client wired to `vesper_client_store::sse_monitors::sse`
//! with automatic reconnect backoff and `Last-Event-ID` cursor replay.

use std::{sync::Arc, time::Duration};

use futures_util::StreamExt;
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::sleep;
use vesper_client_api::client::api_auth_header;
use vesper_client_store::sse_monitors::sse::{
    SeReconnectPolicy, SeReconnectState, SeServerEvent, se_reconnect_on_connected,
    se_reconnect_on_disconnected, se_sse_parser_new, se_sse_parser_push_chunk,
};

use crate::http::VesperHttpClient;

/// Configuration for the SSE reconnect loop.
#[derive(Debug, Clone)]
pub struct SseConfig {
    pub path: String,
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
    pub jitter_pct: u32,
    pub channel_capacity: usize,
}

impl Default for SseConfig {
    fn default() -> Self {
        Self {
            path: "/events".to_string(),
            base_delay_ms: 500,
            max_delay_ms: 15_000,
            jitter_pct: 0,
            channel_capacity: 256,
        }
    }
}

/// Lifecycle and payload events emitted by [`spawn_sse_stream`].
#[derive(Debug, Clone)]
pub enum SseEvent {
    Connected { reconnected: bool },
    Server(Box<SeServerEvent>),
    Disconnected { reason: String, retry_in_ms: u64 },
}

/// Handle to a running background SSE task. Dropping or calling [`SseHandle::stop`] cancels it.
pub struct SseHandle {
    stop_tx: watch::Sender<bool>,
    rx: mpsc::Receiver<SseEvent>,
    retry: Arc<Notify>,
}

impl SseHandle {
    pub async fn recv(&mut self) -> Option<SseEvent> {
        self.rx.recv().await
    }

    /// Wake a pending backoff with notify_waiters. A healthy stream is
    /// unaffected and the next request still carries Last-Event-ID.
    pub fn retry_signal(&self) -> Arc<Notify> {
        self.retry.clone()
    }

    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
    }
}

/// Spawns a background task that streams Vesper's `/events` SSE endpoint and feeds
/// chunks through `vesper_client`'s `SeSseParserState`.
pub fn spawn_sse_stream(client: VesperHttpClient, cfg: SseConfig) -> SseHandle {
    let (tx, rx) = mpsc::channel(cfg.channel_capacity);
    let (stop_tx, mut stop_rx) = watch::channel(false);

    let retry = Arc::new(Notify::new());
    let wake = retry.clone();
    tokio::spawn(async move {
        let policy = SeReconnectPolicy {
            base_delay_ms: cfg.base_delay_ms,
            max_delay_ms: cfg.max_delay_ms,
            jitter_pct: cfg.jitter_pct,
        };
        let mut reconn = SeReconnectState::default();
        let mut rng_counter: u64 = 1;

        let url = format!(
            "{}/{}",
            client.base_url().trim_end_matches('/'),
            cfg.path.trim_start_matches('/')
        );

        loop {
            if *stop_rx.borrow() {
                break;
            }

            let mut req = client
                .raw_client()
                .get(&url)
                .header("Accept", "text/event-stream");
            if let Some(auth) = client.auth() {
                let hdr = api_auth_header(auth.clone());
                req = req.header(&hdr.name, &hdr.value);
            }
            if let Some(last_id) = &reconn.last_event_id {
                req = req.header("Last-Event-ID", last_id);
            }

            let disconnect_reason = match req.send().await {
                Ok(resp) if resp.status().is_success() => {
                    let outcome = se_reconnect_on_connected(reconn);
                    reconn = outcome.state;
                    if tx
                        .send(SseEvent::Connected {
                            reconnected: outcome.should_fire_reconnect,
                        })
                        .await
                        .is_err()
                    {
                        break;
                    }

                    let mut parser = se_sse_parser_new();
                    let mut stream = resp.bytes_stream();
                    let mut carry = Vec::new();
                    let mut reason = "stream closed".to_string();

                    loop {
                        tokio::select! {
                            _ = stop_rx.changed() => {
                                if *stop_rx.borrow() {
                                    return;
                                }
                            }
                            maybe_chunk = stream.next() => {
                                match maybe_chunk {
                                    Some(Ok(bytes)) => {
                                        let text = decode_chunk(&mut carry, &bytes);
                                        if text.is_empty() { continue; }
                                        let step = se_sse_parser_push_chunk(parser, text);
                                        parser = step.state;
                                        if let Some(id) = parser.last_event_id.clone() {
                                            reconn.last_event_id = Some(id);
                                        }
                                        if let Some(retry) = parser.retry_ms {
                                            reconn.server_retry_ms = Some(retry);
                                        }
                                        for ev in step.events {
                                            if tx.send(SseEvent::Server(Box::new(ev))).await.is_err() {
                                                return;
                                            }
                                        }
                                    }
                                    Some(Err(err)) => {
                                        reason = err.to_string();
                                        break;
                                    }
                                    None => {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    reason
                }
                Ok(resp) => format!("HTTP {}", resp.status().as_u16()),
                Err(err) => err.to_string(),
            };

            rng_counter = rng_counter.wrapping_add(1);
            let outcome = se_reconnect_on_disconnected(reconn, policy.clone(), rng_counter);
            reconn = outcome.state;
            let delay_ms = outcome.delay_ms;
            let retry_now = wake.notified();

            if tx
                .send(SseEvent::Disconnected {
                    reason: disconnect_reason,
                    retry_in_ms: delay_ms,
                })
                .await
                .is_err()
            {
                break;
            }

            tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                }
                _ = retry_now => {}
                _ = sleep(Duration::from_millis(delay_ms)) => {}
            }
        }
    });

    SseHandle { stop_tx, rx, retry }
}

// Network chunks can end in the middle of a scalar, even inside a JSON string.
// Retain only an incomplete suffix, never bytes from a previous connection.
fn decode_chunk(carry: &mut Vec<u8>, bytes: &[u8]) -> String {
    carry.extend_from_slice(bytes);
    let split = carry.utf8_chunks().last().map_or(0, |last| {
        let tail = last.invalid();
        if !tail.is_empty() && std::str::from_utf8(tail).is_err_and(|e| e.error_len().is_none()) {
            carry.len() - tail.len()
        } else {
            carry.len()
        }
    });
    let text = String::from_utf8_lossy(&carry[..split]).into_owned();
    carry.drain(..split);
    text
}

#[test]
fn split_utf8_in_streamed_markdown_survives_every_byte_boundary() {
    let reply = "Café 🪐 中文";
    let mut carry = Vec::new();
    let text: String = reply
        .as_bytes()
        .chunks(1)
        .map(|b| decode_chunk(&mut carry, b))
        .collect();
    assert_eq!(text, reply);
    assert!(carry.is_empty());
    assert_eq!(decode_chunk(&mut carry, b"x\xffy"), "x�y");
}
