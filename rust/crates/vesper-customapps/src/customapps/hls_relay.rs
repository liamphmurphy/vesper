//! Ephemeral LAN HLS & local media relay for Custom Apps (AirPlay / remote
//! playback), ported from `server/internal/customapps/hls_relay.go` and
//! `server/internal/customapps/media_relay.go`.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use url::Url;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::httpclient::{SafeClientOptions, safe_client};

use crate::customapps::manifest::TOOL_RE;
use crate::customapps::media_relay::{
    MAX_MEDIA_RELAYS_PER_APP, MAX_MEDIA_RELAYS_TOTAL, MediaRangeOpener, RelayMediaEntry,
    RelayedMedia, media_extension_for_content_type, parse_relay_byte_range,
};

pub const HLS_PLAY_PREFIX: &str = "vesper-hls:";

const MAX_HLS_STREAMS_PER_APP: usize = 4;
const MAX_HLS_STREAMS_TOTAL: usize = 16;
const MAX_HLS_PLAYLIST_BYTES: usize = 1 << 20;
const MAX_HLS_SEGMENT_BYTES: usize = 25 << 20;
const MAX_HLS_SEGMENT_CACHE: usize = 256;
const DEFAULT_HLS_STREAM_TTL: Duration = Duration::from_secs(5 * 60);
const HLS_MASTER_CACHE_TTL: Duration = Duration::from_secs(10);
const HLS_MEDIA_CACHE_TTL: Duration = Duration::from_millis(750);
const HLS_TOOL_TIMEOUT: Duration = Duration::from_secs(20);
const HLS_SEGMENT_TIMEOUT: Duration = Duration::from_secs(30);

pub fn hls_play_url(id: Uuid) -> String {
    format!("{HLS_PLAY_PREFIX}{id}")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HlsRelaySpec {
    pub tool: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub args: Map<String, Value>,
    #[serde(default)]
    pub proxy_segments: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HlsStream {
    pub id: Uuid,
    pub play_url: String,
    pub lan_url: String,
    pub loopback_url: String,
    pub proxy_segments: bool,
    pub in_ad_break: bool,
    pub ads_skipped: i32,
    pub created_at: DateTime<Utc>,
}

pub type HlsToolFuture = Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;
pub type HlsToolCaller = Arc<dyn Fn(String, Map<String, Value>) -> HlsToolFuture + Send + Sync>;

struct RelayVariant {
    url: String,
    body: String,
    state: Value,
    at: Option<Instant>,
}

type VariantRegistry = (
    Vec<Arc<tokio::sync::Mutex<RelayVariant>>>,
    HashMap<String, usize>,
);
type SegmentRegistry = (
    HashMap<String, String>,
    HashMap<String, String>,
    Vec<String>,
);

struct RelayStream {
    id: Uuid,
    token: String,
    app_id: Uuid,
    tool: String,
    base_args: Map<String, Value>,
    proxy_segments: bool,
    call_tool: HlsToolCaller,
    created_at: DateTime<Utc>,
    last_access_ns: AtomicI64,
    status: Mutex<(bool, i32)>,
    master: tokio::sync::Mutex<(String, Value, Option<Instant>)>,
    variants: Mutex<VariantRegistry>,
    segments: Mutex<SegmentRegistry>,
    seg_seq: AtomicU64,
}

impl RelayStream {
    fn register_variant(&self, upstream: &str) -> usize {
        let mut guard = self.variants.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&idx) = guard.1.get(upstream) {
            return idx;
        }
        let idx = guard.0.len();
        guard.0.push(Arc::new(tokio::sync::Mutex::new(RelayVariant {
            url: upstream.to_string(),
            body: String::new(),
            state: Value::Null,
            at: None,
        })));
        guard.1.insert(upstream.to_string(), idx);
        idx
    }

    fn get_variant(&self, idx: usize) -> Option<Arc<tokio::sync::Mutex<RelayVariant>>> {
        let guard = self.variants.lock().unwrap_or_else(|e| e.into_inner());
        guard.0.get(idx).cloned()
    }

    fn register_segment(&self, upstream: &str) -> String {
        let mut guard = self.segments.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(key) = guard.1.get(upstream) {
            return key.clone();
        }
        let seq = self.seg_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let key = format!("s{seq}");
        guard.0.insert(key.clone(), upstream.to_string());
        guard.1.insert(upstream.to_string(), key.clone());
        guard.2.push(key.clone());
        while guard.2.len() > MAX_HLS_SEGMENT_CACHE {
            let old = guard.2.remove(0);
            if let Some(u) = guard.0.remove(&old) {
                guard.1.remove(&u);
            }
        }
        key
    }

    fn lookup_segment(&self, key: &str) -> Option<String> {
        let guard = self.segments.lock().unwrap_or_else(|e| e.into_inner());
        guard.0.get(key).cloned()
    }
}

#[derive(Default)]
struct RelayState {
    streams: HashMap<Uuid, Arc<RelayStream>>,
    by_token: HashMap<String, Arc<RelayStream>>,
    media: HashMap<Uuid, Arc<RelayMediaEntry>>,
    media_by_token: HashMap<String, Arc<RelayMediaEntry>>,
    port: u16,
    shutdown: Option<oneshot::Sender<()>>,
    closed: bool,
}

/// Serves filtered HLS playlists and local downloaded media on a dedicated
/// ephemeral LAN HTTP listener.
#[derive(Clone)]
pub struct HlsRelay {
    pub listen_addr: String,
    pub lan_ip_override: Option<String>,
    pub allow_insecure_upstream: bool,
    pub allow_local_upstream: bool,
    pub stream_ttl: Duration,
    pub master_cache_ttl: Duration,
    pub media_cache_ttl: Duration,
    state: Arc<Mutex<RelayState>>,
}

impl Default for HlsRelay {
    fn default() -> Self {
        Self {
            listen_addr: "0.0.0.0:0".to_string(),
            lan_ip_override: None,
            allow_insecure_upstream: false,
            allow_local_upstream: false,
            stream_ttl: DEFAULT_HLS_STREAM_TTL,
            master_cache_ttl: HLS_MASTER_CACHE_TTL,
            media_cache_ttl: HLS_MEDIA_CACHE_TTL,
            state: Arc::new(Mutex::new(RelayState::default())),
        }
    }
}

impl std::fmt::Debug for HlsRelay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HlsRelay")
            .field("listen_addr", &self.listen_addr)
            .finish_non_exhaustive()
    }
}

