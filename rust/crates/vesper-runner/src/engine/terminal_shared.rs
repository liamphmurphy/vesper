//! Terminal WebSocket bridging, guest PTY wrapper, and shared constants used
//! by Step Into Run and Desktop VMs.

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::task::{Context, Poll};

use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use bytes::Bytes;
use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::auth::SESSION_COOKIE;
use vesper_guest_proto::display::{DISPLAY_HEADER_SIZE, MAX_DISPLAY_FRAME_SIZE};

use super::microvm_backend::{guest_err, stdin_pipe_closable};
use super::sandbox_shared::DevPty;
use crate::microvm::driver::ByteStream;

/// The terminal locale inside guest VMs. Without a UTF-8 locale, tmux draws
/// non-ASCII box-drawing and prompt glyphs as `_`.
pub const DEV_TERMINAL_LANG: &str = "C.UTF-8";

/// Guest Nix profile path used by Desktop VM overlays and Step Into Run shells.
pub const DEV_PROFILE_PATH: &str = "/home/node/.local/share/vesper-dev/profile";

/// One repository configured to be cloned/synced into `/workspace`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSpec {
    pub repo_url: String,
    pub directory: String,
}

/// Allocates and releases gateway ports for custom terminal WebSocket handlers.
pub trait TerminalPorts: Send + Sync {
    /// Allocates (or reuses) a gateway port for `key` and registers `handler`
    /// on it. Returns `None` when no gateway port is available.
    fn assign_port(&self, key: Uuid, handler: Router) -> Option<u16>;

    /// Unregisters any custom handler for `key` and returns its port to the
    /// pool.
    fn release_port(&self, key: Uuid);
}

/// Validates a browser session cookie for terminal WebSocket upgrades.
pub trait TerminalAuth: Send + Sync {
    fn valid_session<'a>(&'a self, token: &'a str) -> BoxFuture<'a, bool>;
}

/// Opens an interactive PTY for an upgraded terminal WebSocket connection.
pub(crate) type OpenPtyFn = Arc<
    dyn Fn(CancellationToken, i32, i32) -> BoxFuture<'static, io::Result<Box<dyn DevPty>>>
        + Send
        + Sync,
>;

#[derive(Deserialize)]
struct ResizeControl {
    #[serde(default, rename = "type")]
    typ: String,
    #[serde(default)]
    cols: i32,
    #[serde(default)]
    rows: i32,
}

/// Reads both streams to their ends into one buffer, keeping at most `limit`
/// bytes (still draining past it so the guest never blocks).
pub(crate) async fn collect_output(
    stdout: Option<DuplexStream>,
    stderr: Option<DuplexStream>,
    limit: usize,
) -> Vec<u8> {
    let combined = Arc::new(StdMutex::new(Vec::<u8>::new()));
    let mut tasks = Vec::new();
    for r in [stdout, stderr].into_iter().flatten() {
        let (mut r, combined) = (r, combined.clone());
        tasks.push(tokio::spawn(async move {
            let mut buf = vec![0u8; 16 << 10];
            while let Ok(n) = r.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let mut c = combined.lock().unwrap_or_else(|e| e.into_inner());
                if c.len() < limit {
                    c.extend_from_slice(&buf[..n]);
                }
            }
        }));
    }
    for t in tasks {
        let _ = t.await;
    }

    combined.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// An interactive terminal in a guest: reads the PTY's output, writes its input.
pub(crate) struct GuestPty {
    rp: Arc<vesper_guest_proto::RemoteProcess<Box<dyn ByteStream>>>,
    out: DuplexStream,
    input: DuplexStream,
    close_stdin: CancellationToken,
    closed: AtomicBool,
    /// Called after the hang-up (e.g., a run's PTY releases its VM lease here).
    on_close: StdMutex<Option<BoxFuture<'static, ()>>>,
    /// Signal before closing stdin (the run PTY's order).
    signal_first: bool,
}

impl GuestPty {
    pub(crate) fn new(
        mut rp: vesper_guest_proto::RemoteProcess<Box<dyn ByteStream>>,
        on_close: Option<BoxFuture<'static, ()>>,
        signal_first: bool,
    ) -> io::Result<GuestPty> {
        let out = rp
            .take_stdout()
            .ok_or_else(|| io::Error::other("microvm: pty has no output"))?;
        let close_stdin = CancellationToken::new();
        let input = stdin_pipe_closable(rp.stdin(), close_stdin.clone());
        Ok(GuestPty {
            rp: Arc::new(rp),
            out,
            input,
            close_stdin,
            closed: AtomicBool::new(false),
            on_close: StdMutex::new(on_close),
            signal_first,
        })
    }
}

