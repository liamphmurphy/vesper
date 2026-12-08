//! SSRF-safe outbound HTTP client, ported from `SafeTransport` and its address
//! checks in `server/internal/usersecrets/send.go`.
//!
//! Every address the client dials is checked: hostnames go through
//! [`SafeResolver`], which refuses the whole lookup when any answer is a
//! blocked address (Go checks every resolved IP before dialing any), and IP
//! literals, which reqwest connects to without consulting a resolver, are
//! checked by [`SafeClient::execute`] for the first hop and by the redirect
//! policy for every later one. Environment proxies are disabled because a
//! proxy would dial on our behalf, past the address check.

use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::{Attempt, Policy};
use url::{Host, Url};

/// Dial and TLS handshake budget (Go: `net.Dialer.Timeout`, `TLSHandshakeTimeout`).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Whole-request budget (Go: `sendTimeout`).
pub const SEND_TIMEOUT: Duration = Duration::from_secs(30);
/// Redirect hops followed before the 3xx is returned as is (Go: `maxRedirects`).
pub const MAX_REDIRECTS: usize = 5;

/// A request refused before anything was sent to the blocked address. Its text
/// is meant for the run and the person.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{reason}")]
pub struct Blocked {
    pub reason: String,
}

impl Blocked {
    fn private(host: &str) -> Self {
        Self {
            reason: format!("{host} resolves to a private address"),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SafeHttpError {
    #[error(transparent)]
    Blocked(#[from] Blocked),
    #[error("the request timed out after {} s", .0.as_secs())]
    Timeout(Duration),
    #[error("building the HTTP client: {0}")]
    Build(#[source] reqwest::Error),
    #[error(transparent)]
    Http(reqwest::Error),
}

/// The future a [`Lookup`] returns.
pub type LookupFuture = Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send>>;

/// An injectable host lookup (Go: `lookup func(ctx, host) ([]net.IP, error)`).
pub type Lookup = Arc<dyn Fn(String) -> LookupFuture + Send + Sync>;

/// Options for [`safe_client`]. `Default` matches Go's `SafeTransport(false, nil)`
/// used with `sendPublic`'s 30 s budget and redirect rule.
#[derive(Clone)]
pub struct SafeClientOptions {
    /// Allow private, loopback and reserved addresses (Go: `allowLocal`).
    pub allow_local: bool,
    pub connect_timeout: Duration,
    /// Whole-request budget; `None` leaves it to the caller.
    pub timeout: Option<Duration>,
    /// Host lookup; `None` uses the system resolver.
    pub lookup: Option<Lookup>,
    /// Hops followed before the last 3xx is returned; 0 never follows (Go
    /// callers use this for writes).
    pub max_redirects: usize,
    /// Return a redirect to a non-https URL as is instead of following it
    /// (Go: `sendPublic`'s `next.URL.Scheme != "https"`).
    pub https_only_redirects: bool,
}

impl Default for SafeClientOptions {
    fn default() -> Self {
        Self {
            allow_local: false,
            connect_timeout: CONNECT_TIMEOUT,
            timeout: Some(SEND_TIMEOUT),
            lookup: None,
            max_redirects: MAX_REDIRECTS,
            https_only_redirects: true,
        }
    }
}

/// A reqwest client that can only reach addresses [`blocked_addr`] allows
/// (unless built with `allow_local`). The inner client isn't exposed: sending
/// through it directly would skip the IP-literal check.
#[derive(Clone, Debug)]
pub struct SafeClient {
    inner: reqwest::Client,
    allow_local: bool,
    timeout: Option<Duration>,
}

/// Builds a [`SafeClient`] (Go: `SafeTransport` plus the `http.Client` around it).
pub fn safe_client(opts: SafeClientOptions) -> Result<SafeClient, SafeHttpError> {
    let resolver = SafeResolver {
        allow_local: opts.allow_local,
        lookup: opts.lookup.unwrap_or_else(system_lookup),
    };
    let allow_local = opts.allow_local;
    let max_redirects = opts.max_redirects;
    let https_only = opts.https_only_redirects;
    let redirect = Policy::custom(move |attempt| {
        redirect_action(attempt, allow_local, max_redirects, https_only)
    });
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .dns_resolver(Arc::new(resolver))
        .redirect(redirect)
        .connect_timeout(opts.connect_timeout)
        .pool_max_idle_per_host(1);
    if let Some(timeout) = opts.timeout {
        builder = builder.timeout(timeout);
    }
    let inner = builder.build().map_err(SafeHttpError::Build)?;
    Ok(SafeClient {
        inner,
        allow_local,
        timeout: opts.timeout,
    })
}

impl SafeClient {
    /// Sends `request` after checking its URL's host. Hostnames are checked
    /// by the resolver when the connection is dialed; IP literals here.
    pub async fn execute(
        &self,
        request: reqwest::Request,
    ) -> Result<reqwest::Response, SafeHttpError> {
        check_literal_host(request.url(), self.allow_local)?;
        self.inner
            .execute(request)
            .await
            .map_err(|err| self.classify(err))
    }

    fn classify(&self, err: reqwest::Error) -> SafeHttpError {
        if let Some(blocked) = find_blocked(&err) {
            return SafeHttpError::Blocked(blocked);
        }
        match self.timeout {
            Some(timeout) if err.is_timeout() => SafeHttpError::Timeout(timeout),
            _ => SafeHttpError::Http(err),
        }
    }
}

/// The [`Blocked`] buried in a reqwest error's source chain, if any (Go:
/// `errors.As(err, &b)`).
fn find_blocked(err: &(dyn std::error::Error + 'static)) -> Option<Blocked> {
    let mut cur = Some(err);
    while let Some(e) = cur {
        if let Some(b) = e.downcast_ref::<Blocked>() {
            return Some(b.clone());
        }
        cur = e.source();
    }
    None
}

/// Refuses a URL whose host is a blocked IP literal; reqwest dials those
/// without asking the resolver.
fn check_literal_host(url: &Url, allow_local: bool) -> Result<(), Blocked> {
    if allow_local {
        return Ok(());
    }
    let ip = match url.host() {
        Some(Host::Ipv4(v4)) => IpAddr::V4(v4),
        Some(Host::Ipv6(v6)) => IpAddr::V6(v6),
        Some(Host::Domain(_)) | None => return Ok(()),
    };
    if blocked_addr(ip) {
        return Err(Blocked::private(&ip.to_string()));
    }
    Ok(())
}

fn redirect_action(
    attempt: Attempt<'_>,
    allow_local: bool,
    max_redirects: usize,
    https_only: bool,
) -> reqwest::redirect::Action {
    // `previous` starts with the original URL, like Go's `via`.
    if attempt.previous().len() >= max_redirects
        || (https_only && attempt.url().scheme() != "https")
    {
        return attempt.stop();
    }
    match check_literal_host(attempt.url(), allow_local) {
        Ok(()) => attempt.follow(),
        Err(blocked) => attempt.error(blocked),
    }
}

/// Resolves hostnames and refuses the lookup when any answer is blocked, so
/// a name can't resolve to a public address for a check and a private one for
/// the connection.
struct SafeResolver {
    allow_local: bool,
    lookup: Lookup,
}

impl Resolve for SafeResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        let lookup = Arc::clone(&self.lookup);
        let allow_local = self.allow_local;
        Box::pin(async move {
            let ips = match lookup(host.clone()).await {
                Ok(ips) if !ips.is_empty() => ips,
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("couldn't resolve {host}"),
                    )
                    .into());
                }
            };
            if !allow_local && ips.iter().any(|ip| blocked_addr(*ip)) {
                return Err(Blocked::private(&host).into());
            }
            // Port 0 is replaced with the URL's port by reqwest.
            let addrs: Addrs = Box::new(
                ips.into_iter()
                    .map(|ip| SocketAddr::new(ip, 0))
                    .collect::<Vec<_>>()
                    .into_iter(),
            );
            Ok(addrs)
        })
    }
}

fn system_lookup() -> Lookup {
    Arc::new(|host: String| {
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host.as_str(), 0)).await?;
            Ok(addrs.map(|a| a.ip()).collect())
        })
    })
}