impl HlsRelay {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn loopback_only() -> Self {
        Self {
            listen_addr: "127.0.0.1:0".to_string(),
            lan_ip_override: Some("127.0.0.1".to_string()),
            ..Self::default()
        }
    }

    fn lan_ip(&self) -> String {
        if let Some(ref ip) = self.lan_ip_override
            && !ip.trim().is_empty()
        {
            return ip.trim().to_string();
        }
        if self.listen_addr.starts_with("127.0.0.1") || self.listen_addr.starts_with("localhost") {
            return "127.0.0.1".to_string();
        }
        "127.0.0.1".to_string()
    }

    /// Starts a relayed HLS stream on the ephemeral listener.
    pub async fn start(
        &self,
        app_id: Uuid,
        spec: HlsRelaySpec,
        call_tool: HlsToolCaller,
    ) -> Result<HlsStream, AppError> {
        let tool = spec.tool.trim().to_string();
        if !TOOL_RE.is_match(&tool) {
            return Err(AppError::invalid("tool", "valid tool name is required"));
        }
        let token = random_hex_16();
        let now = Utc::now();
        let now_ns = now.timestamp_nanos_opt().unwrap_or(0);
        let st = Arc::new(RelayStream {
            id: Uuid::now_v7(),
            token: token.clone(),
            app_id,
            tool,
            base_args: spec.args,
            proxy_segments: spec.proxy_segments,
            call_tool,
            created_at: now,
            last_access_ns: AtomicI64::new(now_ns),
            status: Mutex::new((false, 0)),
            master: tokio::sync::Mutex::new((String::new(), Value::Null, None)),
            variants: Mutex::new((Vec::new(), HashMap::new())),
            segments: Mutex::new((HashMap::new(), HashMap::new(), Vec::new())),
            seg_seq: AtomicU64::new(0),
        });

        let port = self.ensure_listener().await?;
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.closed {
                return Err(AppError::internal("HLS relay is closed"));
            }
            evict_stream_overflow(&mut guard, app_id);
            guard.streams.insert(st.id, Arc::clone(&st));
            guard.by_token.insert(token, Arc::clone(&st));
        }