impl AsyncRead for GuestPty {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.out).poll_read(cx, buf)
    }
}

impl AsyncWrite for GuestPty {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.input).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.input).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.input).poll_shutdown(cx)
    }
}

impl DevPty for GuestPty {
    fn resize<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        cols: i32,
        rows: i32,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move {
            if cols <= 0 || rows <= 0 {
                return Ok(());
            }
            self.rp
                .resize((rows & 0xffff) as u16, (cols & 0xffff) as u16)
                .await
                .map_err(guest_err)
        })
    }

    fn close(&self) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            if self.closed.swap(true, Ordering::SeqCst) {
                return Ok(());
            }
            if self.signal_first {
                let _ = self.rp.signal(1).await; // SIGHUP
                self.close_stdin.cancel();
            } else {
                self.close_stdin.cancel();
                let _ = self.rp.signal(1).await; // SIGHUP
            }
            let hook = self
                .on_close
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(h) = hook {
                h.await;
            }
            Ok(())
        })
    }
}

/// Converts requested terminal dimensions to 16-bit values, substituting
/// defaults when non-positive.
pub(crate) fn term_size(cols: i32, rows: i32, default_cols: u16, default_rows: u16) -> (u16, u16) {
    let c = if cols > 0 {
        (cols & 0xffff) as u16
    } else {
        default_cols
    };
    let r = if rows > 0 {
        (rows & 0xffff) as u16
    } else {
        default_rows
    };
    (c, r)
}

/// Extracts the non-empty `vesper_session` cookie value from HTTP headers.
pub(crate) fn extract_session_cookie(headers: &HeaderMap) -> Option<&str> {
    for hv in headers.get_all(axum::http::header::COOKIE) {
        let Ok(raw) = hv.to_str() else {
            continue;
        };
        for part in raw.split(';') {
            if let Some((name, value)) = part.split_once('=')
                && name.trim() == SESSION_COOKIE
            {
                let v = value.trim();
                if !v.is_empty() {
                    return Some(v);
                }
            }
        }
    }
    None
}

fn parse_term_dimensions(query: Option<&str>) -> (i32, i32) {
    let mut cols = 0i32;
    let mut rows = 0i32;
    if let Some(q) = query {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                match k {
                    "cols" => cols = v.parse::<i32>().unwrap_or(0),
                    "rows" => rows = v.parse::<i32>().unwrap_or(0),
                    _ => {}
                }
            }
        }
    }
    if cols <= 0 {
        cols = 120;
    }
    if rows <= 0 {
        rows = 36;
    }
    (cols, rows)
}

/// Factory callback opening a live `PORT_DISPLAY` byte stream for Step Into Run GUI.
pub(crate) type OpenDisplayFn = Arc<
    dyn Fn(CancellationToken) -> BoxFuture<'static, io::Result<Box<dyn ByteStream>>> + Send + Sync,
>;

/// Builds the `/ws` HTTP router for Step Into Run terminal sessions, enforcing
/// allowed `Origin` headers and session cookies before upgrading the WebSocket.
#[allow(dead_code)]
pub(crate) fn terminal_router(
    origins: Vec<String>,
    auth: Option<Arc<dyn TerminalAuth>>,
    attach_err_prefix: &'static str,
    open_pty: OpenPtyFn,
) -> Router {
    terminal_router_with_display(origins, auth, attach_err_prefix, open_pty, None)
}

/// Builds `/ws` plus optional `/display` (live `PORT_DISPLAY` binary relay)
/// sharing the same Origin and session cookie gate.
pub(crate) fn terminal_router_with_display(
    origins: Vec<String>,
    auth: Option<Arc<dyn TerminalAuth>>,
    attach_err_prefix: &'static str,
    open_pty: OpenPtyFn,
    open_display: Option<OpenDisplayFn>,
) -> Router {
    let origins = Arc::new(origins);
    let ws_origins = Arc::clone(&origins);
    let ws_auth = auth.clone();
    let mut router = Router::new().route(
        "/ws",
        get(move |req: Request| {
            let origins = Arc::clone(&ws_origins);
            let auth = ws_auth.clone();
            let open_pty = Arc::clone(&open_pty);
            async move {
                handle_terminal_ws(req, &origins, auth.as_deref(), attach_err_prefix, open_pty)
                    .await
            }
        }),
    );
    if let Some(open_display) = open_display {
        router = router.route(
            "/display",
            get(move |req: Request| {
                let origins = Arc::clone(&origins);
                let auth = auth.clone();
                let open_display = Arc::clone(&open_display);
                async move { handle_display_ws(req, &origins, auth.as_deref(), open_display).await }
            }),
        );
    }
    router
}

