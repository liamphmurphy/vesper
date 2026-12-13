//! Constants, message types and framing for the vsock protocol between the
//! host microVM driver and `vesper-guest-agent` (guest PID 1).
//!
//! # Frame layout (`PORT_RPC`)
//!
//! ```text
//! +---------+-------------+--------------+----------------+
//! | type u8 | id u32 (BE) | len u32 (BE) | len bytes data |
//! +---------+-------------+--------------+----------------+
//! ```
//!
//! The 9-byte header is big-endian; `len` is at most [`MAX_FRAME_SIZE`] and
//! a zero `len` carries no data bytes. A connection starts with one
//! `FRAME_REQ` ([`Request`] JSON) and the guest answers with one `FRAME_RESP`
//! ([`Response`] JSON). Exec and read-file connections then stream typed
//! frames on the same connection (see the `FRAME_*` constants).
//!
//! The other ports use tiny fixed headers instead of frames: an egress TCP
//! header `[ipv4(4)][port u16 BE]`, RFC 1035 DNS-over-TCP length framing
//! `[len u16 BE][packet]`, and a playground header `[port u16 BE]`.
//!
//! None of the read functions are cancel-safe: dropping one mid-read loses the
//! bytes already consumed, so abandon the connection after cancelling.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};

use bytes::Bytes;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Mutex;

use crate::error::{Error, Result};
use crate::json::{base64_bytes, is_zero, marshal, marshal_raw, null_as_default};

// Well-known AF_VSOCK ports between host (CID 2) and guest (CID >= 3).
/// host -> guest control/exec RPC
pub const PORT_RPC: u32 = 1024;
/// guest -> host proxied TCP stream
pub const PORT_EGRESS_TCP: u32 = 1025;
/// guest -> host synthetic DNS over length-framed stream
pub const PORT_EGRESS_DNS: u32 = 1026;
/// guest -> host boot readiness ping
pub const PORT_READY: u32 = 1027;
/// host -> guest docker-raw.sock bridge (CID 2 only)
pub const PORT_DOCKER: u32 = 1028;
/// host -> guest localhost port forwarder
pub const PORT_PLAYGROUND: u32 = 2000;
/// host -> guest graphical Wayland display/input/clipboard/audio binary stream
pub const PORT_DISPLAY: u32 = 2001;

/// Largest frame payload either side accepts (16 MiB).
pub const MAX_FRAME_SIZE: usize = 16 << 20;

// Frame types on PORT_RPC connections.
/// JSON [`Request`] envelope
pub const FRAME_REQ: u8 = 1;
/// JSON [`Response`] envelope
pub const FRAME_RESP: u8 = 2;
/// raw stdin bytes (host -> guest)
pub const FRAME_STDIN: u8 = 10;
/// close child stdin (host -> guest)
pub const FRAME_STDIN_EOF: u8 = 11;
/// raw stdout bytes (guest -> host)
pub const FRAME_STDOUT: u8 = 12;
/// raw stderr bytes (guest -> host)
pub const FRAME_STDERR: u8 = 13;
/// `[rows u16][cols u16]` BE (host -> guest)
pub const FRAME_RESIZE: u8 = 14;
/// `[sig u32]` BE (host -> guest)
pub const FRAME_SIGNAL: u8 = 15;
/// JSON [`ExecExit`] (guest -> host)
pub const FRAME_EXEC_EXIT: u8 = 16;
/// raw file chunk for read_file (guest -> host)
pub const FRAME_FILE_CHUNK: u8 = 17;
/// empty end-of-file marker (guest -> host)
pub const FRAME_FILE_EOF: u8 = 18;
/// UTF-8 error string for read_file (guest -> host)
pub const FRAME_FILE_ERROR: u8 = 19;