        Ok(self.snapshot(&st, port))
    }

    pub fn get(&self, app_id: Uuid, id: Uuid) -> Result<HlsStream, AppError> {
        let (st, port) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (guard.streams.get(&id).cloned(), guard.port)
        };
        let Some(st) = st else {
            return Err(AppError::NotFound);
        };
        if st.app_id != app_id {
            return Err(AppError::NotFound);
        }
        let now_ns = Utc::now().timestamp_nanos_opt().unwrap_or(0);
        st.last_access_ns.store(now_ns, Ordering::Relaxed);
        Ok(self.snapshot(&st, port))
    }

    pub fn stop(&self, app_id: Uuid, id: Uuid) -> Result<(), AppError> {
        let shutdown = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(st) = guard.streams.get(&id).cloned() else {
                return Err(AppError::NotFound);
            };
            if st.app_id != app_id {
                return Err(AppError::NotFound);
            }
            guard.streams.remove(&id);
            guard.by_token.remove(&st.token);
            detach_if_idle(&mut guard)
        };
        if let Some(tx) = shutdown {
            let _ = tx.send(());
        }
        Ok(())
    }

    /// Registers a downloaded local media file on the ephemeral LAN listener.
    pub async fn start_media(
        &self,
        app_id: Uuid,
        media_id: Uuid,
        content_type: &str,
        size: i64,
        open: MediaRangeOpener,
    ) -> Result<RelayedMedia, AppError> {
        if size < 0 {
            return Err(AppError::invalid("media", "media content is unavailable"));
        }
        let token = random_hex_16();
        let ct = if content_type.trim().is_empty() {
            "video/mp4".to_string()
        } else {
            content_type.trim().to_string()
        };
        let now = Utc::now();
        let now_ns = now.timestamp_nanos_opt().unwrap_or(0);
        let entry = Arc::new(RelayMediaEntry {
            id: Uuid::now_v7(),
            token: token.clone(),
            app_id,
            media_id,
            open,
            ext: media_extension_for_content_type(&ct).to_string(),
            content_type: ct,
            size,
            created_at: now,
            last_access_ns: AtomicI64::new(now_ns),
        });

        let port = self.ensure_listener().await?;
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.closed {
                return Err(AppError::internal("media relay is closed"));
            }
            evict_media_overflow(&mut guard, app_id);
            guard.media.insert(entry.id, Arc::clone(&entry));
            guard.media_by_token.insert(token, Arc::clone(&entry));
        }
        Ok(self.media_snapshot(&entry, port))
    }

    pub fn stop_media(&self, app_id: Uuid, id: Uuid) -> Result<(), AppError> {
        let shutdown = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = guard.media.get(&id).cloned() else {
                return Err(AppError::NotFound);
            };
            if entry.app_id != app_id {
                return Err(AppError::NotFound);
            }
            guard.media.remove(&id);
            guard.media_by_token.remove(&entry.token);
            detach_if_idle(&mut guard)
        };
        if let Some(tx) = shutdown {
            let _ = tx.send(());
        }
        Ok(())
    }

    pub fn close(&self) {
        let shutdown = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.closed = true;
            guard.streams.clear();
            guard.by_token.clear();
            guard.media.clear();
            guard.media_by_token.clear();
            guard.port = 0;
            guard.shutdown.take()
        };
        if let Some(tx) = shutdown {
            let _ = tx.send(());
        }
    }

    async fn ensure_listener(&self) -> Result<u16, AppError> {
        {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.closed {
                return Err(AppError::internal("HLS relay is closed"));
            }
            if guard.port != 0 && guard.shutdown.is_some() {
                return Ok(guard.port);
            }
        }
        let addr = if self.listen_addr.trim().is_empty() {
            "0.0.0.0:0"
        } else {
            self.listen_addr.trim()
        };
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|e| AppError::internal(format!("bind HLS relay: {e}")))?;
        let port = listener
            .local_addr()
            .map_err(|e| AppError::internal(format!("HLS relay addr: {e}")))?
            .port();

        let (tx, mut rx) = oneshot::channel::<()>();
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.port != 0 && guard.shutdown.is_some() {
                return Ok(guard.port);
            }
            guard.port = port;
            guard.shutdown = Some(tx);
        }

        let relay = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    accept = listener.accept() => {
                        let Ok((stream, _)) = accept else { break };
                        let r = relay.clone();
                        tokio::spawn(async move {
                            let _ = r.serve_conn(stream).await;
                        });
                    }
                }
            }
        });
        Ok(port)
    }

    fn snapshot(&self, st: &RelayStream, port: u16) -> HlsStream {
        let lan_ip = self.lan_ip();
        let (in_ad_break, ads_skipped) = *st.status.lock().unwrap_or_else(|e| e.into_inner());
        HlsStream {
            id: st.id,
            play_url: hls_play_url(st.id),
            lan_url: format!("http://{lan_ip}:{port}/hls/{}/master.m3u8", st.token),
            loopback_url: format!("http://127.0.0.1:{port}/hls/{}/master.m3u8", st.token),
            proxy_segments: st.proxy_segments,
            in_ad_break,
            ads_skipped,
            created_at: st.created_at,
        }
    }

    fn media_snapshot(&self, entry: &RelayMediaEntry, port: u16) -> RelayedMedia {
        let lan_ip = self.lan_ip();
        let path = format!("/media/{}/video{}", entry.token, entry.ext);
        RelayedMedia {
            id: entry.id,
            media_id: entry.media_id,
            lan_url: format!("http://{lan_ip}:{port}{path}"),
            loopback_url: format!("http://127.0.0.1:{port}{path}"),
            content_type: entry.content_type.clone(),
            created_at: entry.created_at,
        }
    }

    async fn serve_conn(&self, stream: tokio::net::TcpStream) -> std::io::Result<()> {
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);
        let mut req_line = String::new();
        if reader.read_line(&mut req_line).await? == 0 {
            return Ok(());
        }
        let parts: Vec<&str> = req_line.split_whitespace().collect();
        let method = parts.first().copied().unwrap_or("");
        let raw_target = parts.get(1).copied().unwrap_or("/");
        let path = raw_target.split('?').next().unwrap_or(raw_target);

        let mut range_header = String::new();
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line).await?;
            if n == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':')
                && k.trim().eq_ignore_ascii_case("range")
            {
                range_header = v.trim().to_string();
            }
        }

        if method.eq_ignore_ascii_case("OPTIONS") {
            write_http_response(
                &mut write_half,
                204,
                "No Content",
                &[
                    ("Access-Control-Allow-Origin", "*"),
                    ("Access-Control-Allow-Methods", "GET, HEAD, OPTIONS"),
                    ("Access-Control-Allow-Headers", "Range"),
                    ("Cache-Control", "no-store"),
                ],
                &[],
            )
            .await?;
            return Ok(());
        }

        if !method.eq_ignore_ascii_case("GET") && !method.eq_ignore_ascii_case("HEAD") {
            write_http_response(
                &mut write_half,
                405,
                "Method Not Allowed",
                &[("Content-Type", "text/plain")],
                b"method not allowed",
            )
            .await?;
            return Ok(());
        }
        let is_head = method.eq_ignore_ascii_case("HEAD");

        if let Some(rest) = path.strip_prefix("/media/") {
            return self
                .serve_media_http(&mut write_half, rest, &range_header, is_head)
                .await;
        }
        if let Some(rest) = path.strip_prefix("/hls/") {
            return self.serve_hls_http(&mut write_half, rest, is_head).await;
        }

        write_http_response(
            &mut write_half,
            404,
            "Not Found",
            &[("Content-Type", "text/plain")],
            b"not found",
        )
        .await
    }

    async fn serve_media_http(
        &self,
        w: &mut tokio::net::tcp::OwnedWriteHalf,
        rest: &str,
        range_header: &str,
        is_head: bool,
    ) -> std::io::Result<()> {
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() != 2 {
            return write_http_response(w, 404, "Not Found", &[], b"not found").await;
        }
        let entry = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.media_by_token.get(parts[0]).cloned()
        };
        let Some(entry) = entry else {
            return write_http_response(w, 404, "Not Found", &[], b"not found").await;
        };
        if parts[1] != format!("video{}", entry.ext) {
            return write_http_response(w, 404, "Not Found", &[], b"not found").await;
        }
        let now_ns = Utc::now().timestamp_nanos_opt().unwrap_or(0);
        entry.last_access_ns.store(now_ns, Ordering::Relaxed);

        let (start, end, partial, ok) = parse_relay_byte_range(range_header, entry.size);
        if !ok {
            let cr = format!("bytes */{}", entry.size);
            return write_http_response(
                w,
                416,
                "Range Not Satisfiable",
                &[("Content-Range", &cr)],
                b"range not satisfiable",
            )
            .await;
        }

        let open_res = if is_head && entry.size > 0 {
            (entry.open)(0, 0, true).await
        } else if partial {
            (entry.open)(start, end, true).await
        } else {
            (entry.open)(0, entry.size - 1, false).await
        };
        let bytes = match open_res {
            Ok(b) => b,
            Err(_) => {
                return write_http_response(w, 404, "Not Found", &[], b"not found").await;
            }
        };

        let body = if is_head { &[][..] } else { bytes.as_slice() };
        if partial {
            let len_str = (end - start + 1).to_string();
            let cr = format!("bytes {start}-{end}/{}", entry.size);
            write_http_response(
                w,
                206,
                "Partial Content",
                &[
                    ("Access-Control-Allow-Origin", "*"),
                    ("Cache-Control", "no-store"),
                    ("Content-Type", &entry.content_type),
                    ("Accept-Ranges", "bytes"),
                    ("Content-Range", &cr),
                    ("Content-Length", &len_str),
                ],
                body,
            )
            .await
        } else {
            let len_str = entry.size.to_string();
            write_http_response(
                w,
                200,
                "OK",
                &[
                    ("Access-Control-Allow-Origin", "*"),
                    ("Cache-Control", "no-store"),
                    ("Content-Type", &entry.content_type),
                    ("Accept-Ranges", "bytes"),
                    ("Content-Length", &len_str),
                ],
                body,
            )
            .await
        }
    }

    async fn serve_hls_http(
        &self,
        w: &mut tokio::net::tcp::OwnedWriteHalf,
        rest: &str,
        is_head: bool,
    ) -> std::io::Result<()> {
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() < 2 {
            return write_http_response(w, 404, "Not Found", &[], b"not found").await;
        }
        let st = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.by_token.get(parts[0]).cloned()
        };
        let Some(st) = st else {
            return write_http_response(w, 404, "Not Found", &[], b"not found").await;
        };
        let now_ns = Utc::now().timestamp_nanos_opt().unwrap_or(0);
        st.last_access_ns.store(now_ns, Ordering::Relaxed);

        if parts.len() == 2 && parts[1] == "master.m3u8" {
            return self.serve_master(w, &st, is_head).await;
        }
        if parts.len() == 2
            && let Some(num) = parts[1]
                .strip_prefix('v')
                .and_then(|s| s.strip_suffix(".m3u8"))
            && let Ok(idx) = num.parse::<usize>()
        {
            return self.serve_variant(w, &st, idx, is_head).await;
        }
        if parts.len() == 3 && parts[1] == "seg" && st.proxy_segments {
            return self.serve_segment(w, &st, parts[2], is_head).await;
        }

        write_http_response(w, 404, "Not Found", &[], b"not found").await
    }

    async fn serve_master(
        &self,
        w: &mut tokio::net::tcp::OwnedWriteHalf,
        st: &RelayStream,
        is_head: bool,
    ) -> std::io::Result<()> {
        let mut master = st.master.lock().await;
        if master
            .2
            .is_some_and(|t| t.elapsed() < self.master_cache_ttl)
            && !master.0.is_empty()
        {
            let body = master.0.clone();
            drop(master);
            return write_playlist(w, &body, is_head).await;
        }

        let mut args = st.base_args.clone();
        args.insert("mode".to_string(), Value::String("master".to_string()));
        if !master.1.is_null() {
            args.insert("state".to_string(), master.1.clone());
        }
        let raw =
            match tokio::time::timeout(HLS_TOOL_TIMEOUT, (st.call_tool)(st.tool.clone(), args))
                .await
            {
                Ok(Ok(v)) => v,
                _ => {
                    return write_http_response(
                        w,
                        502,
                        "Bad Gateway",
                        &[],
                        b"upstream tool failed",
                    )
                    .await;
                }
            };
        let parsed = match parse_relay_tool_result(&raw) {
            Ok(p) => p,
            Err(_) => {
                return write_http_response(w, 502, "Bad Gateway", &[], b"invalid playlist").await;
            }
        };
        let rewritten = match rewrite_master_playlist(
            &parsed.playlist,
            &parsed.base_url,
            self.allow_insecure_upstream,
            |u| st.register_variant(u),
        ) {
            Ok(b) => b,
            Err(_) => {
                return write_http_response(w, 502, "Bad Gateway", &[], b"invalid master playlist")
                    .await;
            }
        };
        master.0 = rewritten.clone();
        if !parsed.state.is_null() {
            master.1 = parsed.state;
        }
        master.2 = Some(Instant::now());
        drop(master);
        write_playlist(w, &rewritten, is_head).await
    }

    async fn serve_variant(
        &self,
        w: &mut tokio::net::tcp::OwnedWriteHalf,
        st: &RelayStream,
        idx: usize,
        is_head: bool,
    ) -> std::io::Result<()> {
        let Some(v_arc) = st.get_variant(idx) else {
            return write_http_response(w, 404, "Not Found", &[], b"not found").await;
        };
        let mut v = v_arc.lock().await;
        if v.at.is_some_and(|t| t.elapsed() < self.media_cache_ttl) && !v.body.is_empty() {
            let body = v.body.clone();
            drop(v);
            return write_playlist(w, &body, is_head).await;
        }

        let mut args = st.base_args.clone();
        args.insert("mode".to_string(), Value::String("media".to_string()));
        args.insert("variant_url".to_string(), Value::String(v.url.clone()));
        if !v.state.is_null() {
            args.insert("state".to_string(), v.state.clone());
        }
        let raw =
            match tokio::time::timeout(HLS_TOOL_TIMEOUT, (st.call_tool)(st.tool.clone(), args))
                .await
            {
                Ok(Ok(v)) => v,
                _ => {
                    return write_http_response(
                        w,
                        502,
                        "Bad Gateway",
                        &[],
                        b"upstream tool failed",
                    )
                    .await;
                }
            };
        let parsed = match parse_relay_tool_result(&raw) {
            Ok(p) => p,
            Err(_) => {
                return write_http_response(w, 502, "Bad Gateway", &[], b"invalid playlist").await;
            }
        };
        let base_url = if parsed.base_url.is_empty() {
            v.url.as_str()
        } else {
            parsed.base_url.as_str()
        };
        let rewritten = match rewrite_media_playlist(
            &parsed.playlist,
            base_url,
            self.allow_insecure_upstream,
            if st.proxy_segments {
                Some(|u: &str| format!("seg/{}", st.register_segment(u)))
            } else {
                None
            },
        ) {
            Ok(b) => b,
            Err(_) => {
                return write_http_response(w, 502, "Bad Gateway", &[], b"invalid media playlist")
                    .await;
            }
        };
        {
            let mut status = st.status.lock().unwrap_or_else(|e| e.into_inner());
            status.0 = parsed.in_ad_break;
            status.1 += parsed.ads_skipped;
        }
        v.body = rewritten.clone();
        if !parsed.state.is_null() {
            v.state = parsed.state;
        }
        v.at = Some(Instant::now());
        drop(v);
        write_playlist(w, &rewritten, is_head).await
    }

    async fn serve_segment(
        &self,
        w: &mut tokio::net::tcp::OwnedWriteHalf,
        st: &RelayStream,
        key: &str,
        is_head: bool,
    ) -> std::io::Result<()> {
        let Some(upstream) = st.lookup_segment(key) else {
            return write_http_response(w, 404, "Not Found", &[], b"not found").await;
        };
        let Ok(u) = Url::parse(&upstream) else {
            return write_http_response(w, 404, "Not Found", &[], b"not found").await;
        };
        let Ok(client) = safe_client(SafeClientOptions {
            allow_local: self.allow_local_upstream,
            timeout: Some(HLS_SEGMENT_TIMEOUT),
            https_only_redirects: !self.allow_insecure_upstream,
            ..Default::default()
        }) else {
            return write_http_response(w, 502, "Bad Gateway", &[], b"client error").await;
        };
        let req = reqwest::Request::new(reqwest::Method::GET, u);
        let Ok(resp) = client.execute(req).await else {
            return write_http_response(w, 502, "Bad Gateway", &[], b"upstream segment error")
                .await;
        };
        if !resp.status().is_success() {
            return write_http_response(w, 502, "Bad Gateway", &[], b"upstream segment status")
                .await;
        }
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("video/mp2t")
            .to_string();
        let Ok(bytes) = resp.bytes().await else {
            return write_http_response(w, 502, "Bad Gateway", &[], b"segment read error").await;
        };
        if bytes.len() > MAX_HLS_SEGMENT_BYTES {
            return write_http_response(w, 502, "Bad Gateway", &[], b"segment too large").await;
        }
        let len_str = bytes.len().to_string();
        let body = if is_head { &[][..] } else { bytes.as_ref() };
        write_http_response(
            w,
            200,
            "OK",
            &[
                ("Access-Control-Allow-Origin", "*"),
                ("Cache-Control", "no-store"),
                ("Content-Type", &ct),
                ("Content-Length", &len_str),
            ],
            body,
        )
        .await
    }
}