/// A host on this machine; plain http and private addresses are allowed only
/// for these (Go: `isLocal`).
pub fn is_local(host: &str) -> bool {
    host == "localhost"
        || host == "host.docker.internal"
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

/// Ranges that aren't private by Go's definition but don't belong to a
/// public API either: this network, CGNAT, IETF, benchmarking, reserved.
const RESERVED_V4: [(Ipv4Addr, u8); 5] = [
    (Ipv4Addr::new(0, 0, 0, 0), 8),
    (Ipv4Addr::new(100, 64, 0, 0), 10),
    (Ipv4Addr::new(192, 0, 0, 0), 24),
    (Ipv4Addr::new(198, 18, 0, 0), 15),
    (Ipv4Addr::new(240, 0, 0, 0), 4),
];

/// Deprecated site-local, Teredo (tunnels to an address we can't check) and
/// local-use NAT64.
const RESERVED_V6: [(Ipv6Addr, u8); 3] = [
    (Ipv6Addr::new(0xfec0, 0, 0, 0, 0, 0, 0, 0), 10),
    (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 32),
    (Ipv6Addr::new(0x64, 0xff9b, 1, 0, 0, 0, 0, 0), 48),
];

fn in_v4(ip: Ipv4Addr, (net, bits): (Ipv4Addr, u8)) -> bool {
    let mask = u32::MAX.checked_shl(32 - u32::from(bits)).unwrap_or(0);
    u32::from(ip) & mask == u32::from(net) & mask
}

fn in_v6(ip: Ipv6Addr, (net, bits): (Ipv6Addr, u8)) -> bool {
    let mask = u128::MAX.checked_shl(128 - u32::from(bits)).unwrap_or(0);
    u128::from(ip) & mask == u128::from(net) & mask
}

/// The IPv4 address an IPv6 transition address carries: NAT64
/// (64:ff9b::/96), 6to4 (2002::/16) and the old IPv4-compatible form (::/96).
/// IPv4-mapped addresses are handled earlier as plain IPv4, as Go does.
fn embedded_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let o = ip.octets();
    let tail = Ipv4Addr::new(o[12], o[13], o[14], o[15]);
    if o[..4] == [0x00, 0x64, 0xff, 0x9b] && all_zero(&o[4..12]) {
        Some(tail)
    } else if o[..2] == [0x20, 0x02] {
        Some(Ipv4Addr::new(o[2], o[3], o[4], o[5]))
    } else if all_zero(&o[..12]) {
        Some(tail)
    } else {
        None
    }
}

