//! Terminal WebSocket bridging, guest PTY wrapper, and shared constants used
//! by Desktop VMs.

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::task::{Context, Poll};

use axum::extract::ws::{Message, WebSocket};
use bytes::Bytes;
use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
use tokio_util::sync::CancellationToken;
use vesper_guest_proto::display::{DISPLAY_HEADER_SIZE, MAX_DISPLAY_FRAME_SIZE};

use super::microvm_backend::{guest_err, stdin_pipe_closable};
use super::sandbox_shared::DevPty;
use crate::microvm::driver::ByteStream;

/// The terminal locale inside guest VMs. Without a UTF-8 locale, tmux draws
/// non-ASCII box-drawing and prompt glyphs as `_`.
pub const DEV_TERMINAL_LANG: &str = "C.UTF-8";

/// Guest Nix profile path used by Desktop VM overlays.
pub const DEV_PROFILE_PATH: &str = "/home/node/.local/share/vesper-dev/profile";

/// One repository configured to be cloned/synced into `/workspace`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSpec {
    pub repo_url: String,
    pub directory: String,
}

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

/// Zero-reencode binary WebSocket relay for `PORT_DISPLAY` 6-byte envelopes
/// (`/api/v1/desktops/{id}/stream`).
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

/// Bridges an already-upgraded WebSocket (SwiftTerm / `DevTerminalConnection`
/// wire format: binary frames = PTY I/O, JSON `{"type":"resize",...}` frames =
/// terminal resize) to an interactive [`DevPty`] without mutex contention.
pub async fn pump_pty_websocket(ws: WebSocket, pty: Box<dyn DevPty>) {
    pump_pty_websocket_until(ws, pty, std::future::pending()).await;
}

/// Close the guest PTY on revocation too, even if the other end is stalled.
pub async fn pump_pty_websocket_until(
    mut ws: WebSocket,
    mut pty: Box<dyn DevPty>,
    revoked: impl Future<Output = ()>,
) {
    let cancel = CancellationToken::new();
    tokio::select! {biased;
        ()=revoked=>{},
        ()=relay_pty(&mut ws,&mut *pty,&cancel)=>{},
    }
    cancel.cancel();
    let _ = pty.close().await;
    let _ = ws.send(Message::Close(None)).await;
}

async fn relay_pty(ws: &mut WebSocket, pty: &mut dyn DevPty, cancel: &CancellationToken) {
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
                            let _ = pty.resize(cancel, ctrl.cols, ctrl.rows).await;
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn term_size_defaults_and_truncates() {
        assert_eq!(term_size(0, -1, 120, 36), (120, 36));
        assert_eq!(term_size(80, 24, 120, 36), (80, 24));
        assert_eq!(term_size(0x1_0050, 24, 120, 36), (0x0050, 24));
    }
}