fn evict_stream_overflow(guard: &mut RelayState, app_id: Uuid) {
    loop {
        let mut count = 0usize;
        let mut oldest: Option<(Uuid, String, i64)> = None;
        for s in guard.streams.values() {
            if s.app_id == app_id {
                count += 1;
                let acc = s.last_access_ns.load(Ordering::Relaxed);
                if oldest.as_ref().is_none_or(|o| acc < o.2) {
                    oldest = Some((s.id, s.token.clone(), acc));
                }
            }
        }
        if count < MAX_HLS_STREAMS_PER_APP {
            break;
        }
        let Some((id, tok, _)) = oldest else { break };
        guard.streams.remove(&id);
        guard.by_token.remove(&tok);
    }
    while guard.streams.len() >= MAX_HLS_STREAMS_TOTAL {
        let oldest = guard
            .streams
            .values()
            .min_by_key(|s| s.last_access_ns.load(Ordering::Relaxed))
            .map(|s| (s.id, s.token.clone()));
        let Some((id, tok)) = oldest else { break };
        guard.streams.remove(&id);
        guard.by_token.remove(&tok);
    }
}

fn evict_media_overflow(guard: &mut RelayState, app_id: Uuid) {
    loop {
        let mut count = 0usize;
        let mut oldest: Option<(Uuid, String, i64)> = None;
        for m in guard.media.values() {
            if m.app_id == app_id {
                count += 1;
                let acc = m.last_access_ns.load(Ordering::Relaxed);
                if oldest.as_ref().is_none_or(|o| acc < o.2) {
                    oldest = Some((m.id, m.token.clone(), acc));
                }
            }
        }
        if count < MAX_MEDIA_RELAYS_PER_APP {
            break;
        }
        let Some((id, tok, _)) = oldest else { break };
        guard.media.remove(&id);
        guard.media_by_token.remove(&tok);
    }
    while guard.media.len() >= MAX_MEDIA_RELAYS_TOTAL {
        let oldest = guard
            .media
            .values()
            .min_by_key(|m| m.last_access_ns.load(Ordering::Relaxed))
            .map(|m| (m.id, m.token.clone()));
        let Some((id, tok)) = oldest else { break };
        guard.media.remove(&id);
        guard.media_by_token.remove(&tok);
    }
}