fn all_zero(b: &[u8]) -> bool {
    b.iter().all(|x| *x == 0)
}

/// An address a request may not reach unless its host is local: private
/// networks, link-local (cloud metadata), reserved ranges, multicast, and
/// IPv6 addresses that tunnel to any of those (Go: `blockedAddr`).
pub fn blocked_addr(ip: IpAddr) -> bool {
    // Go treats ::ffff:a.b.c.d as the IPv4 address it maps.
    match ip.to_canonical() {
        IpAddr::V4(v4) => blocked_v4(v4),
        IpAddr::V6(v6) => blocked_v6(v6),
    }
}

fn blocked_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    RESERVED_V4.iter().any(|n| in_v4(ip, *n))
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || (o[0] == 224 && o[1] == 0 && o[2] == 0) // link-local multicast
        || ip.is_unspecified()
        || ip.is_multicast()
}

fn blocked_v6(ip: Ipv6Addr) -> bool {
    if embedded_v4(ip).is_some_and(blocked_v4) {
        return true;
    }
    let o = ip.octets();
    RESERVED_V6.iter().any(|n| in_v6(ip, *n))
        || ip.is_loopback()
        || (o[0] & 0xfe) == 0xfc // private, fc00::/7
        || (o[0] == 0xfe && (o[1] & 0xc0) == 0x80) // link-local unicast, fe80::/10
        || ip.is_unspecified()
        || o[0] == 0xff // multicast, which includes Go's link- and interface-local multicast
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn httpclient_blocked_addr_matches_go_cases() {
        // TestSendBlocksPrivateAddresses and TestBlockedAddrCoversTransitionAndReservedRanges.
        for s in [
            "10.0.0.1",
            "169.254.169.254",
            "192.168.1.1",
            "100.64.0.1",
            "::1",
            "fd00::1",
            "0.0.0.0",
            "64:ff9b::a00:1",
            "64:ff9b::a9fe:a9fe",
            "2002:a00:1::1",
            "::a00:1",
            "fec0::1",
            "198.18.0.1",
            "240.0.0.1",
            "2001:0:5ef5:79fd::1",
            "64:ff9b:1::1",
            // Beyond Go's tests, from the same rules.
            "127.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "172.16.0.1",
            "192.0.0.8",
            "224.0.0.1",
            "239.1.1.1",
            "255.255.255.255",
            "::",
            "fe80::1",
            "ff01::1",
            "ff02::1",
            "ff0e::1",
        ] {
            assert!(blocked_addr(ip(s)), "{s} not blocked");
        }
        for s in [
            "93.184.216.34",
            "64:ff9b::5db8:d822",
            "2002:5db8:d822::1",
            "2606:4700::1111",
            "::ffff:93.184.216.34",
            "8.8.8.8",
            "100.128.0.1",
            "172.32.0.1",
        ] {
            assert!(!blocked_addr(ip(s)), "{s} blocked");
        }
    }

    #[test]
    fn httpclient_is_local() {
        for h in [
            "localhost",
            "host.docker.internal",
            "127.0.0.2",
            "::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(is_local(h), "{h}");
        }
        for h in ["example.com", "10.0.0.1", "[::1]", "localhost.evil.test"] {
            assert!(!is_local(h), "{h}");
        }
    }

    /// An HTTP/1.1 server on 127.0.0.1 that answers every request with
    /// `respond(own_port)` and counts the requests it got.
    async fn serve_with(respond: impl Fn(u16) -> String) -> (u16, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let response = respond(port);
        let hits = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&hits);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                seen.fetch_add(1, Ordering::SeqCst);
                let mut buf = vec![0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let _ = sock.write_all(response.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });
        (port, hits)
    }

    async fn serve(response: String) -> (u16, Arc<AtomicUsize>) {
        serve_with(move |_| response.clone()).await
    }

    fn redirect_to(location: &str) -> String {
        format!(
            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
    }

    const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";

    fn get(url: &str) -> reqwest::Request {
        reqwest::Request::new(reqwest::Method::GET, url.parse().unwrap())
    }

    fn fixed_lookup(addr: &'static str) -> Lookup {
        Arc::new(move |_host| Box::pin(async move { Ok(vec![addr.parse().unwrap()]) }))
    }

    #[tokio::test]
    async fn httpclient_loopback_literal_refused_unless_allow_local() {
        let (port, hit) = serve(OK.to_owned()).await;
        let url = format!("http://127.0.0.1:{port}/");

        let strict = safe_client(SafeClientOptions::default()).unwrap();
        let err = strict.execute(get(&url)).await.unwrap_err();
        assert!(matches!(err, SafeHttpError::Blocked(_)), "{err:?}");
        assert!(err.to_string().contains("private address"), "{err}");
        assert_eq!(hit.load(Ordering::SeqCst), 0);

        let local = safe_client(SafeClientOptions {
            allow_local: true,
            ..Default::default()
        })
        .unwrap();
        let res = local.execute(get(&url)).await.unwrap();
        assert_eq!(res.status(), 200);
        assert_eq!(res.text().await.unwrap(), "ok");
        assert_eq!(hit.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn httpclient_mapped_ipv6_literal_refused() {
        let strict = safe_client(SafeClientOptions::default()).unwrap();
        for url in [
            "http://[::ffff:127.0.0.1]:1/",
            "http://[64:ff9b::a9fe:a9fe]/",
            "http://0x7f.1:1/",
        ] {
            let err = strict.execute(get(url)).await.unwrap_err();
            assert!(matches!(err, SafeHttpError::Blocked(_)), "{url}: {err:?}");
        }
    }

    #[tokio::test]
    async fn httpclient_hostname_resolving_to_metadata_refused() {
        let lookup_hit = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&lookup_hit);
        let lookup: Lookup = Arc::new(move |host| {
            seen.store(true, Ordering::SeqCst);
            Box::pin(async move {
                assert_eq!(host, "metadata.acme.test");
                Ok(vec![ip("93.184.216.34"), ip("169.254.169.254")])
            })
        });
        let client = safe_client(SafeClientOptions {
            lookup: Some(lookup),
            ..Default::default()
        })
        .unwrap();
        let err = client
            .execute(get("http://metadata.acme.test/latest/meta-data/"))
            .await
            .unwrap_err();
        assert!(lookup_hit.load(Ordering::SeqCst));
        match err {
            SafeHttpError::Blocked(b) => {
                assert_eq!(b.reason, "metadata.acme.test resolves to a private address");
            }
            other => panic!("want Blocked, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn httpclient_hostname_resolving_to_loopback_reaches_server_when_allowed() {
        let (port, hit) = serve(OK.to_owned()).await;
        let url = format!("http://api.acme.test:{port}/");

        let strict = safe_client(SafeClientOptions {
            lookup: Some(fixed_lookup("127.0.0.1")),
            ..Default::default()
        })
        .unwrap();
        let err = strict.execute(get(&url)).await.unwrap_err();
        assert!(matches!(err, SafeHttpError::Blocked(_)), "{err:?}");
        assert_eq!(hit.load(Ordering::SeqCst), 0);

        let local = safe_client(SafeClientOptions {
            allow_local: true,
            lookup: Some(fixed_lookup("127.0.0.1")),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(local.execute(get(&url)).await.unwrap().status(), 200);
        assert_eq!(hit.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn httpclient_redirect_to_loopback_literal_refused() {
        let (target_port, target_hits) = serve(OK.to_owned()).await;
        let (hop_port, hop_hits) =
            serve(redirect_to(&format!("http://127.0.0.1:{target_port}/"))).await;
        // The first hop lives on loopback too, so its resolver has to let it
        // through; the strict redirect policy must still refuse the literal
        // loopback target, which reqwest would dial without any resolver.
        let resolver = SafeResolver {
            allow_local: true,
            lookup: fixed_lookup("127.0.0.1"),
        };
        let inner = reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(Arc::new(resolver))
            .redirect(Policy::custom(|a| {
                redirect_action(a, false, MAX_REDIRECTS, false)
            }))
            .build()
            .unwrap();
        let client = SafeClient {
            inner,
            allow_local: false,
            timeout: Some(SEND_TIMEOUT),
        };
        let err = client
            .execute(get(&format!("http://redirector.acme.test:{hop_port}/")))
            .await
            .unwrap_err();
        assert!(matches!(err, SafeHttpError::Blocked(_)), "{err:?}");
        assert_eq!(hop_hits.load(Ordering::SeqCst), 1);
        assert_eq!(target_hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn httpclient_redirect_to_plain_http_returned_as_is() {
        let (port, _) = serve(redirect_to("http://somewhere.acme.test/")).await;
        let client = safe_client(SafeClientOptions {
            allow_local: true,
            ..Default::default()
        })
        .unwrap();
        let res = client
            .execute(get(&format!("http://127.0.0.1:{port}/")))
            .await
            .unwrap();
        assert_eq!(res.status(), 302);
    }

    #[tokio::test]
    async fn httpclient_redirect_loop_stops_after_max_redirects() {
        let (port, hits) =
            serve_with(|port| redirect_to(&format!("http://127.0.0.1:{port}/"))).await;
        let client = safe_client(SafeClientOptions {
            allow_local: true,
            https_only_redirects: false,
            ..Default::default()
        })
        .unwrap();
        let res = client
            .execute(get(&format!("http://127.0.0.1:{port}/")))
            .await
            .unwrap();
        // Go stops once `via` holds maxRedirects requests: the original plus
        // four hops are sent and the fifth 3xx comes back as is.
        assert_eq!(res.status(), 302);
        assert_eq!(hits.load(Ordering::SeqCst), MAX_REDIRECTS);
    }
}
