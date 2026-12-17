//! Unified async client runtime (`VesperAppRuntime`) combining typed HTTP API
//! calls, stale-while-revalidate query caching, SSE-driven invalidation, live
//! chat streaming, and offline mutation replay.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::debug;
use vesper_client_store::profiles::CrEndpointCandidate;
use vesper_client_store::query_offline::{OqOfflineQueue, QsSnapshotCache};
use vesper_transport::{Profile, SseConfig, SseEvent, VesperHttpClient, spawn_sse_stream};

use crate::api::VesperApi;
use crate::chat::{LiveChatController, LiveChatSnapshot, RuntimeConnectionState};
use crate::error::Result;
use crate::offline::OfflineQueueWorker;
use crate::query::{QueryEngine, QueryInvalidationNotice};

const DEFAULT_CACHE_MAX_BYTES: u64 = 32 * 1024 * 1024;
const DEFAULT_STALE_AFTER_MS: i64 = 15_000;
const SSE_BROADCAST_CAPACITY: usize = 256;

/// Configuration for [`VesperAppRuntime`].
#[derive(Debug, Clone)]
pub struct AppRuntimeConfig {
    pub namespace: String,
    pub cache_max_bytes: u64,
    pub stale_after_ms: i64,
    pub sse: SseConfig,
}

impl Default for AppRuntimeConfig {
    fn default() -> Self {
        Self {
            namespace: "default".to_string(),
            cache_max_bytes: DEFAULT_CACHE_MAX_BYTES,
            stale_after_ms: DEFAULT_STALE_AFTER_MS,
            sse: SseConfig::default(),
        }
    }
}

struct SseLoopState {
    retry: Arc<tokio::sync::Notify>,
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

/// Top-level async client runtime shared across `vesper-tui`, future Linux GUI
/// shells, and headless Rust clients.
#[derive(Clone)]
pub struct VesperAppRuntime {
    http: VesperHttpClient,
    api: VesperApi,
    query: QueryEngine,
    offline: OfflineQueueWorker,
    chat: LiveChatController,
    sse_tx: broadcast::Sender<SseEvent>,
    sse_loop: Arc<Mutex<Option<SseLoopState>>>,
    cfg: AppRuntimeConfig,
}

impl VesperAppRuntime {
    /// Creates a runtime backed by in-memory SQLite stores (ideal for tests and
    /// ephemeral TUI/CLI sessions).
    pub fn with_in_memory_stores(http: VesperHttpClient, cfg: AppRuntimeConfig) -> Result<Self> {
        let cache = QsSnapshotCache::open_in_memory(cfg.namespace.clone(), cfg.cache_max_bytes)?;
        let queue = OqOfflineQueue::open_in_memory()?;
        Ok(Self::from_parts(http, cfg, Some(cache), queue))
    }

    /// Creates a runtime persisting its snapshot cache and offline mutation
    /// queue under `storage_dir` (e.g. `DesktopDirs::cache_dir` / `data_dir`).
    pub fn with_storage_dir(
        http: VesperHttpClient,
        storage_dir: &Path,
        cfg: AppRuntimeConfig,
    ) -> Result<Self> {
        let cache_path = storage_dir.join("query-snapshots.sqlite");
        let queue_path = storage_dir.join("offline-queue.sqlite");
        let cache = QsSnapshotCache::open(
            cache_path.to_string_lossy().into_owned(),
            cfg.namespace.clone(),
            cfg.cache_max_bytes,
        )?;
        let queue = OqOfflineQueue::open(queue_path.to_string_lossy().into_owned())?;
        Ok(Self::from_parts(http, cfg, Some(cache), queue))
    }

