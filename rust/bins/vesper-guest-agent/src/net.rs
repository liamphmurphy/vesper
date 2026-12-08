//! Guest networking (net_linux.go). The guest has no NIC: a dummy interface
//! carries a default route, iptables redirects outbound TCP to a local
//! transparent proxy that tunnels each connection to the host over vsock,
//! and a DNS stub on the dummy address answers bridge aliases itself and
//! forwards everything else to the host. A vsock bridge lets the host reach
//! the guest's localhost ports (playgrounds). Off Linux none of this exists
//! and `check_local_tcp_port` reports false, as in init_other.go.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::sync::RwLock;

/// Hostnames the DNS stub answers itself (`ensure_bridge_aliases`):
/// lower-cased, without the trailing dot, mapped to an IPv4 address.
#[derive(Debug, Default)]
pub struct DnsStubConfig {
    aliases: RwLock<HashMap<String, String>>,
}

fn normalize_name(name: &str) -> String {
    let t = name.trim();
    t.strip_suffix('.').unwrap_or(t).to_lowercase()
}

impl DnsStubConfig {
    /// `setAliases`: replaces the whole alias set.
    pub fn set_aliases(&self, aliases: &BTreeMap<String, String>) {
        let next: HashMap<String, String> = aliases
            .iter()
            .map(|(k, v)| (normalize_name(k), v.clone()))
            .collect();
        // A poisoned lock only means a writer panicked; the map is replaced
        // wholesale, so no torn state is visible.
        *self.aliases.write().unwrap_or_else(|e| e.into_inner()) = next;
    }

    /// `lookupAlias`.
    pub fn lookup_alias(&self, name: &str) -> Option<String> {
        self.aliases
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&normalize_name(name))
            .cloned()
    }
}