async fn handle_display_ws(
    req: Request,
    origins: &[String],
    auth: Option<&dyn TerminalAuth>,
    open_display: OpenDisplayFn,
) -> Response {
    let (mut parts, _body) = req.into_parts();
    let origin = parts
        .headers
        .get(axum::http::header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !origins.iter().any(|allowed| allowed == origin) {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let Some(token) = extract_session_cookie(&parts.headers) else {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    };
    let Some(auth) = auth else {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    };
    if !auth.valid_session(token).await {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    }
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws,
        Err(rej) => return rej.into_response(),
    };
    ws.on_upgrade(move |mut socket| async move {
        let cancel = CancellationToken::new();
        match open_display(cancel).await {
            Ok(stream) => pump_display_websocket(socket, stream).await,
            Err(err) => {
                if let Ok(notice) = vesper_guest_proto::display::encode_server_msg(
                    &vesper_guest_proto::display::DisplayServerMsg::ErrorNotice {
                        code: 503,
                        message: err.to_string(),
                    },
                ) {
                    let _ = socket.send(Message::Binary(notice)).await;
                }
                let _ = socket.send(Message::Close(None)).await;
            }
        }
    })
}

/// Reads one complete `PORT_DISPLAY` 6-byte-framed binary envelope from `r`.
pub async fn read_raw_display_envelope<R: tokio::io::AsyncRead + Unpin>(
    r: &mut R,
) -> io::Result<Vec<u8>> {
    let mut hdr = [0u8; DISPLAY_HEADER_SIZE];
    r.read_exact(&mut hdr).await?;
    let len = u32::from_be_bytes([hdr[2], hdr[3], hdr[4], hdr[5]]) as usize;
    if len > MAX_DISPLAY_FRAME_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("display frame too large ({len} > {MAX_DISPLAY_FRAME_SIZE})"),
        ));
    }
    let mut out = vec![0u8; DISPLAY_HEADER_SIZE + len];
    out[..DISPLAY_HEADER_SIZE].copy_from_slice(&hdr);
    if len > 0 {
        r.read_exact(&mut out[DISPLAY_HEADER_SIZE..]).await?;
    }
    Ok(out)
}

/// Zero-reencode binary WebSocket relay for `PORT_DISPLAY` 6-byte envelopes,
/// shared between `/api/v1/desktops/{id}/stream` and Step Into Run `/display`.
pub async fn pump_display_websocket(socket: WebSocket, stream: Box<dyn ByteStream>) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (mut guest_rd, mut guest_wr) = tokio::io::split(stream);

    let guest_to_ws = async {
        while let Ok(frame) = read_raw_display_envelope(&mut guest_rd).await {
            if ws_tx.send(Message::Binary(frame.into())).await.is_err() {
                break;
            }
        }
        let _ = ws_tx.close().await;
    };

    let ws_to_guest = async {
        while let Some(Ok(msg)) = ws_rx.next().await {
            match msg {
                Message::Binary(bytes) => {
                    if bytes.len() < DISPLAY_HEADER_SIZE {
                        break;
                    }
                    let payload_len =
                        u32::from_be_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]) as usize;
                    if payload_len > MAX_DISPLAY_FRAME_SIZE
                        || DISPLAY_HEADER_SIZE + payload_len != bytes.len()
                    {
                        break;
                    }
                    if guest_wr.write_all(&bytes).await.is_err() {
                        break;
                    }
                    if guest_wr.flush().await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) | Message::Text(_) => {}
            }
        }
        let _ = guest_wr.shutdown().await;
    };

    tokio::select! {
        () = guest_to_ws => {}
        () = ws_to_guest => {}
    }
}

