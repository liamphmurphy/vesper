//! Host-side client for `vesper-guest-agent` on `PORT_RPC`.
//!
//! Like the Go client, every call dials its own connection and sends exactly
//! one request with id 1; nothing is multiplexed. Unary calls close the
//! connection after the response, `open_file` keeps it for the file stream and
//! `start_exec` keeps it for the process's stdio.
//!
//! Cancellation replaces Go's `context.Context`: dropping a call's future
//! drops its connection, which is what Go's deadline/`AfterFunc` close does.
//! Bound a call with `tokio::time::timeout` for a deadline.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use bytes::Bytes;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use tokio::io::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf, ReadHalf, WriteHalf,
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::error::{Error, Result};
use crate::proto::*;

/// How long [`RemoteProcess::kill`] waits for the guest to report the exit
/// before it hangs up the stream.
pub const KILL_GRACE: Duration = Duration::from_secs(10);

/// Largest stdin payload per `FRAME_STDIN`, matching the Go client.
const STDIN_CHUNK: usize = 64 << 10;

/// Buffer between the exec read loop and the caller's stdout/stderr readers.
/// It is small on purpose: like Go's `io.Pipe`, output nobody reads must push
/// back on the guest instead of piling up in host memory.
const PIPE_BUFFER: usize = 64 << 10;

/// SIGKILL; the guest delivers it to the process group.
const SIGKILL: u32 = 9;

/// Opens a fresh connection to the guest's `PORT_RPC`.
///
/// Implemented for any `Fn() -> impl Future<Output = io::Result<Conn>>`.
pub trait Dial: Send + Sync {
    type Conn: AsyncRead + AsyncWrite + Unpin + Send + 'static;
    fn dial(&self) -> impl Future<Output = io::Result<Self::Conn>> + Send;
}

impl<F, Fut, C> Dial for F
where
    F: Fn() -> Fut + Send + Sync,
    Fut: Future<Output = io::Result<C>> + Send,
    C: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    type Conn = C;
    fn dial(&self) -> impl Future<Output = io::Result<C>> + Send {
        self()
    }
}

/// Calls `vesper-guest-agent` over `PORT_RPC` streams.
#[derive(Clone)]
pub struct Client<D> {
    dial: D,
}

/// Payload type for requests that send no `v` (Go's nil payload).
const NO_PAYLOAD: Option<&()> = None;

impl<D: Dial> Client<D> {
    pub fn new(dial: D) -> Self {
        Client { dial }
    }

    async fn request<P: Serialize + ?Sized>(
        &self,
        op: &str,
        payload: Option<&P>,
    ) -> Result<D::Conn> {
        let mut conn = self.dial.dial().await?;
        write_request(&mut conn, 1, op, payload).await?;
        Ok(conn)
    }

    async fn call<P, T>(&self, op: &str, payload: Option<&P>) -> Result<T>
    where
        P: Serialize + ?Sized,
        T: DeserializeOwned + Default,
    {
        let mut conn = self.request(op, payload).await?;
        read_response(&mut conn).await
    }

    /// A unary call whose response value, if any, is ignored.
    async fn call_unit<P: Serialize + ?Sized>(&self, op: &str, payload: Option<&P>) -> Result<()> {
        let mut conn = self.request(op, payload).await?;
        read_response_raw(&mut conn).await.map(drop)
    }

    pub async fn ping(&self) -> Result<PingResp> {
        self.call(OP_PING, NO_PAYLOAD).await
    }