    /// Probes candidate endpoints for `profile` (Bonjour LAN -> saved LAN ->
    /// primary URL -> Tailscale) and constructs a persistent runtime against
    /// the first healthy endpoint.
    pub async fn connect_profile_with_failover(
        profile: &Profile,
        storage_dir: Option<&Path>,
        cfg: AppRuntimeConfig,
        bonjour_lan_hosts: &[String],
        probe_timeout: Duration,
    ) -> Result<(Self, CrEndpointCandidate)> {
        let (http, endpoint) =
            VesperHttpClient::connect_with_failover(profile, bonjour_lan_hosts, probe_timeout)
                .await?;
        let rt = match storage_dir {
            Some(dir) => Self::with_storage_dir(http, dir, cfg)?,
            None => Self::with_in_memory_stores(http, cfg)?,
        };
        Ok((rt, endpoint))
    }

    fn from_parts(
        http: VesperHttpClient,
        cfg: AppRuntimeConfig,
        cache: Option<Arc<QsSnapshotCache>>,
        queue: Arc<OqOfflineQueue>,
    ) -> Self {
        let api = VesperApi::new(http.clone());
        let query = QueryEngine::new(http.clone(), cfg.stale_after_ms, cache);
        let offline = OfflineQueueWorker::new(http.clone(), queue);
        let chat = LiveChatController::new();
        let (sse_tx, _) = broadcast::channel(SSE_BROADCAST_CAPACITY);
        Self {
            http,
            api,
            query,
            offline,
            chat,
            sse_tx,
            sse_loop: Arc::new(Mutex::new(None)),
            cfg,
        }
    }

    pub fn http(&self) -> &VesperHttpClient {
        &self.http
    }

    pub fn api(&self) -> &VesperApi {
        &self.api
    }

    pub fn query(&self) -> &QueryEngine {
        &self.query
    }

    pub fn offline(&self) -> &OfflineQueueWorker {
        &self.offline
    }

    pub fn chat(&self) -> &LiveChatController {
        &self.chat
    }

    pub fn subscribe_sse(&self) -> broadcast::Receiver<SseEvent> {
        self.sse_tx.subscribe()
    }

    pub fn subscribe_invalidations(&self) -> broadcast::Receiver<QueryInvalidationNotice> {
        self.query.subscribe_invalidations()
    }

    pub fn subscribe_chat(&self) -> tokio::sync::watch::Receiver<LiveChatSnapshot> {
        self.chat.subscribe()
    }

    /// Starts the supervised `/events` SSE loop (idempotent if already running).
    ///
    /// Routes incoming events into:
    /// - [`LiveChatController`] (`chat.delta`, `run.event`, connection status)
    /// - [`QueryEngine`] (`se_live_update_invalidation` -> cache prune + notice broadcast)
    /// - [`OfflineQueueWorker::flush_pending`] automatically on reconnect
    pub fn start_sse(&self) {
        let mut guard = self.sse_loop.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            return;
        }

        self.chat.set_connection(RuntimeConnectionState::Connecting);
        let cancel = CancellationToken::new();
        let child_cancel = cancel.clone();
        let http = self.http.clone();
        let sse_cfg = self.cfg.sse.clone();
        let query = self.query.clone();
        let offline = self.offline.clone();
        let chat = self.chat.clone();
        let sse_tx = self.sse_tx.clone();

