//! Go's error strings. The host shows (and some callers match on) the agent's
//! error text, which came from Go's `syscall.Errno`, `*os.PathError` and
//! `os/exec` errors, so the port renders the same strings rather than Rust's
//! `io::Error` text ("No such file or directory (os error 2)").

use std::fmt;
use std::io;

/// An error rendered the way Go's `err.Error()` renders it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OsError {
    /// `syscall.Errno`.
    Errno(i32),
    /// `*os.PathError`: "op path: err".
    Path {
        op: &'static str,
        path: String,
        err: Box<OsError>,
    },
    /// `errors.New` / `fmt.Errorf` text.
    Msg(String),
}

impl OsError {
    pub fn path(op: &'static str, path: impl Into<String>, err: OsError) -> OsError {
        OsError::Path {
            op,
            path: path.into(),
            err: Box::new(err),
        }
    }

    pub fn msg(s: impl Into<String>) -> OsError {
        OsError::Msg(s.into())
    }

    /// The last OS error (`errno`) as an [`OsError::Errno`].
    pub fn last() -> OsError {
        OsError::from(io::Error::last_os_error())
    }

    /// Go's `underlyingError`: the error inside a `*PathError`.
    pub fn underlying(&self) -> &OsError {
        match self {
            OsError::Path { err, .. } => err,
            other => other,
        }
    }

    pub fn errno(&self) -> Option<i32> {
        match self.underlying() {
            OsError::Errno(e) => Some(*e),
            _ => None,
        }
    }

    /// Go's `os.IsNotExist`.
    pub fn is_not_exist(&self) -> bool {
        self.errno() == Some(libc::ENOENT)
    }

    /// Go's `os.IsExist`.
    pub fn is_exist(&self) -> bool {
        matches!(self.errno(), Some(libc::EEXIST) | Some(libc::ENOTEMPTY))
    }
}