    pub async fn write_files(&self, files: Vec<FileWrite>) -> Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        self.call_unit(OP_WRITE_FILES, Some(&WriteFilesReq { files }))
            .await
    }

    pub async fn stat(&self, path: &str) -> Result<StatResp> {
        let req = StatReq {
            path: path.to_owned(),
        };
        self.call(OP_STAT, Some(&req)).await
    }

    pub async fn walk_dir(&self, root: &str, max_depth: i64) -> Result<Vec<DirEntry>> {
        let req = WalkDirReq {
            root: root.to_owned(),
            max_depth,
        };
        let out: WalkDirResp = self.call(OP_WALK_DIR, Some(&req)).await?;
        Ok(out.entries)
    }

    pub async fn unlink_paths(&self, paths: Vec<String>, recursive: bool) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        self.call_unit(OP_UNLINK_PATHS, Some(&UnlinkPathsReq { paths, recursive }))
            .await
    }

    pub async fn sync_and_drop_caches(&self) -> Result<()> {
        self.call_unit(OP_SYNC_AND_DROP_CACHES, NO_PAYLOAD).await
    }

    /// Starts the in-guest nix-daemon (idempotent).
    pub async fn start_nix_daemon(&self) -> Result<()> {
        self.call_unit(OP_START_NIX_DAEMON, Some(&Empty {})).await
    }

    /// Starts (or ensures) the headless Wayland desktop compositor inside the
    /// guest and returns the active display geometry and vsock port.
    pub async fn start_desktop(&self, req: &StartDesktopReq) -> Result<StartDesktopResp> {
        self.call(OP_START_DESKTOP, Some(req)).await
    }

    /// Stops the headless Wayland desktop compositor inside the guest.
    pub async fn stop_desktop(&self) -> Result<()> {
        self.call_unit(OP_STOP_DESKTOP, Some(&Empty {})).await
    }

    pub async fn start_dockerd(&self, registry_mirror: &str) -> Result<()> {
        let req = StartDockerdReq {
            registry_mirror: registry_mirror.to_owned(),
        };
        self.call_unit(OP_START_DOCKERD, Some(&req)).await
    }

    /// Serves a Docker API for one turn (dockerd must be started) and returns
    /// its unix socket path inside the guest.
    pub async fn open_docker_guard(&self, key: &str) -> Result<String> {
        let req = DockerGuardReq {
            key: key.to_owned(),
        };
        let out: OpenDockerGuardResp = self.call(OP_OPEN_DOCKER_GUARD, Some(&req)).await?;
        Ok(out.socket)
    }

    /// Stops a turn's Docker guard and removes the containers, networks and
    /// volumes the turn created. Closing an unknown key cleans up too.
    pub async fn close_docker_guard(&self, key: &str) -> Result<()> {
        let req = DockerGuardReq {
            key: key.to_owned(),
        };
        self.call_unit(OP_CLOSE_DOCKER_GUARD, Some(&req)).await
    }

    pub async fn ensure_bridge_aliases(&self, aliases: BTreeMap<String, String>) -> Result<()> {
        self.call_unit(
            OP_ENSURE_BRIDGE_ALIASES,
            Some(&EnsureBridgeAliasesReq { aliases }),
        )
        .await
    }

    pub async fn check_tcp_port(&self, port: u16) -> Result<bool> {
        let out: CheckTcpPortResp = self
            .call(OP_CHECK_TCP_PORT, Some(&CheckTcpPortReq { port }))
            .await?;
        Ok(out.listening)
    }

    pub async fn shutdown(&self) -> Result<()> {
        self.call_unit(OP_SHUTDOWN, NO_PAYLOAD).await
    }

    /// Opens a streaming file reader over a dedicated connection. `limit <= 0`
    /// reads to the end of the file.
    pub async fn open_file(
        &self,
        path: &str,
        offset: i64,
        limit: i64,
    ) -> Result<RemoteFile<D::Conn>> {
        let req = ReadFileReq {
            path: path.to_owned(),
            offset,
            limit,
        };
        let mut conn = self.request(OP_READ_FILE, Some(&req)).await?;
        read_response_raw(&mut conn).await?;
        Ok(RemoteFile::new(conn))
    }

    /// Reads up to `limit` bytes (the whole file if `limit <= 0`).
    pub async fn read_file(&self, path: &str, limit: i64) -> Result<Vec<u8>> {
        let mut file = self.open_file(path, 0, limit).await?;
        let mut out = Vec::new();
        file.read_to_end(&mut out).await?;
        Ok(out)
    }

    /// Launches a command inside the guest and starts streaming its stdio.
    ///
    /// Dropping this future before it resolves hangs up the connection, which
    /// is how a caller bounds a guest that takes the request and never answers.
    /// Once it resolves, the [`RemoteProcess`] governs the stream.
    pub async fn start_exec(&self, req: &ExecReq) -> Result<RemoteProcess<D::Conn>> {
        let mut conn = self.request(OP_EXEC_START, Some(req)).await?;
        read_response_raw(&mut conn).await?;
        Ok(RemoteProcess::spawn(conn))
    }
}