fn detach_if_idle(guard: &mut RelayState) -> Option<oneshot::Sender<()>> {
    if guard.streams.is_empty() && guard.media.is_empty() {
        guard.port = 0;
        guard.shutdown.take()
    } else {
        None
    }
}

struct RelayToolResult {
    playlist: String,
    base_url: String,
    state: Value,
    in_ad_break: bool,
    ads_skipped: i32,
}

fn parse_relay_tool_result(raw: &Value) -> Result<RelayToolResult, String> {
    if let Some(s) = raw.as_str() {
        return Ok(RelayToolResult {
            playlist: s.to_string(),
            base_url: String::new(),
            state: Value::Null,
            in_ad_break: false,
            ads_skipped: 0,
        });
    }
    let obj = raw
        .as_object()
        .ok_or_else(|| "tool result must be a string or object".to_string())?;
    let playlist = obj
        .get("playlist")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if playlist.is_empty() || playlist.len() > MAX_HLS_PLAYLIST_BYTES {
        return Err("invalid playlist length".to_string());
    }
    Ok(RelayToolResult {
        playlist,
        base_url: obj
            .get("base_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        state: obj.get("state").cloned().unwrap_or(Value::Null),
        in_ad_break: obj
            .get("in_ad_break")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        ads_skipped: obj.get("ads_skipped").and_then(Value::as_i64).unwrap_or(0) as i32,
    })
}

pub fn validate_relay_upstream_url(
    raw_uri: &str,
    base_url: &str,
    allow_insecure: bool,
) -> Result<String, String> {
    let raw = raw_uri.trim();
    if raw.is_empty() {
        return Err("empty URI".to_string());
    }
    let resolved = if !base_url.trim().is_empty() {
        let base = Url::parse(base_url.trim()).map_err(|e| e.to_string())?;
        base.join(raw).map_err(|e| e.to_string())?
    } else {
        Url::parse(raw).map_err(|e| e.to_string())?
    };
    let scheme = resolved.scheme();
    if scheme != "https" && !(allow_insecure && scheme == "http") {
        return Err(format!("disallowed scheme {scheme:?}"));
    }
    if resolved.host_str().unwrap_or("").is_empty() {
        return Err("missing host".to_string());
    }
    Ok(resolved.to_string())
}

pub fn rewrite_master_playlist<F>(
    text: &str,
    base_url: &str,
    allow_insecure: bool,
    mut register_variant: F,
) -> Result<String, String>
where
    F: FnMut(&str) -> usize,
{
    let mut out = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            out.push(line.to_string());
            continue;
        }
        let resolved = validate_relay_upstream_url(trimmed, base_url, allow_insecure)?;
        let idx = register_variant(&resolved);
        out.push(format!("v{idx}.m3u8"));
    }
    Ok(format!("{}\n", out.join("\n")))
}