// RPC operations.
pub const OP_PING: &str = "ping";
pub const OP_EXEC_START: &str = "exec_start";
pub const OP_WRITE_FILES: &str = "write_files";
pub const OP_STAT: &str = "stat";
pub const OP_READ_FILE: &str = "read_file";
pub const OP_WALK_DIR: &str = "walk_dir";
pub const OP_UNLINK_PATHS: &str = "unlink_paths";
pub const OP_SYNC_AND_DROP_CACHES: &str = "sync_drop_caches";
/// Discards the free blocks of the writable disks (`FITRIM`) so a sparse
/// host image can shrink. Guests that predate it answer "unknown op".
pub const OP_TRIM_FILESYSTEMS: &str = "trim_filesystems";
pub const OP_START_DOCKERD: &str = "start_dockerd";
pub const OP_OPEN_DOCKER_GUARD: &str = "open_docker_guard";
pub const OP_CLOSE_DOCKER_GUARD: &str = "close_docker_guard";
pub const OP_START_NIX_DAEMON: &str = "start_nix_daemon";
pub const OP_ENSURE_BRIDGE_ALIASES: &str = "ensure_bridge_aliases";
pub const OP_CHECK_TCP_PORT: &str = "check_tcp_port";
pub const OP_START_DESKTOP: &str = "start_desktop";
pub const OP_STOP_DESKTOP: &str = "stop_desktop";
pub const OP_SHUTDOWN: &str = "shutdown";

/// Marks everything a turn creates through its Docker guard; its value is the
/// turn's key. It matches the Docker backend's proxy label.
pub const DOCKER_GUARD_LABEL: &str = "dev.vesper.proxy";

/// Sent inside `FRAME_REQ`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Request {
    pub op: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub v: Option<Box<RawValue>>,
}

