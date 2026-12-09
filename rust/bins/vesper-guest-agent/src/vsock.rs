//! AF_VSOCK between the guest and the host (vsock_linux.go, vsock_darwin.go,
//! vsock_unix.go): the host-only listeners for RPC and the playground bridge,
//! dialing the host (CID 2) for egress, and the boot readiness ping. Off
//! Linux/macOS there is no vsock; listening fails and the ready ping is a
//! no-op, as in init_other.go.

#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(target_os = "macos")]
pub use darwin::*;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub use other::*;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod other {
    use std::convert::Infallible;
    use std::io;

    /// Never succeeds: there is no AF_VSOCK off Linux/macOS.
    pub fn listen_vsock(_port: u32) -> io::Result<Infallible> {
        Err(io::Error::other(
            "AF_VSOCK listener is only supported on Linux and macOS",
        ))
    }

    pub async fn notify_host_ready() {}
}

#[cfg(target_os = "macos")]
mod darwin {
    use std::io;
    use std::mem::size_of;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::pin::Pin;
    use std::task::{Context, Poll, ready};
    use std::time::Duration;

    use tokio::io::unix::AsyncFd;
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
    use vesper_guest_proto::PORT_READY;

    /// Darwin `AF_VSOCK` family constant (`<sys/socket.h>`).
    const AF_VSOCK: libc::c_int = 40;
    /// The host's CID.
    pub const VMADDR_CID_HOST: u32 = 2;
    const VMADDR_CID_ANY: u32 = u32::MAX;

    /// Darwin `struct sockaddr_vm` (`<sys/vsock.h>`).
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SockaddrVm {
        svm_len: u8,
        svm_family: libc::sa_family_t,
        svm_reserved1: u16,
        svm_port: u32,
        svm_cid: u32,
    }

    impl SockaddrVm {
        fn new(cid: u32, port: u32) -> Self {
            Self {
                svm_len: size_of::<Self>() as u8,
                svm_family: AF_VSOCK as libc::sa_family_t,
                svm_reserved1: 0,
                svm_port: port,
                svm_cid: cid,
            }
        }
    }