/// The file stream of [`Client::open_file`], read through `AsyncRead`.
///
/// Like Go's reader, a connection that ends exactly on a frame boundary
/// without `FRAME_FILE_EOF` reads as a clean end of file.
#[derive(Debug)]
pub struct RemoteFile<C> {
    conn: C,
    hdr: [u8; FRAME_HEADER_SIZE],
    hdr_filled: usize,
    body: Option<Vec<u8>>,
    body_filled: usize,
    chunk: Bytes,
    eof: bool,
}

impl<C: AsyncRead + Unpin> RemoteFile<C> {
    fn new(conn: C) -> Self {
        RemoteFile {
            conn,
            hdr: [0; FRAME_HEADER_SIZE],
            hdr_filled: 0,
            body: None,
            body_filled: 0,
            chunk: Bytes::new(),
            eof: false,
        }
    }

    /// `read_frame` as a resumable poll: partial header/body bytes survive a
    /// `Pending`, which an `async fn` held across `poll_read` calls could not.
    fn poll_frame(&mut self, cx: &mut Context<'_>) -> Poll<Result<Frame>> {
        while self.hdr_filled < FRAME_HEADER_SIZE {
            let mut rb = ReadBuf::new(&mut self.hdr[self.hdr_filled..]);
            ready!(Pin::new(&mut self.conn).poll_read(cx, &mut rb))?;
            let n = rb.filled().len();
            if n == 0 {
                return Poll::Ready(Err(if self.hdr_filled == 0 {
                    Error::Eof
                } else {
                    Error::UnexpectedEof
                }));
            }
            self.hdr_filled += n;
        }
        let h = self.hdr;
        let body = match &mut self.body {
            Some(body) => body,
            None => {
                let len = u32::from_be_bytes([h[5], h[6], h[7], h[8]]) as usize;
                if len > MAX_FRAME_SIZE {
                    return Poll::Ready(Err(Error::FrameTooLarge {
                        len,
                        max: MAX_FRAME_SIZE,
                    }));
                }
                self.body_filled = 0;
                self.body.insert(vec![0; len])
            }
        };
        while self.body_filled < body.len() {
            let mut rb = ReadBuf::new(&mut body[self.body_filled..]);
            ready!(Pin::new(&mut self.conn).poll_read(cx, &mut rb))?;
            let n = rb.filled().len();
            if n == 0 {
                return Poll::Ready(Err(if self.body_filled == 0 {
                    Error::Eof
                } else {
                    Error::UnexpectedEof
                }));
            }
            self.body_filled += n;
        }
        self.hdr_filled = 0;
        let data = self.body.take().unwrap_or_default();
        Poll::Ready(Ok(Frame {
            frame_type: h[0],
            id: u32::from_be_bytes([h[1], h[2], h[3], h[4]]),
            data: Bytes::from(data),
        }))
    }
}

