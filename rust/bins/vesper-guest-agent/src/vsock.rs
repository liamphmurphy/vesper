//! AF_VSOCK between the Linux guest and the host: host-only listeners for RPC
//! and the playground bridge, dialing the host (CID 2) for egress, and the boot
//! readiness ping. Off Linux there is no vsock; listening fails and the ready
//! ping is a no-op so host tests run cleanly with `--listen-unix`.

#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(not(target_os = "linux"))]
pub use other::*;

#[cfg(not(target_os = "linux"))]
mod other {
    use std::convert::Infallible;
    use std::io;

    /// Never succeeds: there is no AF_VSOCK guest listener off Linux.
    pub fn listen_vsock(_port: u32) -> io::Result<Infallible> {
        Err(io::Error::other(
            "AF_VSOCK listener is only supported on Linux",
        ))
    }

    pub async fn notify_host_ready() {}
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