async fn handle_terminal_ws(
    req: Request,
    origins: &[String],
    auth: Option<&dyn TerminalAuth>,
    attach_err_prefix: &'static str,
    open_pty: OpenPtyFn,
) -> Response {
    let (mut parts, _body) = req.into_parts();
    // The session cookie is SameSite=Strict, which keeps other sites out but
    // not other origins on this one: a playground on a neighbouring port gets
    // the cookie too. Only Vesper's own pages may open the terminal.
    let origin = parts
        .headers
        .get(axum::http::header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !origins.iter().any(|allowed| allowed == origin) {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let Some(token) = extract_session_cookie(&parts.headers) else {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    };
    let Some(auth) = auth else {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    };
    if !auth.valid_session(token).await {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    }
    let (cols, rows) = parse_term_dimensions(parts.uri.query());
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws,
        Err(rej) => return rej.into_response(),
    };
    ws.on_upgrade(move |socket| pump_terminal_ws(socket, cols, rows, attach_err_prefix, open_pty))
}

async fn pump_terminal_ws(
    mut ws: WebSocket,
    cols: i32,
    rows: i32,
    attach_err_prefix: &'static str,
    open_pty: OpenPtyFn,
) {
    let cancel = CancellationToken::new();
    let pty = match open_pty(cancel.clone(), cols, rows).await {
        Ok(pty) => pty,
        Err(err) => {
            let msg = format!("\r\n{attach_err_prefix}{err}\r\n");
            let _ = ws.send(Message::Text(msg.into())).await;
            let _ = ws.send(Message::Close(None)).await;
            return;
        }
    };
    pump_pty_websocket_with_cancel(ws, pty, cancel).await;
}

/// Bridges an already-upgraded WebSocket (SwiftTerm / `DevTerminalConnection`
/// wire format: binary frames = PTY I/O, JSON `{"type":"resize",...}` frames =
/// terminal resize) to an interactive [`DevPty`] without mutex contention.
pub async fn pump_pty_websocket(ws: WebSocket, pty: Box<dyn DevPty>) {
    pump_pty_websocket_with_cancel(ws, pty, CancellationToken::new()).await;
}

async fn pump_pty_websocket_with_cancel(
    mut ws: WebSocket,
    mut pty: Box<dyn DevPty>,
    cancel: CancellationToken,
) {
    let mut buf = vec![0u8; 32 * 1024];
    loop {
        tokio::select! {
            read_res = pty.read(&mut buf) => {
                match read_res {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if ws
                            .send(Message::Binary(Bytes::copy_from_slice(&buf[..n])))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
            ws_msg = ws.recv() => {
                match ws_msg {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    Some(Ok(msg)) => {
                        let raw: &[u8] = match &msg {
                            Message::Text(t) => t.as_bytes(),
                            Message::Binary(b) => b.as_ref(),
                            _ => continue,
                        };
                        if raw.first() == Some(&b'{')
                            && let Ok(ctrl) = serde_json::from_slice::<ResizeControl>(raw)
                            && ctrl.typ == "resize"
                        {
                            let _ = pty.resize(&cancel, ctrl.cols, ctrl.rows).await;
                            continue;
                        }
                        if let Err(err) = pty.write_all(raw).await
                            && err.kind() != io::ErrorKind::UnexpectedEof
                        {
                            break;
                        }
                    }
                }
            }
        }
    }

    cancel.cancel();
    let _ = pty.close().await;
    let _ = ws.send(Message::Close(None)).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;

    struct RejectAllAuth;

    impl TerminalAuth for RejectAllAuth {
        fn valid_session<'a>(&'a self, _token: &'a str) -> BoxFuture<'a, bool> {
            Box::pin(async { false })
        }
    }

    fn noop_open_pty() -> OpenPtyFn {
        Arc::new(|_cancel, _cols, _rows| {
            Box::pin(async { Err(io::Error::other("not expected to open pty")) })
        })
    }

    #[tokio::test]
    async fn terminal_router_rejects_unauthenticated() {
        let app = terminal_router(
            vec!["http://localhost:8080".to_string()],
            Some(Arc::new(RejectAllAuth)),
            "[vesper] failed to attach terminal: ",
            noop_open_pty(),
        );
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/ws")
                    .header("origin", "http://localhost:8080")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn terminal_router_rejects_other_origins() {
        for origin in ["", "http://localhost:8091", "https://evil.example"] {
            let app = terminal_router(
                vec!["http://localhost:8080".to_string()],
                Some(Arc::new(RejectAllAuth)),
                "[vesper] failed to attach terminal: ",
                noop_open_pty(),
            );
            let mut req = Request::builder()
                .uri("/ws")
                .header("cookie", format!("{SESSION_COOKIE}=stolen"));
            if !origin.is_empty() {
                req = req.header("origin", origin);
            }
            let resp = app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::FORBIDDEN,
                "Origin {origin:?}: status = {:?}, want 403",
                resp.status()
            );
        }
    }

    #[test]
    fn term_size_defaults_and_truncates() {
        assert_eq!(term_size(0, -1, 120, 36), (120, 36));
        assert_eq!(term_size(80, 24, 120, 36), (80, 24));
        assert_eq!(term_size(0x1_0050, 24, 120, 36), (0x0050, 24));
    }
}