impl<C: AsyncRead + Unpin> AsyncRead for RemoteFile<C> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            if !this.chunk.is_empty() {
                let n = this.chunk.len().min(buf.remaining());
                buf.put_slice(&this.chunk.split_to(n));
                return Poll::Ready(Ok(()));
            }
            if this.eof {
                return Poll::Ready(Ok(()));
            }
            let frame = match ready!(this.poll_frame(cx)) {
                Ok(frame) => frame,
                // Go hands ReadFrame's io.EOF straight to the caller, which
                // reads it as end of file; keep that.
                Err(Error::Eof) => return Poll::Ready(Ok(())),
                Err(e) => return Poll::Ready(Err(e.into_io())),
            };
            match frame.frame_type {
                FRAME_FILE_CHUNK => this.chunk = frame.data,
                FRAME_FILE_EOF => {
                    this.eof = true;
                    return Poll::Ready(Ok(()));
                }
                FRAME_FILE_ERROR => {
                    this.eof = true;
                    let msg = String::from_utf8_lossy(&frame.data).into_owned();
                    return Poll::Ready(Err(Error::FileRead(msg).into_io()));
                }
                other => return Poll::Ready(Err(Error::UnexpectedFileFrame(other).into_io())),
            }
        }
    }
}

type ExitSlot = Option<Result<ExecExit>>;

/// A process running inside the guest, started by [`Client::start_exec`].
///
/// A background task reads the stream until `FRAME_EXEC_EXIT`, the connection
/// ends or [`close`](Self::close) is called; then it publishes the outcome for
/// [`wait`](Self::wait), ends stdout/stderr and drops the connection. Dropping
/// the handle does not stop that task, matching Go: the stream lives until the
/// guest reports the exit. Call `close` to hang up early.
pub struct RemoteProcess<C> {
    writer: Arc<SyncWriter<WriteHalf<C>>>,
    closed: CancellationToken,
    exit: watch::Receiver<ExitSlot>,
    stdout: Option<DuplexStream>,
    stderr: Option<DuplexStream>,
    kill_armed: AtomicBool,
}

impl<C> RemoteProcess<C>
where
    C: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    fn spawn(conn: C) -> Self {
        let (rd, wr) = tokio::io::split(conn);
        let writer = Arc::new(SyncWriter::new(wr));
        let closed = CancellationToken::new();
        let (exit_tx, exit_rx) = watch::channel(None);
        let (stdout, stdout_w) = tokio::io::duplex(PIPE_BUFFER);
        let (stderr, stderr_w) = tokio::io::duplex(PIPE_BUFFER);
        tokio::spawn(read_loop(
            rd,
            stdout_w,
            stderr_w,
            Arc::clone(&writer),
            closed.clone(),
            exit_tx,
        ));
        RemoteProcess {
            writer,
            closed,
            exit: exit_rx,
            stdout: Some(stdout),
            stderr: Some(stderr),
            kill_armed: AtomicBool::new(false),
        }
    }

    /// The process's stdout; `None` after the first call. Unread output backs
    /// up the whole stream, stderr and the exit report included.
    pub fn take_stdout(&mut self) -> Option<DuplexStream> {
        self.stdout.take()
    }

    /// The process's stderr; `None` after the first call.
    pub fn take_stderr(&mut self) -> Option<DuplexStream> {
        self.stderr.take()
    }

    /// A writer for the process's stdin.
    pub fn stdin(&self) -> RemoteStdin<C> {
        RemoteStdin {
            writer: Arc::clone(&self.writer),
            closed: self.closed.clone(),
            eof_sent: false,
        }
    }

    pub async fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        let f = Frame::new(FRAME_RESIZE, 1, encode_resize(rows, cols).to_vec());
        write_unless_closed(&self.writer, &self.closed, &f).await
    }

    pub async fn signal(&self, sig: u32) -> Result<()> {
        let f = Frame::new(FRAME_SIGNAL, 1, encode_signal(sig).to_vec());
        write_unless_closed(&self.writer, &self.closed, &f).await
    }

    /// Sends SIGKILL and makes sure [`wait`](Self::wait) returns: if the guest
    /// hasn't reported the exit within `grace` (it may be wedged, or the stream
    /// backed up behind output nobody reads), the stream is closed and `wait`
    /// returns an error.
    pub async fn kill(&self, grace: Duration) -> Result<()> {
        if let Err(e) = self.signal(SIGKILL).await {
            self.close();
            return Err(e);
        }
        if !self.kill_armed.swap(true, Ordering::AcqRel) {
            let closed = self.closed.clone();
            let mut exit = self.exit.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = exit.wait_for(Option::is_some) => {}
                    () = closed.cancelled() => {}
                    () = tokio::time::sleep(grace) => closed.cancel(),
                }
            });
        }
        Ok(())
    }

    /// Waits for the exit report. Every caller gets the same outcome.
    pub async fn wait(&self) -> Result<ExecExit> {
        let mut exit = self.exit.clone();
        match exit.wait_for(Option::is_some).await {
            Ok(slot) => slot.clone().unwrap_or(Err(Error::Closed)),
            // The read loop always publishes before it ends; a dropped sender
            // means the runtime tore the task down.
            Err(_) => Err(Error::Closed),
        }
    }

    /// Hangs up the stream (unblocking `wait` if the guest never answers).
    pub fn close(&self) {
        self.closed.cancel();
    }
}