#[cfg(not(target_os = "linux"))]
pub async fn setup_guest_networking(
    _aliases: std::sync::Arc<DnsStubConfig>,
) -> Result<(), crate::fileops::goerr::OsError> {
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub async fn check_local_tcp_port(_port: u16) -> bool {
    false
}

#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(target_os = "linux")]
mod linux {
    use std::io;
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
    use std::os::fd::AsRawFd;
    use std::sync::Arc;
    use std::time::Duration;

    use socket2::{Domain, Protocol, Socket, Type};
    use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream, UdpSocket};
    use tokio::sync::Mutex;
    use vesper_guest_proto::{
        PORT_EGRESS_DNS, PORT_EGRESS_TCP, PORT_PLAYGROUND, read_dns_frame, read_playground_header,
        write_dns_frame, write_egress_tcp_header,
    };

    use super::DnsStubConfig;
    use crate::fileops::goerr::OsError;
    use crate::init::combined_output;
    use crate::vsock::{VMADDR_CID_HOST, dial_host_vsock, listen_vsock};

    const GUEST_DUMMY_IP: Ipv4Addr = Ipv4Addr::new(10, 255, 255, 1);
    const GUEST_DUMMY_CIDR: &str = "10.255.255.1/30";
    const GUEST_DUMMY_GW: &str = "10.255.255.2";
    const EGRESS_PROXY_PORT: u16 = 15001;
    /// `SO_ORIGINAL_DST` (linux/netfilter_ipv4.h).
    const SO_ORIGINAL_DST: libc::c_int = 80;

    fn proto_err(e: vesper_guest_proto::Error) -> io::Error {
        io::Error::other(e.to_string())
    }

    /// `setupGuestNetworking`.
    pub async fn setup_guest_networking(aliases: Arc<DnsStubConfig>) -> Result<(), OsError> {
        tokio::task::spawn_blocking(configure_interfaces)
            .await
            .map_err(|e| OsError::msg(e.to_string()))??;
        start_dns_stub(aliases)
            .await
            .map_err(|e| OsError::msg(format!("dns stub: {}", OsError::from(e))))?;
        start_transparent_tcp_proxy()
            .map_err(|e| OsError::msg(format!("tcp proxy: {}", OsError::from(e))))?;
        start_playground_vsock_bridge()
            .map_err(|e| OsError::msg(format!("playground vsock bridge: {}", OsError::from(e))))?;
        Ok(())
    }

    fn configure_interfaces() -> Result<(), OsError> {
        let wrap = |what: &'static str| move |e: OsError| OsError::msg(format!("{what}: {e}"));
        run_cmd("ip", &["link", "set", "lo", "up"]).map_err(wrap("ip link lo up"))?;
        if run_cmd("ip", &["link", "show", "dummy0"]).is_err() {
            run_cmd("ip", &["link", "add", "dummy0", "type", "dummy"])
                .map_err(wrap("ip link add dummy0"))?;
        }
        run_cmd(
            "ip",
            &["addr", "replace", GUEST_DUMMY_CIDR, "dev", "dummy0"],
        )
        .map_err(wrap("ip addr dummy0"))?;
        run_cmd("ip", &["link", "set", "dummy0", "up"]).map_err(wrap("ip link dummy0 up"))?;
        run_cmd(
            "ip",
            &[
                "route",
                "replace",
                "default",
                "via",
                GUEST_DUMMY_GW,
                "dev",
                "dummy0",
                "onlink",
            ],
        )
        .map_err(wrap("ip route default"))?;
        let _ = std::fs::write("/proc/sys/net/ipv4/ip_forward", b"1\n");

        let _ = std::fs::remove_file("/etc/resolv.conf");
        std::fs::write(
            "/etc/resolv.conf",
            format!("nameserver {GUEST_DUMMY_IP}\noptions single-request timeout:1 attempts:3\n"),
        )
        .map_err(|e| {
            OsError::msg(format!(
                "write resolv.conf: {}",
                OsError::path("open", "/etc/resolv.conf", e.into())
            ))
        })?;
        configure_nat_redirect().map_err(wrap("iptables nat"))
    }

    /// `runCmd`: the command's combined output goes into the error.
    fn run_cmd(name: &str, args: &[&str]) -> Result<(), OsError> {
        combined_output(name, args).map(drop).map_err(|(err, out)| {
            OsError::msg(format!("{name} [{}]: {err} ({out})", args.join(" ")))
        })
    }

    /// `configureNATRedirect`: outbound TCP (from the guest and from Docker
    /// bridges) to anything but loopback, the dummy net and Docker's
    /// 172.16/12 goes to the transparent proxy.
    fn configure_nat_redirect() -> Result<(), OsError> {
        let ipt = crate::agent::look_path("iptables")?;
        let ipt = ipt.as_str();
        let _ = run_cmd(ipt, &["-t", "nat", "-N", "VESPER_EGRESS"]);
        run_cmd(ipt, &["-t", "nat", "-F", "VESPER_EGRESS"])?;
        for cidr in ["127.0.0.0/8", "10.255.255.0/30", "172.16.0.0/12"] {
            run_cmd(
                ipt,
                &[
                    "-t",
                    "nat",
                    "-A",
                    "VESPER_EGRESS",
                    "-d",
                    cidr,
                    "-j",
                    "RETURN",
                ],
            )?;
        }
        let port = EGRESS_PROXY_PORT.to_string();
        run_cmd(
            ipt,
            &[
                "-t",
                "nat",
                "-A",
                "VESPER_EGRESS",
                "-p",
                "tcp",
                "-j",
                "REDIRECT",
                "--to-ports",
                &port,
            ],
        )?;
        let ensure_jump = |chain: &str, extra: &[&str]| -> Result<(), OsError> {
            let rule = |op: &'static str| {
                let mut v = vec!["-t", "nat", op, chain];
                v.extend_from_slice(extra);
                v.extend_from_slice(&["-p", "tcp", "-j", "VESPER_EGRESS"]);
                v
            };
            if run_cmd(ipt, &rule("-C")).is_ok() {
                return Ok(());
            }
            run_cmd(ipt, &rule("-A"))
        };
        ensure_jump("OUTPUT", &[])?;
        ensure_jump("PREROUTING", &["-i", "docker0"])?;
        ensure_jump("PREROUTING", &["-i", "br-+"])?;
        Ok(())
    }

    /// `startDNSStub`: UDP and TCP on the dummy address, port 53.
    async fn start_dns_stub(aliases: Arc<DnsStubConfig>) -> io::Result<()> {
        let addr = SocketAddr::from((GUEST_DUMMY_IP, 53));
        let udp = Arc::new(UdpSocket::bind(addr).await?);
        let tcp = TcpListener::bind(addr).await?;
        // Forwards go one at a time, as in Go.
        let fwd = Arc::new(Mutex::new(()));

        {
            let (udp, aliases, fwd) = (Arc::clone(&udp), Arc::clone(&aliases), Arc::clone(&fwd));
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                loop {
                    let Ok((n, raddr)) = udp.recv_from(&mut buf).await else {
                        return;
                    };
                    let pkt = buf[..n].to_vec();
                    let (udp, aliases, fwd) =
                        (Arc::clone(&udp), Arc::clone(&aliases), Arc::clone(&fwd));
                    tokio::spawn(async move {
                        match resolve_packet(&pkt, &aliases, &fwd).await {
                            Ok(resp) if !resp.is_empty() => {
                                let _ = udp.send_to(&resp, raddr).await;
                            }
                            Ok(_) => {}
                            Err(e) => tracing::debug!(err = %e, "dns forward failed"),
                        }
                    });
                }
            });
        }

        tokio::spawn(async move {
            loop {
                let Ok((mut c, _)) = tcp.accept().await else {
                    return;
                };
                let (aliases, fwd) = (Arc::clone(&aliases), Arc::clone(&fwd));
                tokio::spawn(async move {
                    loop {
                        let pkt = match read_dns_frame(&mut c).await {
                            Ok(p) if !p.is_empty() => p,
                            _ => return,
                        };
                        let resp = match resolve_packet(&pkt, &aliases, &fwd).await {
                            Ok(r) if !r.is_empty() => r,
                            _ => return,
                        };
                        if write_dns_frame(&mut c, &resp).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Ok(())
    }

    async fn resolve_packet(
        pkt: &[u8],
        aliases: &DnsStubConfig,
        fwd: &Mutex<()>,
    ) -> io::Result<Vec<u8>> {
        if let Some(resp) = maybe_answer_local_alias(pkt, aliases) {
            return Ok(resp);
        }
        let _one_at_a_time = fwd.lock().await;
        let mut vs = dial_host_vsock(PORT_EGRESS_DNS).await?;
        write_dns_frame(&mut vs, pkt).await.map_err(proto_err)?;
        read_dns_frame(&mut vs).await.map_err(proto_err)
    }

    /// A DNS question: the name as Go's dnsmessage renders it ("a.b."), its
    /// wire bytes, type and class.
    struct Question {
        name: String,
        wire_name: Vec<u8>,
        qtype: u16,
        qclass: u16,
    }

    const DNS_HEADER_LEN: usize = 12;
    const TYPE_A: u16 = 1;
    const CLASS_INET: u16 = 1;

    /// dnsmessage `Name.unpack`: labels, compression pointers (at most 10),
    /// no dots inside labels, at most 255 bytes. Returns the name and the
    /// offset just past it in the message.
    fn unpack_name(msg: &[u8], off: usize) -> Option<(Vec<u8>, usize)> {
        let mut cur = off;
        let mut next = off;
        let mut ptrs = 0;
        let mut name = Vec::new();
        loop {
            let c = usize::from(*msg.get(cur)?);
            cur += 1;
            match c & 0xC0 {
                0x00 => {
                    if c == 0 {
                        break;
                    }
                    let end = cur + c;
                    let label = msg.get(cur..end)?;
                    if label.contains(&b'.') {
                        return None;
                    }
                    name.extend_from_slice(label);
                    name.push(b'.');
                    cur = end;
                }
                0xC0 => {
                    let c1 = usize::from(*msg.get(cur)?);
                    cur += 1;
                    if ptrs == 0 {
                        next = cur;
                    }
                    ptrs += 1;
                    if ptrs > 10 {
                        return None;
                    }
                    cur = ((c ^ 0xC0) << 8) | c1;
                }
                _ => return None,
            }
        }
        if name.is_empty() {
            name.push(b'.');
        }
        if name.len() > 255 {
            return None;
        }
        if ptrs == 0 {
            next = cur;
        }
        Some((name, next))
    }

    /// dnsmessage `Name.pack` without compression.
    fn pack_name(name: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(name.len() + 1);
        if name != b"." {
            for label in name.split(|b| *b == b'.').filter(|l| !l.is_empty()) {
                // unpack_name guarantees labels of 1..=63 bytes.
                out.push(u8::try_from(label.len()).unwrap_or(63));
                out.extend_from_slice(label);
            }
        }
        out.push(0);
        out
    }

    fn parse_question(pkt: &[u8]) -> Option<(u16, bool, Question)> {
        let hdr = pkt.get(..DNS_HEADER_LEN)?;
        let id = u16::from_be_bytes([hdr[0], hdr[1]]);
        let bits = u16::from_be_bytes([hdr[2], hdr[3]]);
        let qdcount = u16::from_be_bytes([hdr[4], hdr[5]]);
        if qdcount == 0 {
            return None;
        }
        let (name, off) = unpack_name(pkt, DNS_HEADER_LEN)?;
        let tc = pkt.get(off..off + 4)?;
        let wire_name = pack_name(&name);
        Some((
            id,
            bits & (1 << 8) != 0,
            Question {
                name: String::from_utf8_lossy(&name).into_owned(),
                wire_name,
                qtype: u16::from_be_bytes([tc[0], tc[1]]),
                qclass: u16::from_be_bytes([tc[2], tc[3]]),
            },
        ))
    }

    /// `maybeAnswerLocalAlias`: an authoritative-looking answer for a bridge
    /// alias (an A record for A queries, an empty NOERROR otherwise), built
    /// exactly as Go's dnsmessage builder lays it out.
    pub fn maybe_answer_local_alias(pkt: &[u8], aliases: &DnsStubConfig) -> Option<Vec<u8>> {
        let (id, recursion_desired, q) = parse_question(pkt)?;
        let ip = aliases.lookup_alias(&q.name)?;
        let ip4 = match ip.parse::<Ipv4Addr>() {
            Ok(v4) => v4,
            Err(_) => ip.parse::<Ipv6Addr>().ok()?.to_ipv4_mapped()?,
        };
        // Response, RD echoed, RA set, opcode 0, RCODE success.
        let mut bits: u16 = (1 << 15) | (1 << 7);
        if recursion_desired {
            bits |= 1 << 8;
        }
        let answers: u16 = u16::from(q.qtype == TYPE_A);
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(&id.to_be_bytes());
        out.extend_from_slice(&bits.to_be_bytes());
        for count in [1u16, answers, 0, 0] {
            out.extend_from_slice(&count.to_be_bytes());
        }
        out.extend_from_slice(&q.wire_name);
        out.extend_from_slice(&q.qtype.to_be_bytes());
        out.extend_from_slice(&q.qclass.to_be_bytes());
        if q.qtype == TYPE_A {
            out.extend_from_slice(&q.wire_name);
            out.extend_from_slice(&TYPE_A.to_be_bytes());
            out.extend_from_slice(&CLASS_INET.to_be_bytes());
            out.extend_from_slice(&10u32.to_be_bytes());
            out.extend_from_slice(&4u16.to_be_bytes());
            out.extend_from_slice(&ip4.octets());
        }
        Some(out)
    }

    /// Listens on every address, dual-stack when the kernel has IPv6 (Go's
    /// `net.Listen("tcp", ":port")`).
    fn listen_any(port: u16) -> io::Result<TcpListener> {
        let v6 = (|| -> io::Result<Socket> {
            let s = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
            s.set_only_v6(false)?;
            s.set_reuse_address(true)?;
            s.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)).into())?;
            Ok(s)
        })();
        let sock = match v6 {
            Ok(s) => s,
            Err(_) => {
                let s = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
                s.set_reuse_address(true)?;
                s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
                s
            }
        };
        sock.listen(1024)?;
        sock.set_nonblocking(true)?;
        TcpListener::from_std(sock.into())
    }

    /// `startTransparentTCPProxy`.
    fn start_transparent_tcp_proxy() -> io::Result<()> {
        let ln = listen_any(EGRESS_PROXY_PORT)?;
        tokio::spawn(async move {
            loop {
                let Ok((c, _)) = ln.accept().await else {
                    return;
                };
                tokio::spawn(handle_redirected_tcp(c));
            }
        });
        Ok(())
    }

    /// `handleRedirectedTCP`: tunnels one redirected connection to its
    /// original destination through the host.
    async fn handle_redirected_tcp(client: TcpStream) {
        let (ip4, port) = match original_dst(&client) {
            Ok(dst) => dst,
            Err(e) => {
                tracing::debug!(err = %e, "SO_ORIGINAL_DST failed");
                return;
            }
        };
        let o = ip4.octets();
        if ip4.is_loopback() || (o[0] == 10 && o[1] == 255 && o[2] == 255) || port == 0 {
            return;
        }
        let mut vs = match dial_host_vsock(PORT_EGRESS_TCP).await {
            Ok(vs) => vs,
            Err(e) => {
                tracing::debug!(dst = %ip4, port, err = %e, "egress vsock dial failed");
                return;
            }
        };
        if write_egress_tcp_header(&mut vs, ip4.into(), port)
            .await
            .is_err()
        {
            return;
        }
        splice(client, vs).await;
    }

    /// `getOriginalDst`: where the client meant to connect before the NAT
    /// redirect.
    fn original_dst(conn: &TcpStream) -> io::Result<(Ipv4Addr, u16)> {
        // SAFETY: an all-zero sockaddr_in is valid for the kernel to fill.
        let mut raw: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        let mut len =
            libc::socklen_t::try_from(std::mem::size_of::<libc::sockaddr_in>()).unwrap_or(16);
        // SAFETY: raw/len describe a writable sockaddr_in buffer.
        let r = unsafe {
            libc::getsockopt(
                conn.as_raw_fd(),
                libc::SOL_IP,
                SO_ORIGINAL_DST,
                (&mut raw as *mut libc::sockaddr_in).cast(),
                &mut len,
            )
        };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        if libc::c_int::from(raw.sin_family) != libc::AF_INET {
            return Err(io::Error::other(format!(
                "unexpected SO_ORIGINAL_DST family {}",
                raw.sin_family
            )));
        }
        Ok((
            Ipv4Addr::from(u32::from_be(raw.sin_addr.s_addr)),
            u16::from_be(raw.sin_port),
        ))
    }

    /// `startPlaygroundVSockBridge`: the host reaches guest localhost ports.
    fn start_playground_vsock_bridge() -> io::Result<()> {
        let ln = listen_vsock(PORT_PLAYGROUND)?;
        tokio::spawn(async move {
            loop {
                let Ok(c) = ln.accept().await else {
                    return;
                };
                // Strictly the host (the listener already drops others).
                if c.remote_cid() != VMADDR_CID_HOST {
                    continue;
                }
                tokio::spawn(async move {
                    let mut c = c;
                    let port = match read_playground_header(&mut c).await {
                        Ok(p) if p != 0 => p,
                        Ok(_) => return,
                        Err(e) => {
                            tracing::debug!(err = %e, "playground header failed");
                            return;
                        }
                    };
                    match dial_local_tcp(port, Duration::from_secs(5)).await {
                        Ok(up) => splice(c, up).await,
                        Err(e) => {
                            tracing::debug!(port, err = %e, "playground localhost dial failed");
                        }
                    }
                });
            }
        });
        Ok(())
    }

    /// `dialLocalTCP`: 127.0.0.1, then ::1.
    async fn dial_local_tcp(port: u16, timeout: Duration) -> io::Result<TcpStream> {
        if port == 0 {
            return Err(io::Error::other("invalid zero port"));
        }
        let dial = |addr: SocketAddr| async move {
            tokio::time::timeout(timeout, TcpStream::connect(addr))
                .await
                .unwrap_or_else(|_| Err(io::Error::from(io::ErrorKind::TimedOut)))
        };
        match dial(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await {
            Ok(c) => Ok(c),
            Err(_) => dial(SocketAddr::from((Ipv6Addr::LOCALHOST, port))).await,
        }
    }

    /// `checkLocalTCPPort`.
    pub async fn check_local_tcp_port(port: u16) -> bool {
        dial_local_tcp(port, Duration::from_millis(200))
            .await
            .is_ok()
    }

    /// Copies both ways, half-closing each side when its reader ends.
    async fn splice<A, B>(a: A, b: B)
    where
        A: AsyncRead + AsyncWrite,
        B: AsyncRead + AsyncWrite,
    {
        let (mut ar, mut aw) = tokio::io::split(a);
        let (mut br, mut bw) = tokio::io::split(b);
        let up = async {
            let _ = tokio::io::copy(&mut ar, &mut bw).await;
            let _ = bw.shutdown().await;
        };
        let down = async {
            let _ = tokio::io::copy(&mut br, &mut aw).await;
            let _ = aw.shutdown().await;
        };
        tokio::join!(up, down);
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::collections::BTreeMap;

        fn query(id: u16, name: &str, qtype: u16) -> Vec<u8> {
            let mut q = Vec::new();
            q.extend_from_slice(&id.to_be_bytes());
            q.extend_from_slice(&0x0100u16.to_be_bytes()); // RD
            q.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
            for label in name.split('.').filter(|l| !l.is_empty()) {
                q.push(label.len() as u8);
                q.extend_from_slice(label.as_bytes());
            }
            q.push(0);
            q.extend_from_slice(&qtype.to_be_bytes());
            q.extend_from_slice(&1u16.to_be_bytes());
            q
        }

        #[test]
        fn answers_aliases_like_go_dnsmessage() {
            let cfg = DnsStubConfig::default();
            cfg.set_aliases(&BTreeMap::from([(
                " DB.Local. ".to_owned(),
                "172.17.0.3".to_owned(),
            )]));
            let q = query(0xbeef, "db.local", TYPE_A);
            let resp = maybe_answer_local_alias(&q, &cfg).unwrap();
            // Header: id, QR|RD|RA, 1 question, 1 answer.
            assert_eq!(
                &resp[..12],
                &[0xbe, 0xef, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]
            );
            // Question echoed, then the A record (no name compression).
            let qlen = q.len() - 12;
            assert_eq!(&resp[12..12 + qlen], &q[12..]);
            let ans = &resp[12 + qlen..];
            assert_eq!(&ans[..10], &q[12..22]);
            assert_eq!(&ans[10..], &[0, 1, 0, 1, 0, 0, 0, 10, 0, 4, 172, 17, 0, 3]);

            // AAAA for an alias: empty NOERROR answer.
            let resp = maybe_answer_local_alias(&query(1, "db.local", 28), &cfg).unwrap();
            assert_eq!(&resp[6..8], &[0, 0]);
            // Not an alias, or garbage: forwarded.
            assert!(maybe_answer_local_alias(&query(1, "example.com", TYPE_A), &cfg).is_none());
            assert!(maybe_answer_local_alias(&[0, 1, 2], &cfg).is_none());
        }

        #[test]
        fn unpack_name_follows_pointers_and_rejects_loops() {
            // "a." at 12, then a pointer back to it.
            let mut msg = vec![0u8; 12];
            msg.extend_from_slice(&[1, b'a', 0, 0xC0, 12]);
            assert_eq!(unpack_name(&msg, 15), Some((b"a.".to_vec(), 17)));
            let looped = [0xC0u8, 0];
            assert_eq!(unpack_name(&looped, 0), None);
        }

        #[tokio::test]
        async fn check_local_tcp_port_sees_listeners() {
            let ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = ln.local_addr().unwrap().port();
            assert!(check_local_tcp_port(port).await);
            drop(ln);
            assert!(!check_local_tcp_port(0).await);
        }
    }
}