        let mut handle = spawn_sse_stream(http, sse_cfg);
        let retry = handle.retry_signal();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = child_cancel.cancelled() => {
                        handle.stop();
                        break;
                    }
                    maybe_ev = handle.recv() => {
                        let Some(ev) = maybe_ev else {
                            break;
                        };
                        chat.apply_sse_event(&ev);
                        match &ev {
                            SseEvent::Connected { reconnected } => {
                                if *reconnected {
                                    let _ = query.reconcile_cold_start();
                                    if let Err(err) = offline.flush_pending().await {
                                        debug!(error = %err, "offline queue reconnect flush failed");
                                    }
                                }
                            }
                            SseEvent::Server(server_ev) => {
                                let _ = query.apply_sse_event(server_ev);
                            }
                            SseEvent::Disconnected { .. } => {}
                        }
                        let _ = sse_tx.send(ev);
                    }
                }
            }
            chat.set_connection(RuntimeConnectionState::Disconnected);
        });

        *guard = Some(SseLoopState {
            cancel,
            task,
            retry,
        });
    }

    /// Retry a disconnected event stream without replacing the supervisor
    /// or interrupting other chats that have already reconnected.
    pub fn retry_sse(&self) {
        if let Some(state) = self
            .sse_loop
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            state.retry.notify_waiters();
        }
    }

    /// Stops the background SSE supervisor and awaits clean task exit.
    pub async fn stop_sse(&self) {
        let state = {
            let mut guard = self.sse_loop.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(st) = state {
            st.cancel.cancel();
            let _ = st.task.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use vesper_transport::VesperHttpClient;

    use super::*;
    use crate::offline::OfflineMutationOutcome;

    async fn read_http_request(sock: &mut tokio::net::TcpStream) -> String {
        let mut buf = vec![0u8; 8192];
        let n = sock.read(&mut buf).await.unwrap_or(0);
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }

    async fn write_json_response(sock: &mut tokio::net::TcpStream, status: &str, body: &str) {
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = sock.write_all(resp.as_bytes()).await;
    }

    #[tokio::test]
    async fn query_engine_caches_revalidates_on_sse_invalidation_and_falls_back_when_offline() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);

        let server = tokio::spawn(async move {
            // 1. First GET /api/v1/chats -> 200 v1
            let (mut s1, _) = listener.accept().await.expect("accept 1");
            let req1 = read_http_request(&mut s1).await;
            assert!(req1.starts_with("GET /api/v1/chats HTTP/1.1"), "{req1}");
            hits_srv.fetch_add(1, Ordering::SeqCst);
            write_json_response(
                &mut s1,
                "200 OK",
                &json!({"chats": [{"id": "c1", "title": "First"}]}).to_string(),
            )
            .await;

            // 2. Post-invalidation GET /api/v1/chats -> 200 v2
            let (mut s2, _) = listener.accept().await.expect("accept 2");
            let req2 = read_http_request(&mut s2).await;
            assert!(req2.starts_with("GET /api/v1/chats HTTP/1.1"), "{req2}");
            hits_srv.fetch_add(1, Ordering::SeqCst);
            write_json_response(
                &mut s2,
                "200 OK",
                &json!({"chats": [{"id": "c1", "title": "Updated"}]}).to_string(),
            )
            .await;

            // 3. Forced refresh hits 503 -> QueryEngine serves stale cached v2
            let (mut s3, _) = listener.accept().await.expect("accept 3");
            let _ = read_http_request(&mut s3).await;
            hits_srv.fetch_add(1, Ordering::SeqCst);
            write_json_response(&mut s3, "503 Service Unavailable", r#"{"error":"down"}"#).await;
        });

        let http = VesperHttpClient::new(format!("http://{addr}"), None).expect("client");
        let runtime = VesperAppRuntime::with_in_memory_stores(http, AppRuntimeConfig::default())
            .expect("runtime");

        // First fetch populates SQLite cache.
        let r1: crate::QueryFetchResult<Value> = runtime
            .query()
            .fetch_json("/api/v1/chats", "/api/v1/chats", "", false)
            .await
            .expect("first fetch");
        assert!(!r1.from_cache);
        assert_eq!(r1.value["chats"][0]["title"], "First");
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Second fetch within stale window serves directly from cache without HTTP hit.
        let r2: crate::QueryFetchResult<Value> = runtime
            .query()
            .fetch_json("/api/v1/chats", "/api/v1/chats", "", false)
            .await
            .expect("cached fetch");
        assert!(r2.from_cache);
        assert!(!r2.stale);
        assert_eq!(r2.value["chats"][0]["title"], "First");
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // SSE chat.updated invalidates `/chats` and notifies observers.
        runtime.query().add_observer(&r1.key.canonical, true);
        let mut inv_rx = runtime.subscribe_invalidations();
        let sse_ev = vesper_client_store::sse_monitors::sse::SeServerEvent {
            event_type: "chat.updated".to_string(),
            ids: vec!["c1".to_string()],
            chat_delta: None,
            run_event: None,
        };
        let notice = runtime.query().apply_sse_event(&sse_ev);
        assert!(notice.effect.invalidated_keys.contains(&r1.key.canonical));
        assert!(notice.effect.refetch_keys.contains(&r1.key.canonical));
        let received = inv_rx.recv().await.expect("invalidation notice");
        assert_eq!(received.event_type, "chat.updated");

        // Next fetch hits network and caches v2.
        let r3: crate::QueryFetchResult<Value> = runtime
            .query()
            .fetch_json("/api/v1/chats", "/api/v1/chats", "", false)
            .await
            .expect("post-invalidation fetch");
        assert!(!r3.from_cache);
        assert_eq!(r3.value["chats"][0]["title"], "Updated");
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        // Forced refresh against 503 falls back cleanly to stale cached v2.
        let r4: crate::QueryFetchResult<Value> = runtime
            .query()
            .fetch_json("/api/v1/chats", "/api/v1/chats", "", true)
            .await
            .expect("stale fallback");
        assert!(r4.from_cache);
        assert!(r4.stale);
        assert_eq!(r4.value["chats"][0]["title"], "Updated");
        assert_eq!(hits.load(Ordering::SeqCst), 3);

        server.await.expect("server");
    }

    #[tokio::test]
    async fn offline_worker_queues_on_503_and_replays_in_fifo_order() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server = tokio::spawn(async move {
            // 1. Capture fails with 503 -> queued
            let (mut s1, _) = listener.accept().await.expect("accept 1");
            let req1 = read_http_request(&mut s1).await;
            assert!(req1.starts_with("POST /api/v1/knowledge/capture HTTP/1.1"));
            write_json_response(&mut s1, "503 Service Unavailable", r#"{"error":"offline"}"#).await;

            // 2. Chat draft fails with 503 -> queued
            let (mut s2, _) = listener.accept().await.expect("accept 2");
            let req2 = read_http_request(&mut s2).await;
            assert!(req2.starts_with("POST /api/v1/chats/c-42/messages HTTP/1.1"));
            write_json_response(&mut s2, "503 Service Unavailable", r#"{"error":"offline"}"#).await;

            // 3. Flush replays quick capture first -> 200 OK
            let (mut s3, _) = listener.accept().await.expect("accept 3");
            let req3 = read_http_request(&mut s3).await;
            assert!(req3.starts_with("POST /api/v1/knowledge/capture HTTP/1.1"));
            assert!(req3.contains("remember milk"));
            write_json_response(&mut s3, "200 OK", r#"{"id":"cap-1"}"#).await;

            // 4. Flush replays chat draft second -> 200 OK
            let (mut s4, _) = listener.accept().await.expect("accept 4");
            let req4 = read_http_request(&mut s4).await;
            assert!(req4.starts_with("POST /api/v1/chats/c-42/messages HTTP/1.1"));
            assert!(req4.contains("hello again"));
            write_json_response(&mut s4, "200 OK", r#"{"id":"msg-1"}"#).await;
        });

        let dir = tempfile::tempdir().expect("tempdir");
        let http = VesperHttpClient::new(format!("http://{addr}"), None).expect("client");
        let runtime =
            VesperAppRuntime::with_storage_dir(http, dir.path(), AppRuntimeConfig::default())
                .expect("runtime");

        let out1 = runtime
            .offline()
            .send_or_queue_quick_capture("remember milk")
            .await
            .expect("queue capture");
        assert!(matches!(out1, OfflineMutationOutcome::Queued(_)));

        let out2 = runtime
            .offline()
            .send_or_queue_chat_message("c-42", "hello again")
            .await
            .expect("queue chat");
        assert!(matches!(out2, OfflineMutationOutcome::Queued(_)));
        assert_eq!(runtime.offline().pending_count(), 2);

        let report = runtime.offline().flush_pending().await.expect("flush");
        assert_eq!(report.succeeded, 2);
        assert_eq!(report.retried, 0);
        assert_eq!(report.dropped, 0);
        assert_eq!(runtime.offline().pending_count(), 0);

        server.await.expect("server");
    }

    #[tokio::test]
    async fn manual_reconnect_skips_backoff_and_replays_from_the_same_cursor() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http =
            VesperHttpClient::new(format!("http://{}", listener.local_addr().unwrap()), None)
                .unwrap();
        let mut config = AppRuntimeConfig::default();
        config.sse.base_delay_ms = 30_000;
        config.sse.max_delay_ms = 30_000;
        let runtime = VesperAppRuntime::with_in_memory_stores(http, config).unwrap();
        let mut events = runtime.subscribe_sse();
        runtime.start_sse();
        tokio::time::timeout(Duration::from_secs(3), async {
            let (mut socket, _) = listener.accept().await.unwrap();
            read_http_request(&mut socket).await;
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\nid: 42\ndata: {\"type\":\"reset\"}\n\n").await.unwrap();
            drop(socket);
            while !matches!(events.recv().await.unwrap(), SseEvent::Disconnected { .. }) {}
            runtime.retry_sse();
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_http_request(&mut socket).await.to_ascii_lowercase();
            assert!(request.contains("last-event-id: 42"));
        }).await.unwrap();
        runtime.stop_sse().await;
    }

    #[tokio::test]
    async fn sse_supervisor_streams_chat_deltas_and_turn_activity_to_subscribers() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept sse");
            let req = read_http_request(&mut sock).await;
            assert!(req.starts_with("GET /events HTTP/1.1"), "{req}");

            let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\n";
            sock.write_all(headers.as_bytes()).await.expect("headers");

            let delta_frame = format!(
                "id: 1\ndata: {}\n\n",
                json!({
                    "type": "chat.delta",
                    "chat_id": "chat-1",
                    "run_id": "run-1",
                    "turn_id": "turn-1",
                    "seq": 1,
                    "delta": "Hello from Rust core!",
                    "reset": false,
                    "done": false
                })
            );
            sock.write_all(delta_frame.as_bytes()).await.expect("delta");

            let event_frame = format!(
                "id: 2\ndata: {}\n\n",
                json!({
                    "type": "run.event",
                    "run_id": "run-1",
                    "chat_id": "chat-1",
                    "event_type": "tool_call",
                    "at": "2026-12-10T05:00:00Z",
                    "payload": {"tool": "read_file", "summary": "Read lib.rs"}
                })
            );
            sock.write_all(event_frame.as_bytes())
                .await
                .expect("run event");

            tokio::time::sleep(Duration::from_millis(250)).await;
        });

        let http = VesperHttpClient::new(format!("http://{addr}"), None).expect("client");
        let runtime = VesperAppRuntime::with_in_memory_stores(http, AppRuntimeConfig::default())
            .expect("runtime");
        runtime.chat().mount_chat(
            "chat-1".to_string(),
            Some("run-1".to_string()),
            Vec::new(),
            Vec::new(),
        );

        let mut chat_rx = runtime.subscribe_chat();
        runtime.start_sse();

        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                {
                    let snap = chat_rx.borrow();
                    if snap.connection == RuntimeConnectionState::Connected
                        && snap.live_text.as_deref() == Some("Hello from Rust core!")
                        && !snap.run_events.is_empty()
                    {
                        break;
                    }
                }
                chat_rx.changed().await.expect("watch open");
            }
        })
        .await
        .expect("received live SSE delta + run event");

        runtime.stop_sse().await;
        assert_eq!(
            runtime.chat().snapshot().connection,
            RuntimeConnectionState::Disconnected
        );

        server.await.expect("server");
    }
}