/// Writes `f` unless the stream is closed. Racing the close token keeps a
/// write blocked on a backed-up connection from outliving `close`, as Go's
/// `conn.Close` unblocks a pending `Write`.
async fn write_unless_closed<W: AsyncWrite + Unpin>(
    writer: &SyncWriter<W>,
    closed: &CancellationToken,
    f: &Frame,
) -> Result<()> {
    tokio::select! {
        biased;
        () = closed.cancelled() => Err(Error::Closed),
        r = writer.write_frame(f) => r,
    }
}

async fn read_loop<C: AsyncRead + AsyncWrite + Unpin>(
    mut rd: ReadHalf<C>,
    mut stdout: DuplexStream,
    mut stderr: DuplexStream,
    writer: Arc<SyncWriter<WriteHalf<C>>>,
    closed: CancellationToken,
    exit_tx: watch::Sender<ExitSlot>,
) {
    let outcome = tokio::select! {
        biased;
        () = closed.cancelled() => Err(Error::Closed),
        r = pump(&mut rd, &mut stdout, &mut stderr) => r,
    };
    // Go's order: publish the exit, then end the pipes, then close the conn.
    exit_tx.send_replace(Some(outcome));
    drop(stdout);
    drop(stderr);
    // Cancel first so a stdin write stuck on the conn lets go of the writer
    // lock; dropping both halves then closes the connection.
    closed.cancel();
    writer.close().await;
    drop(rd);
}

async fn pump<R: AsyncRead + Unpin>(
    rd: &mut R,
    stdout: &mut DuplexStream,
    stderr: &mut DuplexStream,
) -> Result<ExecExit> {
    loop {
        let f = read_frame(rd).await?;
        match f.frame_type {
            FRAME_STDOUT => forward(stdout, &f.data).await,
            FRAME_STDERR => forward(stderr, &f.data).await,
            FRAME_EXEC_EXIT => return Ok(serde_json::from_slice(&f.data)?),
            other => return Err(Error::UnexpectedExecFrame(other)),
        }
    }
}

async fn forward(pipe: &mut DuplexStream, data: &[u8]) {
    if data.is_empty() {
        return;
    }
    // A caller that dropped its reader has stopped caring about this stream;
    // keep reading so the exit report still arrives (Go ignores the same
    // pipe write error).
    let _ = pipe.write_all(data).await;
}

/// The stdin of a [`RemoteProcess`].
pub struct RemoteStdin<C> {
    writer: Arc<SyncWriter<WriteHalf<C>>>,
    closed: CancellationToken,
    eof_sent: bool,
}

