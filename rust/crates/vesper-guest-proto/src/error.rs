use std::io;
use std::net::IpAddr;
use std::sync::Arc;

/// Result alias for this crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Every failure the wire protocol can report.
///
/// It is `Clone` (sources are behind `Arc`) because one exec stream outcome is
/// handed to every caller of [`crate::RemoteProcess::wait`], like Go's `Wait`.
/// Messages match the Go package's error strings.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    /// The stream ended cleanly before the first byte of a read (Go `io.EOF`).
    #[error("EOF")]
    Eof,
    /// The stream ended part-way through a read (Go `io.ErrUnexpectedEOF`).
    #[error("unexpected EOF")]
    UnexpectedEof,
    #[error(transparent)]
    Io(Arc<io::Error>),
    #[error(transparent)]
    Json(Arc<serde_json::Error>),
    #[error("guestproto: frame too large ({len} > {max})")]
    FrameTooLarge { len: usize, max: usize },
    #[error("guestproto: unexpected frame type {0}")]
    UnexpectedFrameType(u8),
    /// The guest answered with `Response.err`.
    #[error("{0}")]
    Remote(String),
    #[error("guestproto: invalid resize len {0}")]
    InvalidResize(usize),
    #[error("guestproto: invalid signal len {0}")]
    InvalidSignal(usize),
    #[error("guestproto: egress target must be IPv4, got {0}")]
    NotIpv4(IpAddr),
    #[error("guestproto: DNS packet too large ({0})")]
    DnsTooLarge(usize),
    /// The guest's `FrameFileError` text.
    #[error("{0}")]
    FileRead(String),
    #[error("guestproto: unexpected file frame type {0}")]
    UnexpectedFileFrame(u8),
    #[error("guestproto: unexpected exec frame type {0}")]
    UnexpectedExecFrame(u8),
    /// The exec stream was hung up locally (Go: use of a closed connection).
    #[error("guestproto: stream closed")]
    Closed,
    /// A write after the stdin writer was closed (Go `io.ErrClosedPipe`).
    #[error("io: read/write on closed pipe")]
    ClosedPipe,
    #[error("mac: invalid path {0:?}")]
    MacInvalidPath(String),
    #[error("mac: path {0:?} must be relative to the workspace")]
    MacAbsolutePath(String),
    #[error("mac: path {0:?} leaves the workspace")]
    MacPathEscapes(String),
    #[error("mac: path is the workspace root")]
    MacPathIsRoot,
    #[error("mac: manifest too large ({0} files)")]
    MacManifestTooManyFiles(usize),
    #[error("mac: manifest too large ({0} bytes)")]
    MacManifestTooLarge(u32),
    /// Reading a manifest failed at `stage` ("read manifest length", "read
    /// manifest" or "decode manifest").
    #[error("mac: {stage}: {source}")]
    MacManifest {
        stage: &'static str,
        source: Box<Error>,
    },
    #[error("display: frame too large ({len} > {max})")]
    DisplayFrameTooLarge { len: usize, max: usize },
    #[error("display: unknown message type 0x{0:02x}")]
    DisplayUnknownMsgType(u8),
    #[error("display: invalid message: {0}")]
    DisplayInvalidMessage(&'static str),
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        // RemoteFile surfaces protocol errors through AsyncRead as io::Error;
        // unwrap them so callers of read_file see the typed error again.
        if !e.get_ref().is_some_and(|inner| inner.is::<Error>()) {
            return Error::Io(Arc::new(e));
        }
        let kind = e.kind();
        match e.into_inner().map(|inner| inner.downcast::<Error>()) {
            Some(Ok(proto)) => *proto,
            // Unreachable after the `is` check above, but keep the error.
            Some(Err(other)) => Error::Io(Arc::new(io::Error::new(kind, other))),
            None => Error::Io(Arc::new(io::Error::from(kind))),
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Json(Arc::new(e))
    }
}

impl Error {
    /// Wraps a protocol error for an `AsyncRead`/`AsyncWrite` boundary.
    pub(crate) fn into_io(self) -> io::Error {
        match self {
            Error::Eof | Error::UnexpectedEof => io::Error::new(io::ErrorKind::UnexpectedEof, self),
            other => io::Error::other(other),
        }
    }
}