/// Returned inside `FRAME_RESP` for unary RPCs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Response {
    #[serde(skip_serializing_if = "is_zero")]
    pub id: u32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub err: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub v: Option<Box<RawValue>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PingResp {
    pub version: String,
    pub boot_time_ns: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileWrite {
    pub path: String,
    #[serde(with = "base64_bytes")]
    pub data: Vec<u8>,
    #[serde(skip_serializing_if = "is_zero")]
    pub mode: u32,
    #[serde(skip_serializing_if = "is_zero")]
    pub uid: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub gid: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExecReq {
    #[serde(deserialize_with = "null_as_default")]
    pub argv: Vec<String>,
    #[serde(
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "null_as_default"
    )]
    pub env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub dir: String,
    pub uid: i64,
    pub gid: i64,
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_as_default"
    )]
    pub files: Vec<FileWrite>,
    #[serde(skip_serializing_if = "is_zero")]
    pub tty: bool,
    #[serde(skip_serializing_if = "is_zero")]
    pub rows: u16,
    #[serde(skip_serializing_if = "is_zero")]
    pub cols: u16,
    #[serde(skip_serializing_if = "is_zero")]
    pub memory_limit_bytes: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub pids_limit: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cgroup_name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExecExit {
    pub code: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub oom_killed: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WriteFilesReq {
    #[serde(deserialize_with = "null_as_default")]
    pub files: Vec<FileWrite>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StatReq {
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StatResp {
    pub exists: bool,
    pub is_dir: bool,
    pub is_regular: bool,
    pub size: i64,
    pub mode: u32,
    pub mod_time_unix_ns: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadFileReq {
    pub path: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub offset: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub limit: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WalkDirReq {
    pub root: String,
    /// 0 = unlimited
    #[serde(skip_serializing_if = "is_zero")]
    pub max_depth: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DirEntry {
    pub rel: String,
    pub is_dir: bool,
    pub size: i64,
    pub mode: u32,
    pub mod_time_unix_ns: i64,
}

/// The reply to [`OP_TRIM_FILESYSTEMS`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrimFilesystemsResp {
    /// Bytes the filesystems reported as discarded, summed over the disks
    /// that support it.
    pub trimmed_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WalkDirResp {
    #[serde(deserialize_with = "null_as_default")]
    pub entries: Vec<DirEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UnlinkPathsReq {
    #[serde(deserialize_with = "null_as_default")]
    pub paths: Vec<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub recursive: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartDockerdReq {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub registry_mirror: String,
}

/// Names a turn's Docker guard by the turn's key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DockerGuardReq {
    pub key: String,
}

/// Where the turn's guarded Docker socket listens.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenDockerGuardResp {
    pub socket: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EnsureBridgeAliasesReq {
    /// hostname -> container IPv4
    #[serde(deserialize_with = "null_as_default")]
    pub aliases: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CheckTcpPortReq {
    pub port: u16,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CheckTcpPortResp {
    pub listening: bool,
}

/// Request to start (or ensure) the headless Wayland desktop compositor inside
/// the guest. Zero width/height/scale_x100 fall back to sensible defaults
/// (`1280x800 @ 200` = 2× Retina).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartDesktopReq {
    #[serde(skip_serializing_if = "is_zero")]
    pub width: u32,
    #[serde(skip_serializing_if = "is_zero")]
    pub height: u32,
    /// Scale factor in hundredths (e.g. `200` for 2.0× Retina, `100` for 1.0×).
    #[serde(skip_serializing_if = "is_zero")]
    pub scale_x100: u16,
    /// Optional command launched inside the Wayland session after compositor boot.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub session_cmd: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartDesktopResp {
    pub wayland_display: String,
    pub width: u32,
    pub height: u32,
    pub scale_x100: u16,
    pub port: u32,
}

/// An empty JSON object payload (`{}`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Empty {}

/// Header layout: `[type(1)][id(4)][len(4)]`.
pub const FRAME_HEADER_SIZE: usize = 9;

/// A single length-prefixed protocol message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frame {
    pub frame_type: u8,
    pub id: u32,
    pub data: Bytes,
}

impl Frame {
    pub fn new(frame_type: u8, id: u32, data: impl Into<Bytes>) -> Self {
        Frame {
            frame_type,
            id,
            data: data.into(),
        }
    }
}

/// Encodes `v` the way Go's `json.Marshal` does (see the `json` module docs).
pub fn marshal_json<T: Serialize + ?Sized>(v: &T) -> Result<Vec<u8>> {
    Ok(marshal(v)?)
}

/// Writes one frame. Header and payload are two writes, so concurrent writers
/// must share a [`SyncWriter`].
pub async fn write_frame<W: AsyncWrite + Unpin + ?Sized>(w: &mut W, f: &Frame) -> Result<()> {
    let len = f.data.len();
    if len > MAX_FRAME_SIZE {
        return Err(Error::FrameTooLarge {
            len,
            max: MAX_FRAME_SIZE,
        });
    }
    let mut hdr = [0u8; FRAME_HEADER_SIZE];
    hdr[0] = f.frame_type;
    hdr[1..5].copy_from_slice(&f.id.to_be_bytes());
    // len <= MAX_FRAME_SIZE (16 MiB) was checked above, so it fits in u32.
    hdr[5..9].copy_from_slice(&(len as u32).to_be_bytes());
    w.write_all(&hdr).await?;
    if len > 0 {
        w.write_all(&f.data).await?;
    }
    // Flush so a buffered writer behaves alike.
    w.flush().await?;
    Ok(())
}

/// Reads one frame. A stream that ends before the header starts yields
/// [`Error::Eof`]; one that ends inside a frame yields [`Error::UnexpectedEof`].
pub async fn read_frame<R: AsyncRead + Unpin + ?Sized>(r: &mut R) -> Result<Frame> {
    let mut hdr = [0u8; FRAME_HEADER_SIZE];
    read_full(r, &mut hdr).await?;
    let len = u32::from_be_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) as usize;
    if len > MAX_FRAME_SIZE {
        return Err(Error::FrameTooLarge {
            len,
            max: MAX_FRAME_SIZE,
        });
    }
    let mut data = vec![0u8; len];
    read_full(r, &mut data).await?;
    Ok(Frame {
        frame_type: hdr[0],
        id: u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]),
        data: Bytes::from(data),
    })
}

/// Reads exactly the buffer: `Eof` if nothing was read, `UnexpectedEof` if some was.
pub(crate) async fn read_full<R: AsyncRead + Unpin + ?Sized>(
    r: &mut R,
    buf: &mut [u8],
) -> Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = r.read(&mut buf[filled..]).await?;
        if n == 0 {
            return Err(if filled == 0 {
                Error::Eof
            } else {
                Error::UnexpectedEof
            });
        }
        filled += n;
    }
    Ok(())
}

/// Serialises frame writes from many tasks onto one stream.
///
/// The lock is a `tokio::sync::Mutex` because it is held across the write's
/// `.await`s; that is what keeps a frame's header and payload contiguous.
#[derive(Debug)]
pub struct SyncWriter<W> {
    inner: Mutex<Option<W>>,
}

impl<W: AsyncWrite + Unpin> SyncWriter<W> {
    pub fn new(w: W) -> Self {
        SyncWriter {
            inner: Mutex::new(Some(w)),
        }
    }

    pub async fn write_frame(&self, f: &Frame) -> Result<()> {
        let mut guard = self.inner.lock().await;
        match guard.as_mut() {
            Some(w) => write_frame(w, f).await,
            None => Err(Error::Closed),
        }
    }

    /// Drops the writer; later writes fail with [`Error::Closed`]. It waits
    /// for an in-flight write, so cancel a stuck writer before calling it.
    pub async fn close(&self) {
        self.inner.lock().await.take();
    }
}

/// Writes `v` as a JSON frame of type `frame_type`.
pub async fn write_json_frame<W, T>(w: &SyncWriter<W>, frame_type: u8, id: u32, v: &T) -> Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize + ?Sized,
{
    let data = marshal(v)?;
    w.write_frame(&Frame::new(frame_type, id, data)).await
}

/// Writes a `FRAME_REQ`. `None` omits `v` entirely; use
/// `Some(&Empty {})` to send `{}`.
pub async fn write_request<W, P>(w: &mut W, id: u32, op: &str, payload: Option<&P>) -> Result<()>
where
    W: AsyncWrite + Unpin + ?Sized,
    P: Serialize + ?Sized,
{
    let v = payload.map(marshal_raw).transpose()?;
    let req = Request {
        op: op.to_owned(),
        id,
        v,
    };
    write_frame(w, &Frame::new(FRAME_REQ, id, marshal(&req)?)).await
}

/// Writes a successful `FRAME_RESP` carrying `v` (or no `v` for `None`), as
/// the guest agent does.
pub async fn write_response<W, T>(w: &mut W, id: u32, v: Option<&T>) -> Result<()>
where
    W: AsyncWrite + Unpin + ?Sized,
    T: Serialize + ?Sized,
{
    let resp = Response {
        id,
        err: String::new(),
        v: v.map(marshal_raw).transpose()?,
    };
    write_frame(w, &Frame::new(FRAME_RESP, id, marshal(&resp)?)).await
}

/// Writes an error `FRAME_RESP`, as the guest agent does.
pub async fn write_error_response<W>(w: &mut W, id: u32, msg: &str) -> Result<()>
where
    W: AsyncWrite + Unpin + ?Sized,
{
    let resp = Response {
        id,
        err: msg.to_owned(),
        v: None,
    };
    write_frame(w, &Frame::new(FRAME_RESP, id, marshal(&resp)?)).await
}

/// Reads a `FRAME_RESP` and returns its raw `v`, or [`Error::Remote`] when the
/// guest reported an error.
pub async fn read_response_raw<R: AsyncRead + Unpin + ?Sized>(
    r: &mut R,
) -> Result<Option<Box<RawValue>>> {
    let f = read_frame(r).await?;
    if f.frame_type != FRAME_RESP {
        return Err(Error::UnexpectedFrameType(f.frame_type));
    }
    let resp: Response = serde_json::from_slice(&f.data)?;
    if !resp.err.is_empty() {
        return Err(Error::Remote(resp.err));
    }
    Ok(resp.v)
}

/// Reads a `FRAME_RESP` and decodes its `v`; a response without `v` yields
/// `T::default()`.
pub async fn read_response<R, T>(r: &mut R) -> Result<T>
where
    R: AsyncRead + Unpin + ?Sized,
    T: DeserializeOwned + Default,
{
    match read_response_raw(r).await? {
        Some(v) => Ok(serde_json::from_str(v.get())?),
        None => Ok(T::default()),
    }
}

pub fn encode_resize(rows: u16, cols: u16) -> [u8; 4] {
    let [r0, r1] = rows.to_be_bytes();
    let [c0, c1] = cols.to_be_bytes();
    [r0, r1, c0, c1]
}

/// Returns `(rows, cols)`.
pub fn decode_resize(b: &[u8]) -> Result<(u16, u16)> {
    match b {
        [r0, r1, c0, c1] => Ok((
            u16::from_be_bytes([*r0, *r1]),
            u16::from_be_bytes([*c0, *c1]),
        )),
        _ => Err(Error::InvalidResize(b.len())),
    }
}

pub fn encode_signal(sig: u32) -> [u8; 4] {
    sig.to_be_bytes()
}

pub fn decode_signal(b: &[u8]) -> Result<u32> {
    match b {
        [a, b2, c, d] => Ok(u32::from_be_bytes([*a, *b2, *c, *d])),
        _ => Err(Error::InvalidSignal(b.len())),
    }
}

/// Writes the egress TCP header `[dst ipv4(4)][dst port u16 BE]`. An IPv4-mapped
/// IPv6 address is accepted.
pub async fn write_egress_tcp_header<W: AsyncWrite + Unpin + ?Sized>(
    w: &mut W,
    dst_ip: IpAddr,
    dst_port: u16,
) -> Result<()> {
    let ip4 = match dst_ip {
        IpAddr::V4(v4) => v4,
        IpAddr::V6(v6) => v6.to_ipv4_mapped().ok_or(Error::NotIpv4(dst_ip))?,
    };
    let mut hdr = [0u8; 6];
    hdr[0..4].copy_from_slice(&ip4.octets());
    hdr[4..6].copy_from_slice(&dst_port.to_be_bytes());
    w.write_all(&hdr).await?;
    w.flush().await?;
    Ok(())
}

pub async fn read_egress_tcp_header<R: AsyncRead + Unpin + ?Sized>(
    r: &mut R,
) -> Result<(Ipv4Addr, u16)> {
    let mut hdr = [0u8; 6];
    read_full(r, &mut hdr).await?;
    Ok((
        Ipv4Addr::new(hdr[0], hdr[1], hdr[2], hdr[3]),
        u16::from_be_bytes([hdr[4], hdr[5]]),
    ))
}

/// Writes one DNS packet on `PORT_EGRESS_DNS` with RFC 1035 TCP framing.
pub async fn write_dns_frame<W: AsyncWrite + Unpin + ?Sized>(w: &mut W, pkt: &[u8]) -> Result<()> {
    let len = u16::try_from(pkt.len()).map_err(|_| Error::DnsTooLarge(pkt.len()))?;
    w.write_all(&len.to_be_bytes()).await?;
    w.write_all(pkt).await?;
    w.flush().await?;
    Ok(())
}

/// Reads one DNS packet; a zero length yields an empty packet.
pub async fn read_dns_frame<R: AsyncRead + Unpin + ?Sized>(r: &mut R) -> Result<Vec<u8>> {
    let mut hdr = [0u8; 2];
    read_full(r, &mut hdr).await?;
    let mut buf = vec![0u8; usize::from(u16::from_be_bytes(hdr))];
    read_full(r, &mut buf).await?;
    Ok(buf)
}

/// Writes the playground forwarder header `[target port u16 BE]`.
pub async fn write_playground_header<W: AsyncWrite + Unpin + ?Sized>(
    w: &mut W,
    port: u16,
) -> Result<()> {
    w.write_all(&port.to_be_bytes()).await?;
    w.flush().await?;
    Ok(())
}

pub async fn read_playground_header<R: AsyncRead + Unpin + ?Sized>(r: &mut R) -> Result<u16> {
    let mut hdr = [0u8; 2];
    read_full(r, &mut hdr).await?;
    Ok(u16::from_be_bytes(hdr))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frame_round_trip() {
        let mut buf = Vec::new();
        let input = Frame::new(FRAME_STDOUT, 42, &b"hello world"[..]);
        write_frame(&mut buf, &input).await.unwrap();
        let out = read_frame(&mut buf.as_slice()).await.unwrap();
        assert_eq!(out, input);
    }

    #[tokio::test]
    async fn request_response_round_trip() {
        let mut buf = Vec::new();
        write_request(
            &mut buf,
            7,
            OP_STAT,
            Some(&StatReq {
                path: "/workspace".into(),
            }),
        )
        .await
        .unwrap();
        let f = read_frame(&mut buf.as_slice()).await.unwrap();
        assert_eq!((f.frame_type, f.id), (FRAME_REQ, 7));
        let req: Request = serde_json::from_slice(&f.data).unwrap();
        assert_eq!(req.op, OP_STAT);
        let stat: StatReq = serde_json::from_str(req.v.unwrap().get()).unwrap();
        assert_eq!(stat.path, "/workspace");
    }

    #[tokio::test]
    async fn headers_and_resize() {
        assert_eq!(decode_resize(&encode_resize(48, 132)).unwrap(), (48, 132));
        assert_eq!(decode_signal(&encode_signal(15)).unwrap(), 15);

        let mut egress = Vec::new();
        write_egress_tcp_header(&mut egress, "198.18.0.5".parse().unwrap(), 443)
            .await
            .unwrap();
        let (ip, port) = read_egress_tcp_header(&mut egress.as_slice())
            .await
            .unwrap();
        assert_eq!((ip, port), (Ipv4Addr::new(198, 18, 0, 5), 443));

        let mut dns = Vec::new();
        let pkt = [0x12, 0x34, 0x01, 0x00];
        write_dns_frame(&mut dns, &pkt).await.unwrap();
        assert_eq!(read_dns_frame(&mut dns.as_slice()).await.unwrap(), pkt);

        let mut pg = Vec::new();
        write_playground_header(&mut pg, 3000).await.unwrap();
        assert_eq!(
            read_playground_header(&mut pg.as_slice()).await.unwrap(),
            3000
        );
    }

    #[tokio::test]
    async fn rejects_oversize_frames_both_ways() {
        let big = Frame::new(FRAME_STDOUT, 1, vec![0u8; MAX_FRAME_SIZE + 1]);
        let mut sink = Vec::new();
        assert!(matches!(
            write_frame(&mut sink, &big).await,
            Err(Error::FrameTooLarge { .. })
        ));
        assert!(sink.is_empty(), "nothing is written for an oversize frame");

        let mut hdr = vec![FRAME_STDOUT, 0, 0, 0, 1];
        hdr.extend_from_slice(&((MAX_FRAME_SIZE as u32) + 1).to_be_bytes());
        assert!(matches!(
            read_frame(&mut hdr.as_slice()).await,
            Err(Error::FrameTooLarge { .. })
        ));
    }

    #[tokio::test]
    async fn short_reads_distinguish_eof_from_truncation() {
        assert!(matches!(read_frame(&mut &b""[..]).await, Err(Error::Eof)));
        assert!(matches!(
            read_frame(&mut &[1u8, 0, 0][..]).await,
            Err(Error::UnexpectedEof)
        ));
        // Header promises 4 bytes, stream holds 2.
        let partial = [FRAME_STDOUT, 0, 0, 0, 1, 0, 0, 0, 4, b'a', b'b'];
        assert!(matches!(
            read_frame(&mut &partial[..]).await,
            Err(Error::UnexpectedEof)
        ));
    }

    #[tokio::test]
    async fn read_response_reports_errors_and_bad_types() {
        let mut buf = Vec::new();
        write_error_response(&mut buf, 1, "no such file")
            .await
            .unwrap();
        let err = read_response::<_, StatResp>(&mut buf.as_slice())
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Remote(ref m) if m == "no such file"));

        let mut buf = Vec::new();
        write_frame(&mut buf, &Frame::new(FRAME_STDOUT, 1, Bytes::new()))
            .await
            .unwrap();
        assert!(matches!(
            read_response::<_, StatResp>(&mut buf.as_slice()).await,
            Err(Error::UnexpectedFrameType(FRAME_STDOUT))
        ));

        // No `v` leaves the default.
        let mut buf = Vec::new();
        write_response::<_, ()>(&mut buf, 1, None).await.unwrap();
        assert_eq!(
            read_response::<_, StatResp>(&mut buf.as_slice())
                .await
                .unwrap(),
            StatResp::default()
        );
    }

    #[tokio::test]
    async fn header_validation_errors() {
        assert!(matches!(
            decode_resize(&[0; 3]),
            Err(Error::InvalidResize(3))
        ));
        assert!(matches!(
            decode_signal(&[0; 5]),
            Err(Error::InvalidSignal(5))
        ));
        let mut sink = Vec::new();
        assert!(matches!(
            write_egress_tcp_header(&mut sink, "2001:db8::1".parse().unwrap(), 1).await,
            Err(Error::NotIpv4(_))
        ));
        let mapped: IpAddr = "::ffff:10.0.0.1".parse().unwrap();
        write_egress_tcp_header(&mut sink, mapped, 80)
            .await
            .unwrap();
        assert_eq!(sink, [10, 0, 0, 1, 0, 80]);
        assert!(matches!(
            write_dns_frame(&mut Vec::new(), &vec![0; 65536]).await,
            Err(Error::DnsTooLarge(65536))
        ));
        assert!(read_dns_frame(&mut &[0u8, 0][..]).await.unwrap().is_empty());
    }

    #[test]
    fn decodes_go_nulls_as_empty() {
        let req: ExecReq =
            serde_json::from_str(r#"{"argv":null,"env":null,"files":null,"uid":1}"#).unwrap();
        assert!(req.argv.is_empty() && req.env.is_empty() && req.files.is_empty());
        assert_eq!(req.uid, 1);
        let fw: FileWrite = serde_json::from_str(r#"{"path":"/a","data":null}"#).unwrap();
        assert!(fw.data.is_empty());
    }
}