impl<C: AsyncWrite + Unpin> RemoteStdin<C> {
    /// Sends `data` as one or more `FRAME_STDIN` frames of at most 64 KiB.
    pub async fn write_all(&mut self, data: &[u8]) -> Result<()> {
        if self.eof_sent {
            return Err(Error::ClosedPipe);
        }
        for chunk in data.chunks(STDIN_CHUNK) {
            let f = Frame::new(FRAME_STDIN, 1, Bytes::copy_from_slice(chunk));
            write_unless_closed(&self.writer, &self.closed, &f).await?;
        }
        Ok(())
    }

    /// Closes the child's stdin (`FRAME_STDIN_EOF`); later calls do nothing.
    pub async fn close(&mut self) -> Result<()> {
        if self.eof_sent {
            return Ok(());
        }
        self.eof_sent = true;
        let f = Frame::new(FRAME_STDIN_EOF, 1, Bytes::new());
        write_unless_closed(&self.writer, &self.closed, &f).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::DuplexStream;

    fn pipe_dialer(
        guest: impl Fn(DuplexStream) + Send + Sync + Clone + 'static,
    ) -> impl Dial<Conn = DuplexStream> {
        move || {
            let guest = guest.clone();
            async move {
                let (host, g) = tokio::io::duplex(1024);
                guest(g);
                Ok(host)
            }
        }
    }

    // A guest that accepts an exec request and never answers must not hold
    // start_exec past its deadline, and the deadline hangs up the connection.
    #[tokio::test]
    async fn start_exec_honours_deadline_while_waiting_to_start() {
        let (hung_up_tx, hung_up_rx) = tokio::sync::oneshot::channel::<()>();
        let hung_up_tx = Arc::new(std::sync::Mutex::new(Some(hung_up_tx)));
        let c = Client::new(pipe_dialer(move |mut guest| {
            let hung_up_tx = Arc::clone(&hung_up_tx);
            tokio::spawn(async move {
                read_frame(&mut guest).await.unwrap();
                // Never answers; returns once the host hangs up.
                assert!(read_frame(&mut guest).await.is_err());
                if let Some(tx) = hung_up_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
            });
        }));
        let req = ExecReq {
            argv: vec!["true".into()],
            ..Default::default()
        };
        let res = tokio::time::timeout(Duration::from_millis(100), c.start_exec(&req)).await;
        assert!(
            res.is_err(),
            "start_exec must still be waiting at the deadline"
        );
        tokio::time::timeout(Duration::from_secs(5), hung_up_rx)
            .await
            .expect("the guest never saw the hang-up")
            .unwrap();
    }

    // A guest whose stderr nobody reads backs up the whole exec stream, so the
    // exit it reports after SIGKILL never arrives. Kill must still end wait.
    #[tokio::test]
    async fn kill_ends_wait_when_stream_is_backed_up() {
        let c = Client::new(pipe_dialer(|guest| {
            tokio::spawn(async move {
                let (mut rd, wr) = tokio::io::split(guest);
                read_frame(&mut rd).await.unwrap();
                let sw = SyncWriter::new(wr);
                let ok = Response {
                    id: 1,
                    ..Default::default()
                };
                if write_json_frame(&sw, FRAME_RESP, 1, &ok).await.is_err() {
                    return;
                }
                // Read (and ignore) the signal, but never send the exit: the
                // host is still blocked delivering stderr.
                tokio::spawn(async move { while read_frame(&mut rd).await.is_ok() {} });
                let noise = Frame::new(FRAME_STDERR, 1, &b"noise\n"[..]);
                while sw.write_frame(&noise).await.is_ok() {}
            });
        }));
        let req = ExecReq {
            argv: vec!["claude".into()],
            ..Default::default()
        };
        let rp = c.start_exec(&req).await.unwrap();
        rp.kill(Duration::from_millis(50)).await.unwrap();
        let res = tokio::time::timeout(Duration::from_secs(5), rp.wait())
            .await
            .expect("wait still blocked 5s after kill");
        assert!(matches!(res, Err(Error::Closed)), "got {res:?}");
    }
}