    fn set_cloexec_and_nonblock(fd: libc::c_int) -> io::Result<()> {
        // SAFETY: valid open file descriptor owned by caller.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: valid open file descriptor owned by caller.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: valid open file descriptor owned by caller.
        let status = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if status < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: valid open file descriptor owned by caller.
        if unsafe { libc::fcntl(fd, libc::F_SETFL, status | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn new_vsock_socket() -> io::Result<OwnedFd> {
        // SAFETY: standard POSIX socket(2) call.
        let raw = unsafe { libc::socket(AF_VSOCK, libc::SOCK_STREAM, 0) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a freshly created owned fd.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        set_cloexec_and_nonblock(fd.as_raw_fd())?;
        Ok(fd)
    }

    /// A listening Darwin AF_VSOCK socket.
    pub struct VsockListener {
        fd: AsyncFd<OwnedFd>,
        host_only: bool,
    }

    /// A connected Darwin AF_VSOCK socket.
    pub struct VsockStream {
        fd: AsyncFd<OwnedFd>,
        remote_cid: u32,
    }

    /// `bindVSock`: a non-blocking AF_VSOCK socket listening on `port`.
    pub fn bind_vsock(port: u32) -> io::Result<VsockListener> {
        let fd = new_vsock_socket()?;
        let addr = SockaddrVm::new(VMADDR_CID_ANY, port);
        // SAFETY: `addr` is a valid `SockaddrVm` matching `size_of::<SockaddrVm>()`.
        let rc = unsafe {
            libc::bind(
                fd.as_raw_fd(),
                (&raw const addr).cast::<libc::sockaddr>(),
                size_of::<SockaddrVm>() as libc::socklen_t,
            )
        };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` is a valid bound socket.
        if unsafe { libc::listen(fd.as_raw_fd(), 128) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(VsockListener {
            fd: AsyncFd::new(fd)?,
            host_only: false,
        })
    }

    /// `listenVSock` serves only the host: the macOS guest runs build commands
    /// that must not reach the root-run agent through vsock loopback.
    pub fn listen_vsock(port: u32) -> io::Result<VsockListener> {
        let mut ln = bind_vsock(port)?;
        ln.host_only = true;
        Ok(ln)
    }

    impl VsockListener {
        pub async fn accept(&self) -> io::Result<VsockStream> {
            loop {
                let mut guard = self.fd.readable().await?;
                let accepted = guard.try_io(|inner| {
                    let mut addr = SockaddrVm::new(0, 0);
                    let mut len = size_of::<SockaddrVm>() as libc::socklen_t;
                    // SAFETY: `addr` and `len` are valid stack storage for accept(2).
                    let raw = unsafe {
                        libc::accept(
                            inner.get_ref().as_raw_fd(),
                            (&raw mut addr).cast::<libc::sockaddr>(),
                            &raw mut len,
                        )
                    };
                    if raw < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    // SAFETY: `raw` is a newly accepted owned fd.
                    let conn = unsafe { OwnedFd::from_raw_fd(raw) };
                    set_cloexec_and_nonblock(conn.as_raw_fd())?;
                    Ok((conn, addr.svm_cid))
                });
                let pair = match accepted {
                    Ok(r) => r,
                    Err(_would_block) => continue,
                };
                let (conn, remote_cid) = match pair {
                    Ok(pair) => pair,
                    Err(e)
                        if matches!(
                            e.raw_os_error(),
                            Some(libc::EINTR) | Some(libc::ECONNABORTED)
                        ) =>
                    {
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                if self.host_only && remote_cid != VMADDR_CID_HOST {
                    continue;
                }
                return Ok(VsockStream {
                    fd: AsyncFd::new(conn)?,
                    remote_cid,
                });
            }
        }
    }

    impl VsockStream {
        pub fn remote_cid(&self) -> u32 {
            self.remote_cid
        }
    }

    /// `notifyHostReady`: tells the host (on `PORT_READY`) that `PORT_RPC` is
    /// listening. launchd may start the agent before the vsock device is up,
    /// so it retries up to 30s (600 * 50ms), matching `vsock_darwin.go`.
    pub async fn notify_host_ready() {
        for i in 0..600usize {
            let attempt = tokio::task::spawn_blocking(|| -> io::Result<()> {
                // SAFETY: standard POSIX socket(2) call.
                let raw = unsafe { libc::socket(AF_VSOCK, libc::SOCK_STREAM, 0) };
                if raw < 0 {
                    return Err(io::Error::last_os_error());
                }
                // SAFETY: `raw` is a freshly created owned fd.
                let fd = unsafe { OwnedFd::from_raw_fd(raw) };
                let addr = SockaddrVm::new(VMADDR_CID_HOST, PORT_READY);
                // SAFETY: `addr` matches `size_of::<SockaddrVm>()`.
                let rc = unsafe {
                    libc::connect(
                        fd.as_raw_fd(),
                        (&raw const addr).cast::<libc::sockaddr>(),
                        size_of::<SockaddrVm>() as libc::socklen_t,
                    )
                };
                if rc < 0 {
                    return Err(io::Error::last_os_error());
                }
                let msg = b"ready\n";
                // SAFETY: writing a valid byte slice to an open connected socket.
                let _ = unsafe { libc::write(fd.as_raw_fd(), msg.as_ptr().cast(), msg.len()) };
                Ok(())
            })
            .await;
            match attempt {
                Ok(Ok(())) => return,
                Ok(Err(e)) => {
                    if i.is_multiple_of(100) {
                        tracing::debug!(err = %e, "vsock ready connect");
                    }
                }
                Err(e) => {
                    if i.is_multiple_of(100) {
                        tracing::debug!(err = %e, "vsock ready connect");
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    impl AsyncRead for VsockStream {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            loop {
                let mut guard = ready!(self.fd.poll_read_ready(cx))?;
                let unfilled = buf.initialize_unfilled();
                match guard.try_io(|inner| {
                    // SAFETY: `unfilled` is a valid writable slice and `inner` owns an open fd.
                    let n = unsafe {
                        libc::read(
                            inner.get_ref().as_raw_fd(),
                            unfilled.as_mut_ptr().cast(),
                            unfilled.len(),
                        )
                    };
                    if n < 0 {
                        Err(io::Error::last_os_error())
                    } else {
                        Ok(n as usize)
                    }
                }) {
                    Ok(Ok(n)) => {
                        buf.advance(n);
                        return Poll::Ready(Ok(()));
                    }
                    Ok(Err(e)) => return Poll::Ready(Err(e)),
                    Err(_would_block) => continue,
                }
            }
        }
    }

    impl AsyncWrite for VsockStream {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            data: &[u8],
        ) -> Poll<io::Result<usize>> {
            loop {
                let mut guard = ready!(self.fd.poll_write_ready(cx))?;
                match guard.try_io(|inner| {
                    // SAFETY: `data` is a valid readable slice and `inner` owns an open fd.
                    let n = unsafe {
                        libc::write(
                            inner.get_ref().as_raw_fd(),
                            data.as_ptr().cast(),
                            data.len(),
                        )
                    };
                    if n < 0 {
                        Err(io::Error::last_os_error())
                    } else {
                        Ok(n as usize)
                    }
                }) {
                    Ok(r) => return Poll::Ready(r),
                    Err(_would_block) => continue,
                }
            }
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            // SAFETY: valid open socket fd owned by `self.fd`.
            let rc = unsafe { libc::shutdown(self.fd.get_ref().as_raw_fd(), libc::SHUT_WR) };
            if rc < 0 {
                Poll::Ready(Err(io::Error::last_os_error()))
            } else {
                Poll::Ready(Ok(()))
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io::{self, Read, Write};
    use std::pin::Pin;
    use std::task::{Context, Poll, ready};
    use std::time::Duration;

    use socket2::{Domain, SockAddr, Socket, Type};
    use tokio::io::unix::AsyncFd;
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
    use vesper_guest_proto::PORT_READY;

    /// Registers an owned descriptor with the reactor.
    pub(crate) fn register<T: std::os::fd::AsRawFd>(inner: T) -> io::Result<AsyncFd<T>> {
        // SAFETY: every caller passes a type that owns its descriptor
        // (Socket, File) and keeps returning that same open fd until it is
        // dropped together with the AsyncFd.
        unsafe { AsyncFd::register(inner) }.map_err(|e| e.into_parts().1)
    }

    /// The host's CID.
    pub const VMADDR_CID_HOST: u32 = 2;
    const VMADDR_CID_ANY: u32 = u32::MAX;

    /// A listening AF_VSOCK socket.
    pub struct VsockListener {
        fd: AsyncFd<Socket>,
        /// Drops connections from any CID but the host's.
        host_only: bool,
    }

    /// A connected AF_VSOCK socket.
    pub struct VsockStream {
        fd: AsyncFd<Socket>,
        remote_cid: u32,
    }

    /// `bindVSock`: a non-blocking AF_VSOCK socket listening on `port`.
    pub fn bind_vsock(port: u32) -> io::Result<VsockListener> {
        let sock = Socket::new(Domain::VSOCK, Type::STREAM.nonblocking().cloexec(), None)?;
        sock.bind(&SockAddr::vsock(VMADDR_CID_ANY, port))?;
        sock.listen(128)?;
        Ok(VsockListener {
            fd: register(sock)?,
            host_only: false,
        })
    }

    /// `listenVSock` serves only the host: turns run in this guest as uid
    /// 1000 and must not reach the root-run agent (RPC, Docker, playground)
    /// through vsock loopback or the guest's own CID.
    pub fn listen_vsock(port: u32) -> io::Result<VsockListener> {
        let mut ln = bind_vsock(port)?;
        ln.host_only = true;
        Ok(ln)
    }

    impl VsockListener {
        pub async fn accept(&self) -> io::Result<VsockStream> {
            loop {
                let mut guard = self.fd.readable().await?;
                let accepted = match guard.try_io(|s| s.get_ref().accept()) {
                    Ok(r) => r,
                    Err(_would_block) => continue,
                };
                let (conn, addr) = match accepted {
                    Ok(pair) => pair,
                    Err(e)
                        if matches!(
                            e.raw_os_error(),
                            Some(libc::EINTR) | Some(libc::ECONNABORTED)
                        ) =>
                    {
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                let remote_cid = addr.as_vsock_address().map_or(0, |(cid, _)| cid);
                if self.host_only && remote_cid != VMADDR_CID_HOST {
                    continue;
                }
                conn.set_nonblocking(true)?;
                return Ok(VsockStream {
                    fd: register(conn)?,
                    remote_cid,
                });
            }
        }
    }

    impl VsockStream {
        pub fn remote_cid(&self) -> u32 {
            self.remote_cid
        }
    }

    /// `dialHostVSock`: connects to the host's `port`, waiting up to 5s for
    /// the connection to complete.
    pub async fn dial_host_vsock(port: u32) -> io::Result<VsockStream> {
        let sock = Socket::new(Domain::VSOCK, Type::STREAM.nonblocking().cloexec(), None)?;
        match sock.connect(&SockAddr::vsock(VMADDR_CID_HOST, port)) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(libc::EISCONN) => {}
            Err(e) if e.raw_os_error() == Some(libc::EINPROGRESS) => {
                let fd = register(sock)?;
                let connected = tokio::time::timeout(Duration::from_secs(5), fd.writable()).await;
                if let Ok(guard) = connected {
                    drop(guard?);
                }
                if let Some(e) = fd.get_ref().take_error()? {
                    return Err(e);
                }
                return Ok(VsockStream {
                    fd,
                    remote_cid: VMADDR_CID_HOST,
                });
            }
            Err(e) => return Err(e),
        }
        Ok(VsockStream {
            fd: register(sock)?,
            remote_cid: VMADDR_CID_HOST,
        })
    }

    /// `notifyHostReady`: tells the host (on `PORT_READY`) that the RPC port
    /// is listening, retrying while the host side comes up.
    pub async fn notify_host_ready() {
        for _ in 0..50 {
            let attempt = tokio::task::spawn_blocking(|| -> io::Result<()> {
                let sock = Socket::new(Domain::VSOCK, Type::STREAM.cloexec(), None)?;
                sock.connect(&SockAddr::vsock(VMADDR_CID_HOST, PORT_READY))?;
                let _ = (&sock).write(b"ready\n");
                Ok(())
            })
            .await;
            match attempt {
                Ok(Ok(())) => return,
                Ok(Err(e)) => {
                    if !matches!(
                        e.raw_os_error(),
                        Some(libc::ECONNRESET) | Some(libc::ECONNREFUSED) | Some(libc::ETIMEDOUT)
                    ) {
                        tracing::debug!(err = %e, "vsock ready connect");
                    }
                }
                Err(e) => tracing::debug!(err = %e, "vsock ready connect"),
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    impl AsyncRead for VsockStream {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            loop {
                let mut guard = ready!(self.fd.poll_read_ready(cx))?;
                let unfilled = buf.initialize_unfilled();
                match guard.try_io(|s| s.get_ref().read(unfilled)) {
                    Ok(Ok(n)) => {
                        buf.advance(n);
                        return Poll::Ready(Ok(()));
                    }
                    Ok(Err(e)) => return Poll::Ready(Err(e)),
                    Err(_would_block) => continue,
                }
            }
        }
    }

    impl AsyncWrite for VsockStream {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            data: &[u8],
        ) -> Poll<io::Result<usize>> {
            loop {
                let mut guard = ready!(self.fd.poll_write_ready(cx))?;
                match guard.try_io(|s| s.get_ref().write(data)) {
                    Ok(r) => return Poll::Ready(r),
                    Err(_would_block) => continue,
                }
            }
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        /// Half-closes (SHUT_WR), as Go's `shutdownVSockWrite`.
        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(self.fd.get_ref().shutdown(std::net::Shutdown::Write))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        // A turn runs as uid 1000 in the same guest as the root-run agent.
        // Through vsock loopback it could otherwise reach the agent's RPC
        // port and run commands as root, so every guest listener must serve
        // the host (CID 2) only.
        #[tokio::test]
        async fn listen_vsock_refuses_guest_peers() {
            const PORT: u32 = 47_123;
            const VMADDR_CID_LOCAL: u32 = 1;
            let ln = match listen_vsock(PORT) {
                Ok(ln) => ln,
                Err(e) => {
                    eprintln!("skipping: no AF_VSOCK here: {e}");
                    return;
                }
            };
            let accepted = tokio::spawn(async move { ln.accept().await.map(drop) });
            let sock = match Socket::new(Domain::VSOCK, Type::STREAM.cloexec(), None) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("skipping: no AF_VSOCK here: {e}");
                    return;
                }
            };
            let connected = tokio::task::spawn_blocking(move || {
                sock.connect(&SockAddr::vsock(VMADDR_CID_LOCAL, PORT))
                    .map(|()| sock)
            })
            .await
            .unwrap();
            if let Err(e) = connected {
                // Refused before accept, or no loopback here: either way no
                // guest peer reached the listener.
                eprintln!("vsock loopback connect: {e}");
                return;
            }
            let waited = tokio::time::timeout(Duration::from_millis(500), accepted).await;
            assert!(
                waited.is_err(),
                "listener served a guest (CID {VMADDR_CID_LOCAL}) connection"
            );
        }
    }
}