impl fmt::Display for OsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OsError::Errno(e) => f.write_str(&errno_string(*e)),
            OsError::Path { op, path, err } => write!(f, "{op} {path}: {err}"),
            OsError::Msg(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for OsError {}

impl From<io::Error> for OsError {
    fn from(e: io::Error) -> OsError {
        match e.raw_os_error() {
            Some(n) => OsError::Errno(n),
            None => OsError::Msg(e.to_string()),
        }
    }
}

/// Go's `syscall.Errno.Error()`.
pub fn errno_string(e: i32) -> String {
    #[cfg(target_os = "linux")]
    {
        match ERRNO_TEXT.iter().find(|(n, _)| *n == e) {
            Some((_, s)) => (*s).to_owned(),
            None => format!("errno {e}"),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        // Go's BSD/Darwin tables are lower-cased strerror text too.
        let s = io::Error::from_raw_os_error(e).to_string();
        match s.split_once(" (os error") {
            Some((text, _)) => lower_first(text),
            None => format!("errno {e}"),
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_lowercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Go's `syscall.Signal.String()`.
pub fn signal_string(sig: i32) -> String {
    #[cfg(target_os = "linux")]
    {
        match SIGNAL_TEXT.iter().find(|(n, _)| *n == sig) {
            Some((_, s)) => (*s).to_owned(),
            None => format!("signal {sig}"),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        format!("signal {sig}")
    }
}

/// Go's `strconv.Quote` (what `%q` prints for a string).
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{7}' => out.push_str("\\a"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{b}' => out.push_str("\\v"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c if c.is_control() => {
                let n = c as u32;
                if n <= 0xffff {
                    out.push_str(&format!("\\u{n:04x}"));
                } else {
                    out.push_str(&format!("\\U{n:08x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Text of an `os/exec` `*ExitError` / `os.ProcessState.String()` for a
/// child that did not exit 0.
pub fn exit_status_string(status: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    if let Some(code) = status.code() {
        return format!("exit status {code}");
    }
    if let Some(sig) = status.signal() {
        let mut s = format!("signal: {}", signal_string(sig));
        if status.core_dumped() {
            s.push_str(" (core dumped)");
        }
        return s;
    }
    format!("{status}")
}

#[cfg(target_os = "linux")]
static ERRNO_TEXT: &[(i32, &str)] = &[
    (libc::EPERM, "operation not permitted"),
    (libc::ENOENT, "no such file or directory"),
    (libc::ESRCH, "no such process"),
    (libc::EINTR, "interrupted system call"),
    (libc::EIO, "input/output error"),
    (libc::ENXIO, "no such device or address"),
    (libc::E2BIG, "argument list too long"),
    (libc::ENOEXEC, "exec format error"),
    (libc::EBADF, "bad file descriptor"),
    (libc::ECHILD, "no child processes"),
    (libc::EAGAIN, "resource temporarily unavailable"),
    (libc::ENOMEM, "cannot allocate memory"),
    (libc::EACCES, "permission denied"),
    (libc::EFAULT, "bad address"),
    (libc::ENOTBLK, "block device required"),
    (libc::EBUSY, "device or resource busy"),
    (libc::EEXIST, "file exists"),
    (libc::EXDEV, "invalid cross-device link"),
    (libc::ENODEV, "no such device"),
    (libc::ENOTDIR, "not a directory"),
    (libc::EISDIR, "is a directory"),
    (libc::EINVAL, "invalid argument"),
    (libc::ENFILE, "too many open files in system"),
    (libc::EMFILE, "too many open files"),
    (libc::ENOTTY, "inappropriate ioctl for device"),
    (libc::ETXTBSY, "text file busy"),
    (libc::EFBIG, "file too large"),
    (libc::ENOSPC, "no space left on device"),
    (libc::ESPIPE, "illegal seek"),
    (libc::EROFS, "read-only file system"),
    (libc::EMLINK, "too many links"),
    (libc::EPIPE, "broken pipe"),
    (libc::EDOM, "numerical argument out of domain"),
    (libc::ERANGE, "numerical result out of range"),
    (libc::EDEADLK, "resource deadlock avoided"),
    (libc::ENAMETOOLONG, "file name too long"),
    (libc::ENOLCK, "no locks available"),
    (libc::ENOSYS, "function not implemented"),
    (libc::ENOTEMPTY, "directory not empty"),
    (libc::ELOOP, "too many levels of symbolic links"),
    (libc::ENOMSG, "no message of desired type"),
    (libc::EIDRM, "identifier removed"),
    (libc::ECHRNG, "channel number out of range"),
    (libc::EL2NSYNC, "level 2 not synchronized"),
    (libc::EL3HLT, "level 3 halted"),
    (libc::EL3RST, "level 3 reset"),
    (libc::ELNRNG, "link number out of range"),
    (libc::EUNATCH, "protocol driver not attached"),
    (libc::ENOCSI, "no CSI structure available"),
    (libc::EL2HLT, "level 2 halted"),
    (libc::EBADE, "invalid exchange"),
    (libc::EBADR, "invalid request descriptor"),
    (libc::EXFULL, "exchange full"),
    (libc::ENOANO, "no anode"),
    (libc::EBADRQC, "invalid request code"),
    (libc::EBADSLT, "invalid slot"),
    (libc::EBFONT, "bad font file format"),
    (libc::ENOSTR, "device not a stream"),
    (libc::ENODATA, "no data available"),
    (libc::ETIME, "timer expired"),
    (libc::ENOSR, "out of streams resources"),
    (libc::ENONET, "machine is not on the network"),
    (libc::ENOPKG, "package not installed"),
    (libc::EREMOTE, "object is remote"),
    (libc::ENOLINK, "link has been severed"),
    (libc::EADV, "advertise error"),
    (libc::ESRMNT, "srmount error"),
    (libc::ECOMM, "communication error on send"),
    (libc::EPROTO, "protocol error"),
    (libc::EMULTIHOP, "multihop attempted"),
    (libc::EDOTDOT, "RFS specific error"),
    (libc::EBADMSG, "bad message"),
    (libc::EOVERFLOW, "value too large for defined data type"),
    (libc::ENOTUNIQ, "name not unique on network"),
    (libc::EBADFD, "file descriptor in bad state"),
    (libc::EREMCHG, "remote address changed"),
    (libc::ELIBACC, "can not access a needed shared library"),
    (libc::ELIBBAD, "accessing a corrupted shared library"),
    (libc::ELIBSCN, ".lib section in a.out corrupted"),
    (
        libc::ELIBMAX,
        "attempting to link in too many shared libraries",
    ),
    (libc::ELIBEXEC, "cannot exec a shared library directly"),
    (
        libc::EILSEQ,
        "invalid or incomplete multibyte or wide character",
    ),
    (
        libc::ERESTART,
        "interrupted system call should be restarted",
    ),
    (libc::ESTRPIPE, "streams pipe error"),
    (libc::EUSERS, "too many users"),
    (libc::ENOTSOCK, "socket operation on non-socket"),
    (libc::EDESTADDRREQ, "destination address required"),
    (libc::EMSGSIZE, "message too long"),
    (libc::EPROTOTYPE, "protocol wrong type for socket"),
    (libc::ENOPROTOOPT, "protocol not available"),
    (libc::EPROTONOSUPPORT, "protocol not supported"),
    (libc::ESOCKTNOSUPPORT, "socket type not supported"),
    (libc::ENOTSUP, "operation not supported"),
    (libc::EPFNOSUPPORT, "protocol family not supported"),
    (
        libc::EAFNOSUPPORT,
        "address family not supported by protocol",
    ),
    (libc::EADDRINUSE, "address already in use"),
    (libc::EADDRNOTAVAIL, "cannot assign requested address"),
    (libc::ENETDOWN, "network is down"),
    (libc::ENETUNREACH, "network is unreachable"),
    (libc::ENETRESET, "network dropped connection on reset"),
    (libc::ECONNABORTED, "software caused connection abort"),
    (libc::ECONNRESET, "connection reset by peer"),
    (libc::ENOBUFS, "no buffer space available"),
    (libc::EISCONN, "transport endpoint is already connected"),
    (libc::ENOTCONN, "transport endpoint is not connected"),
    (
        libc::ESHUTDOWN,
        "cannot send after transport endpoint shutdown",
    ),
    (libc::ETOOMANYREFS, "too many references: cannot splice"),
    (libc::ETIMEDOUT, "connection timed out"),
    (libc::ECONNREFUSED, "connection refused"),
    (libc::EHOSTDOWN, "host is down"),
    (libc::EHOSTUNREACH, "no route to host"),
    (libc::EALREADY, "operation already in progress"),
    (libc::EINPROGRESS, "operation now in progress"),
    (libc::ESTALE, "stale file handle"),
    (libc::EUCLEAN, "structure needs cleaning"),
    (libc::ENOTNAM, "not a XENIX named type file"),
    (libc::ENAVAIL, "no XENIX semaphores available"),
    (libc::EISNAM, "is a named type file"),
    (libc::EREMOTEIO, "remote I/O error"),
    (libc::EDQUOT, "disk quota exceeded"),
    (libc::ENOMEDIUM, "no medium found"),
    (libc::EMEDIUMTYPE, "wrong medium type"),
    (libc::ECANCELED, "operation canceled"),
    (libc::ENOKEY, "required key not available"),
    (libc::EKEYEXPIRED, "key has expired"),
    (libc::EKEYREVOKED, "key has been revoked"),
    (libc::EKEYREJECTED, "key was rejected by service"),
    (libc::EOWNERDEAD, "owner died"),
    (libc::ENOTRECOVERABLE, "state not recoverable"),
    (libc::ERFKILL, "operation not possible due to RF-kill"),
    (libc::EHWPOISON, "memory page has hardware error"),
];

#[cfg(target_os = "linux")]
static SIGNAL_TEXT: &[(i32, &str)] = &[
    (libc::SIGHUP, "hangup"),
    (libc::SIGINT, "interrupt"),
    (libc::SIGQUIT, "quit"),
    (libc::SIGILL, "illegal instruction"),
    (libc::SIGTRAP, "trace/breakpoint trap"),
    (libc::SIGABRT, "aborted"),
    (libc::SIGBUS, "bus error"),
    (libc::SIGFPE, "floating point exception"),
    (libc::SIGKILL, "killed"),
    (libc::SIGUSR1, "user defined signal 1"),
    (libc::SIGSEGV, "segmentation fault"),
    (libc::SIGUSR2, "user defined signal 2"),
    (libc::SIGPIPE, "broken pipe"),
    (libc::SIGALRM, "alarm clock"),
    (libc::SIGTERM, "terminated"),
    (libc::SIGSTKFLT, "stack fault"),
    (libc::SIGCHLD, "child exited"),
    (libc::SIGCONT, "continued"),
    (libc::SIGSTOP, "stopped (signal)"),
    (libc::SIGTSTP, "stopped"),
    (libc::SIGTTIN, "stopped (tty input)"),
    (libc::SIGTTOU, "stopped (tty output)"),
    (libc::SIGURG, "urgent I/O condition"),
    (libc::SIGXCPU, "CPU time limit exceeded"),
    (libc::SIGXFSZ, "file size limit exceeded"),
    (libc::SIGVTALRM, "virtual timer expired"),
    (libc::SIGPROF, "profiling timer expired"),
    (libc::SIGWINCH, "window changed"),
    (libc::SIGIO, "I/O possible"),
    (libc::SIGPWR, "power failure"),
    (libc::SIGSYS, "bad system call"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_go_error_text() {
        let e = OsError::path("open", "/x", OsError::Errno(libc::ENOENT));
        assert_eq!(e.to_string(), "open /x: no such file or directory");
        assert!(e.is_not_exist());
        assert_eq!(quote("a\"b\n"), "\"a\\\"b\\n\"");
    }
}