pub fn rewrite_media_playlist<F>(
    text: &str,
    base_url: &str,
    allow_insecure: bool,
    mut proxy_seg: Option<F>,
) -> Result<String, String>
where
    F: FnMut(&str) -> String,
{
    let mut out = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            out.push(line.to_string());
            continue;
        }
        let resolved = validate_relay_upstream_url(trimmed, base_url, allow_insecure)?;
        if let Some(ref mut f) = proxy_seg {
            out.push(f(&resolved));
        } else {
            out.push(resolved);
        }
    }
    Ok(format!("{}\n", out.join("\n")))
}

async fn write_playlist(
    w: &mut tokio::net::tcp::OwnedWriteHalf,
    body: &str,
    is_head: bool,
) -> std::io::Result<()> {
    let len_str = body.len().to_string();
    let payload = if is_head { &[][..] } else { body.as_bytes() };
    write_http_response(
        w,
        200,
        "OK",
        &[
            ("Access-Control-Allow-Origin", "*"),
            ("Cache-Control", "no-store"),
            ("Content-Type", "application/vnd.apple.mpegurl"),
            ("Content-Length", &len_str),
        ],
        payload,
    )
    .await
}

async fn write_http_response(
    w: &mut tokio::net::tcp::OwnedWriteHalf,
    status: u16,
    reason: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    let mut has_cl = false;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("content-length") {
            has_cl = true;
        }
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    if !has_cl {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("Connection: close\r\n\r\n");
    w.write_all(head.as_bytes()).await?;
    if !body.is_empty() {
        w.write_all(body).await?;
    }
    w.flush().await
}

fn random_hex_16() -> String {
    let u = Uuid::new_v4();
    let sum = Sha256::digest(u.as_bytes());
    hex::encode(&sum[..16])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn hls_relay_serves_master_variant_and_local_media_ranges() {
        let relay = HlsRelay {
            allow_insecure_upstream: true,
            allow_local_upstream: true,
            ..HlsRelay::loopback_only()
        };
        let app_id = Uuid::now_v7();

        let stream = relay
            .start(
                app_id,
                HlsRelaySpec {
                    tool: "playlist".to_string(),
                    args: Map::new(),
                    proxy_segments: false,
                },
                Arc::new(|_tool, args| {
                    Box::pin(async move {
                        if args.get("mode").and_then(Value::as_str) == Some("master") {
                            Ok(json!({
                                "playlist": "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1280000\nhttps://cdn.example.com/720p.m3u8\n"
                            }))
                        } else {
                            Ok(json!({
                                "playlist": "#EXTM3U\n#EXTINF:4.0,\nseg1.ts\n",
                                "in_ad_break": false,
                                "ads_skipped": 2
                            }))
                        }
                    })
                }),
            )
            .await
            .unwrap();

        let client = reqwest::Client::new();
        let master = client
            .get(&stream.loopback_url)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(master.contains("v0.m3u8"));

        let variant_url = stream.loopback_url.replace("master.m3u8", "v0.m3u8");
        let media = client
            .get(&variant_url)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(media.contains("https://cdn.example.com/seg1.ts"));

        // Local media byte-range relay
        let payload = b"0123456789abcdefghij".to_vec();
        let payload_clone = payload.clone();
        let relayed = relay
            .start_media(
                app_id,
                Uuid::now_v7(),
                "video/mp4",
                payload.len() as i64,
                Arc::new(move |start, end, partial| {
                    let data = payload_clone.clone();
                    Box::pin(async move {
                        if partial {
                            Ok(data[start as usize..=end as usize].to_vec())
                        } else {
                            Ok(data)
                        }
                    })
                }),
            )
            .await
            .unwrap();

        let range_resp = client
            .get(&relayed.loopback_url)
            .header("Range", "bytes=4-9")
            .send()
            .await
            .unwrap();
        assert_eq!(range_resp.status(), 206);
        assert_eq!(range_resp.bytes().await.unwrap().as_ref(), b"456789");

        relay.stop(app_id, stream.id).unwrap();
        relay.stop_media(app_id, relayed.id).unwrap();
        relay.close();
    }
}
