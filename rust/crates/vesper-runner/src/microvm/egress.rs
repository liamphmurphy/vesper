//! Host-side synthetic-DNS and vsock TCP egress proxy for NIC-less microVMs.
//!
//! Ported from `server/internal/runner/microvm/egress.go`. Enforces hostname-
//! pinned outbound TCP (`198.18.0.0/15` synthetic subnet), internal service
//! routing (`*.vesper.internal`), DNS rate limiting, HTTP Host validation on
//! port 80, and TLS ClientHello SNI validation on port 443.

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::response::{IntoResponse, Response};
use http::StatusCode;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tower::ServiceExt as _;
use tracing::{debug, warn};
use vesper_guest_proto::{read_dns_frame, read_egress_tcp_header, write_dns_frame};

use super::cache::{BuildCacheScope, CacheOfflineOnly};

/// Reserved internal service hostnames mapped into `198.18.0.0/15`.
pub const INTERNAL_API_HOST: &str = "api.vesper.internal";
pub const INTERNAL_CACHE_HOST: &str = "cache.vesper.internal";
pub const INTERNAL_GIT_HOST: &str = "git.vesper.internal";
pub const INTERNAL_PLAYGROUND_HOST: &str = "playground.vesper.internal";
/// The run's host macOS build sandbox broker, behind `mac`.
pub const INTERNAL_MAC_HOST: &str = "mac.vesper.internal";
/// The host-mediated RPC bridge for Custom App VMs.
pub const INTERNAL_APP_RPC_HOST: &str = "app-rpc.vesper.internal";

pub const INTERNAL_API_IP: [u8; 4] = [198, 18, 0, 1];
pub const INTERNAL_CACHE_IP: [u8; 4] = [198, 18, 0, 2];
pub const INTERNAL_GIT_IP: [u8; 4] = [198, 18, 0, 3];
pub const INTERNAL_PLAYGROUND_IP: [u8; 4] = [198, 18, 0, 4];
pub const INTERNAL_MAC_IP: [u8; 4] = [198, 18, 0, 5];
pub const INTERNAL_APP_RPC_IP: [u8; 4] = [198, 18, 0, 6];

pub const DEFAULT_MIN_SYNTH_OFFSET: u32 = 16;
/// `198.18.0.16 ..= 198.19.255.254`
pub const DEFAULT_MAX_SYNTH_OFFSET: u32 = (2 << 16) - 2;
pub const DEFAULT_SYNTH_TTL: Duration = Duration::from_secs(5 * 60);

pub const DEFAULT_DNS_RATE_PER_SEC: f64 = 60.0;
pub const DEFAULT_DNS_BURST: usize = 200;

pub const DNS_TYPE_A: u16 = 1;
pub const DNS_TYPE_AAAA: u16 = 28;
pub const DNS_CLASS_IN: u16 = 1;

pub const DNS_RCODE_NOERROR: u8 = 0;
pub const DNS_RCODE_SERVFAIL: u8 = 2;
pub const DNS_RCODE_NXDOMAIN: u8 = 3;
pub const DNS_RCODE_REFUSED: u8 = 5;

const PEEK_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PEEK_BYTES: usize = 16 << 10;

/// Maps a normalized reserved internal hostname to its fixed `198.18.0.x` IP.
pub fn reserved_host_to_ip(host: &str) -> Option<[u8; 4]> {
    match host {
        INTERNAL_API_HOST => Some(INTERNAL_API_IP),
        INTERNAL_CACHE_HOST => Some(INTERNAL_CACHE_IP),
        INTERNAL_GIT_HOST => Some(INTERNAL_GIT_IP),
        INTERNAL_PLAYGROUND_HOST => Some(INTERNAL_PLAYGROUND_IP),
        INTERNAL_MAC_HOST => Some(INTERNAL_MAC_IP),
        INTERNAL_APP_RPC_HOST => Some(INTERNAL_APP_RPC_IP),
        _ => None,
    }
}

/// Maps a fixed `198.18.0.x` IP back to its reserved internal hostname.
pub fn reserved_ip_to_host(ip: [u8; 4]) -> Option<&'static str> {
    match ip {
        INTERNAL_API_IP => Some(INTERNAL_API_HOST),
        INTERNAL_CACHE_IP => Some(INTERNAL_CACHE_HOST),
        INTERNAL_GIT_IP => Some(INTERNAL_GIT_HOST),
        INTERNAL_PLAYGROUND_IP => Some(INTERNAL_PLAYGROUND_HOST),
        INTERNAL_MAC_IP => Some(INTERNAL_MAC_HOST),
        INTERNAL_APP_RPC_IP => Some(INTERNAL_APP_RPC_HOST),
        _ => None,
    }
}

/// Reports whether `ip` is a routable public internet address allowed as a
/// destination for VM egress (rejecting loopback, RFC1918, IMDS, CGNAT /
/// Tailscale, ULA, link-local, multicast, unspecified, IPv4-mapped private
/// addresses, and Vesper's `198.18.0.0/15` synthetic subnet).
pub fn is_allowed_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_allowed_public_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_allowed_public_ipv4(v4);
            }
            let seg0 = v6.segments()[0];
            let is_link_local = (seg0 & 0xffc0) == 0xfe80; // fe80::/10
            let is_ula = (seg0 & 0xfe00) == 0xfc00; // fc00::/7
            !(v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                || is_link_local
                || is_ula)
        }
    }
}

fn is_allowed_public_ipv4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    let denied = o[0] == 0 // 0.0.0.0/8 ("this" network)
        || o[0] == 10 // 10.0.0.0/8 (RFC1918)
        || (o[0] == 100 && (o[1] & 0xc0) == 64) // 100.64.0.0/10 (CGNAT / Tailscale)
        || o[0] == 127 // 127.0.0.0/8 (loopback)
        || (o[0] == 169 && o[1] == 254) // 169.254.0.0/16 (link-local & cloud IMDS)
        || (o[0] == 172 && (o[1] & 0xf0) == 16) // 172.16.0.0/12 (RFC1918)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24 (IETF protocol assignments)
        || (o[0] == 192 && o[1] == 0 && o[2] == 2) // 192.0.2.0/24 (TEST-NET-1)
        || (o[0] == 192 && o[1] == 168) // 192.168.0.0/16 (RFC1918)
        || (o[0] == 198 && (o[1] & 0xfe) == 18) // 198.18.0.0/15 (Vesper synthetic DNS / benchmarking)
        || (o[0] == 198 && o[1] == 51 && o[2] == 100) // 198.51.100.0/24 (TEST-NET-2)
        || (o[0] == 203 && o[1] == 0 && o[2] == 113) // 203.0.113.0/24 (TEST-NET-3)
        || (o[0] & 0xf0) == 224 // 224.0.0.0/4 (multicast)
        || (o[0] & 0xf0) == 240; // 240.0.0.0/4 (reserved / broadcast)
    !denied
}

/// Normalizes a DNS or HTTP hostname by trimming whitespace, stripping any
/// trailing dot, and lowercasing ASCII.
pub fn normalize_hostname(h: &str) -> String {
    h.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// Clock callback for [`SyntheticTable`].
pub type ClockFn = Arc<dyn Fn() -> SystemTime + Send + Sync>;

/// Binds a synthetic `198.18.x.x` IP to a verified hostname and its pinned
/// public IP addresses.
#[derive(Debug, Clone)]
pub struct SyntheticEntry {
    pub hostname: String,
    pub real_ips: Vec<IpAddr>,
    pub expires_at: SystemTime,
}

struct SyntheticTableInner {
    now: ClockFn,
    ttl: Duration,
    cursor: u32,
    max_offset: u32,
    by_host: HashMap<String, [u8; 4]>,
    by_ip: HashMap<[u8; 4], SyntheticEntry>,
}

/// Maps public hostnames queried by a microVM to per-VM synthetic IPv4
/// addresses inside `198.18.0.0/15`.
pub struct SyntheticTable {
    inner: RwLock<SyntheticTableInner>,
}

impl Default for SyntheticTable {
    fn default() -> Self {
        Self::new()
    }
}

impl SyntheticTable {
    pub fn new() -> Self {
        Self::with_clock(Arc::new(SystemTime::now))
    }

    pub fn with_clock(now: ClockFn) -> Self {
        Self {
            inner: RwLock::new(SyntheticTableInner {
                now,
                ttl: DEFAULT_SYNTH_TTL,
                cursor: DEFAULT_MIN_SYNTH_OFFSET,
                max_offset: DEFAULT_MAX_SYNTH_OFFSET,
                by_host: HashMap::new(),
                by_ip: HashMap::new(),
            }),
        }
    }

    pub fn set_clock(&self, now: ClockFn) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.now = now;
    }

    pub fn set_max_offset(&self, max_offset: u32) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.max_offset = max_offset;
    }

    pub fn ttl(&self) -> Duration {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard.ttl
    }

    pub fn now(&self) -> SystemTime {
        let clock = {
            let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
            Arc::clone(&guard.now)
        };
        clock()
    }

    pub fn lookup_host(&self, host: &str) -> Option<[u8; 4]> {
        let norm = normalize_hostname(host);
        if let Some(ip) = reserved_host_to_ip(&norm) {
            return Some(ip);
        }
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let ip = *guard.by_host.get(&norm)?;
        let ent = guard.by_ip.get(&ip)?;
        if (guard.now)() > ent.expires_at {
            return None;
        }
        Some(ip)
    }

    /// Binds `host` to a synthetic `198.18.x.x` IP. Refuses to evict unexpired
    /// entries; if every slot is currently active, returns `None`.
    pub fn allocate(&self, host: &str, real_ips: &[IpAddr]) -> Option<[u8; 4]> {
        let norm = normalize_hostname(host);
        if let Some(ip) = reserved_host_to_ip(&norm) {
            return Some(ip);
        }
        let pinned = real_ips.to_vec();

        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let now = (guard.now)();
        let exp = now + guard.ttl;

        if let Some(&existing) = guard.by_host.get(&norm) {
            if guard
                .by_ip
                .get(&existing)
                .is_some_and(|ent| ent.hostname == norm)
            {
                guard.by_ip.insert(
                    existing,
                    SyntheticEntry {
                        hostname: norm,
                        real_ips: pinned,
                        expires_at: exp,
                    },
                );
                return Some(existing);
            }
            guard.by_host.remove(&norm);
        }

        let max_off = if guard.max_offset < DEFAULT_MIN_SYNTH_OFFSET {
            DEFAULT_MAX_SYNTH_OFFSET
        } else {
            guard.max_offset
        };
        let total_slots = max_off - DEFAULT_MIN_SYNTH_OFFSET + 1;
        let mut off = guard.cursor;
        if off < DEFAULT_MIN_SYNTH_OFFSET || off > max_off {
            off = DEFAULT_MIN_SYNTH_OFFSET;
        }

        for _ in 0..total_slots {
            let ip = [
                198,
                (18 + (off >> 16)) as u8,
                ((off >> 8) & 0xff) as u8,
                (off & 0xff) as u8,
            ];
            let reusable = match guard.by_ip.get(&ip) {
                None => true,
                Some(old) => now > old.expires_at,
            };
            if reusable {
                if let Some(old) = guard.by_ip.get(&ip).cloned()
                    && old.hostname != norm
                    && guard.by_host.get(&old.hostname) == Some(&ip)
                {
                    guard.by_host.remove(&old.hostname);
                }
                let next = if off + 1 > max_off {
                    DEFAULT_MIN_SYNTH_OFFSET
                } else {
                    off + 1
                };
                guard.cursor = next;
                guard.by_host.insert(norm.clone(), ip);
                guard.by_ip.insert(
                    ip,
                    SyntheticEntry {
                        hostname: norm,
                        real_ips: pinned,
                        expires_at: exp,
                    },
                );
                return Some(ip);
            }
            off = if off + 1 > max_off {
                DEFAULT_MIN_SYNTH_OFFSET
            } else {
                off + 1
            };
        }

        None
    }

    pub fn lookup_ip(&self, ip: [u8; 4]) -> Option<SyntheticEntry> {
        if let Some(host) = reserved_ip_to_host(ip) {
            return Some(SyntheticEntry {
                hostname: host.to_owned(),
                real_ips: Vec::new(),
                expires_at: SystemTime::UNIX_EPOCH,
            });
        }
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let ent = guard.by_ip.get(&ip)?;
        if (guard.now)() > ent.expires_at {
            return None;
        }
        Some(ent.clone())
    }
}

struct RateLimiterState {
    rate: f64,
    burst: f64,
    tokens: f64,
    last: Option<SystemTime>,
}

/// Token-bucket rate limiter throttling uncached public DNS lookups per VM.
pub struct DnsRateLimiter {
    state: Mutex<RateLimiterState>,
}

impl DnsRateLimiter {
    pub fn new(rate: f64, burst: usize) -> Self {
        let eff_rate = if rate <= 0.0 {
            DEFAULT_DNS_RATE_PER_SEC
        } else {
            rate
        };
        let eff_burst = if burst == 0 {
            DEFAULT_DNS_BURST as f64
        } else {
            burst as f64
        };
        Self {
            state: Mutex::new(RateLimiterState {
                rate: eff_rate,
                burst: eff_burst,
                tokens: eff_burst,
                last: None,
            }),
        }
    }

    pub fn allow(&self, now: SystemTime) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match st.last {
            None => st.last = Some(now),
            Some(prev) => {
                if let Ok(dt) = now.duration_since(prev) {
                    let secs = dt.as_secs_f64();
                    if secs > 0.0 {
                        st.tokens = (st.tokens + secs * st.rate).min(st.burst);
                        st.last = Some(now);
                    }
                }
            }
        }
        if st.tokens < 1.0 {
            return false;
        }
        st.tokens -= 1.0;
        true
    }
}

/// Async DNS resolver callback type for [`EgressConfig`].
pub type ResolverFn = Arc<
    dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, String>> + Send>>
        + Send
        + Sync,
>;

/// Dynamic boolean gate callback type for [`EgressConfig`].
pub type GateFn = Arc<dyn Fn() -> bool + Send + Sync>;

/// Configures the host-side DNS and TCP egress proxy for one microVM.
pub struct EgressConfig {
    pub api_handler: Option<Router>,
    pub cache_handler: Option<Router>,
    pub git_handler: Option<Router>,
    pub playground_handler: Option<Router>,
    pub mac_handler: Option<Router>,
    pub app_rpc_handler: Option<Router>,
    pub resolver: Option<ResolverFn>,
    pub dial_timeout: Duration,
    /// Optional static `hostname -> host:port` overrides used in tests.
    pub test_upstreams: HashMap<String, String>,
    /// Gates non-internal outbound DNS queries and TCP dials. `None` allows
    /// public egress subject to [`is_allowed_public_ip`].
    pub allow_public: Option<GateFn>,
    /// Permits `cache.vesper.internal` to pull through from upstream registries
    /// even while `allow_public` is false.
    pub allow_cache_upstream: Option<GateFn>,
    /// Restricts outbound public TCP ports; defaults to `[80, 443]`.
    pub allowed_public_ports: Vec<u16>,
    /// Uncached public DNS query rate per second; `<= 0` uses 60/s.
    pub dns_rate_per_sec: f64,
    /// Uncached public DNS burst capacity; `0` uses 200.
    pub dns_burst: usize,
}

impl Default for EgressConfig {
    fn default() -> Self {
        Self {
            api_handler: None,
            cache_handler: None,
            git_handler: None,
            playground_handler: None,
            mac_handler: None,
            app_rpc_handler: None,
            resolver: None,
            dial_timeout: Duration::from_secs(10),
            test_upstreams: HashMap::new(),
            allow_public: None,
            allow_cache_upstream: None,
            allowed_public_ports: vec![80, 443],
            dns_rate_per_sec: DEFAULT_DNS_RATE_PER_SEC,
            dns_burst: DEFAULT_DNS_BURST,
        }
    }
}

struct DynamicState {
    cache_handler: Option<Router>,
    build_cache_scope: Option<BuildCacheScope>,
    git_handler: Option<Router>,
    playground_handler: Option<Router>,
    mac_handler: Option<Router>,
    mac_handler_state: Option<bool>,
    app_rpc_handler: Option<Router>,
    allow_public: Option<GateFn>,
    allow_cache_upstream: Option<GateFn>,
}

/// Enforces hostname-pinned outbound TCP and internal service routing for a
/// NIC-less microVM over `AF_VSOCK`.
pub struct Egress {
    api_handler: Option<Router>,
    resolver: ResolverFn,
    dial_timeout: Duration,
    test_upstreams: HashMap<String, String>,
    table: SyntheticTable,
    allowed_ports: Vec<u16>,
    dns_limiter: DnsRateLimiter,
    dyn_state: Arc<RwLock<DynamicState>>,
}

impl Egress {
    pub fn new(cfg: EgressConfig) -> Self {
        let resolver = cfg.resolver.unwrap_or_else(|| {
            Arc::new(|host: String| {
                Box::pin(async move {
                    let addrs = tokio::net::lookup_host((host.as_str(), 0))
                        .await
                        .map_err(|e| e.to_string())?;
                    Ok(addrs.map(|sa| sa.ip()).collect())
                })
            })
        });
        let dial_timeout = if cfg.dial_timeout.is_zero() {
            Duration::from_secs(10)
        } else {
            cfg.dial_timeout
        };
        let allowed_ports = if cfg.allowed_public_ports.is_empty() {
            vec![80, 443]
        } else {
            cfg.allowed_public_ports
        };
        let dns_limiter = DnsRateLimiter::new(cfg.dns_rate_per_sec, cfg.dns_burst);

        Self {
            api_handler: cfg.api_handler,
            resolver,
            dial_timeout,
            test_upstreams: cfg.test_upstreams,
            table: SyntheticTable::new(),
            allowed_ports,
            dns_limiter,
            dyn_state: Arc::new(RwLock::new(DynamicState {
                cache_handler: cfg.cache_handler,
                build_cache_scope: None,
                git_handler: cfg.git_handler,
                playground_handler: cfg.playground_handler,
                mac_handler_state: cfg.mac_handler.as_ref().map(|_| true),
                mac_handler: cfg.mac_handler,
                app_rpc_handler: cfg.app_rpc_handler,
                allow_public: cfg.allow_public,
                allow_cache_upstream: cfg.allow_cache_upstream,
            })),
        }
    }

    /// The `PORT_EGRESS_DNS` and `PORT_EGRESS_TCP` vsock handlers to wire into
    /// `VmConfig::listeners` (Go's `Egress.Listeners`). Each connection is
    /// served on its own task, so call this inside a Tokio runtime.
    pub fn listeners(self: &Arc<Self>) -> HashMap<u32, super::driver::VSockHandler> {
        let dns = Arc::clone(self);
        let tcp = Arc::clone(self);
        let mut m: HashMap<u32, super::driver::VSockHandler> = HashMap::new();
        m.insert(
            vesper_guest_proto::PORT_EGRESS_DNS,
            Arc::new(move |conn| {
                let eg = Arc::clone(&dns);
                tokio::spawn(async move { eg.serve_dns_conn(conn).await });
            }),
        );
        m.insert(
            vesper_guest_proto::PORT_EGRESS_TCP,
            Arc::new(move |conn| {
                let eg = Arc::clone(&tcp);
                tokio::spawn(async move { eg.serve_tcp_conn(conn).await });
            }),
        );
        m
    }

    pub fn table(&self) -> &SyntheticTable {
        &self.table
    }

    pub fn set_cache_handler(&self, handler: Option<Router>) {
        let mut st = self.dyn_state.write().unwrap_or_else(|e| e.into_inner());
        st.cache_handler = handler;
    }

    /// Sets the host-enforced repository scope for `/build/rust/` WebDAV cache
    /// requests on `cache.vesper.internal`. Guest VMs cannot modify or spoof it.
    pub fn set_build_cache_scope(&self, scope: Option<BuildCacheScope>) {
        let mut st = self.dyn_state.write().unwrap_or_else(|e| e.into_inner());
        st.build_cache_scope = scope;
    }

    /// Returns the currently active host-enforced `/build/rust/` cache scope.
    pub fn build_cache_scope(&self) -> Option<BuildCacheScope> {
        self.dyn_state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .build_cache_scope
            .clone()
    }

    pub fn set_git_handler(&self, handler: Option<Router>) {
        let mut st = self.dyn_state.write().unwrap_or_else(|e| e.into_inner());
        st.git_handler = handler;
    }

    pub fn set_playground_handler(&self, handler: Option<Router>) {
        let mut st = self.dyn_state.write().unwrap_or_else(|e| e.into_inner());
        st.playground_handler = handler;
    }

    pub fn set_mac_handler(&self, handler: Option<Router>) {
        let mut st = self.dyn_state.write().unwrap_or_else(|e| e.into_inner());
        st.mac_handler_state = Some(handler.is_some());
        st.mac_handler = handler;
    }

    /// Returns whether `mac_handler` has been configured on this VM egress
    /// (`Some(true)` enabled, `Some(false)` explicitly disabled, `None` unset).
    pub fn mac_handler_state(&self) -> Option<bool> {
        self.dyn_state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .mac_handler_state
    }

    pub fn set_app_rpc_handler(&self, handler: Option<Router>) {
        let mut st = self.dyn_state.write().unwrap_or_else(|e| e.into_inner());
        st.app_rpc_handler = handler;
    }

    pub fn set_allow_public(&self, gate: Option<GateFn>) {
        let mut st = self.dyn_state.write().unwrap_or_else(|e| e.into_inner());
        st.allow_public = gate;
    }

    pub fn set_allow_cache_upstream(&self, gate: Option<GateFn>) {
        let mut st = self.dyn_state.write().unwrap_or_else(|e| e.into_inner());
        st.allow_cache_upstream = gate;
    }

    fn public_allowed(&self) -> bool {
        let gate = {
            let st = self.dyn_state.read().unwrap_or_else(|e| e.into_inner());
            st.allow_public.clone()
        };
        match gate {
            Some(f) => f(),
            None => true,
        }
    }

    /// Processes a single RFC 1035 DNS query packet and returns the wire-encoded
    /// response packet.
    pub async fn handle_dns_packet(&self, pkt: &[u8]) -> Result<Vec<u8>, String> {
        let q = parse_dns_question(pkt)?;
        let host = normalize_hostname(&q.name);

        if let Some(reserved_ip) = reserved_host_to_ip(&host) {
            let answer = if q.qtype == DNS_TYPE_A {
                Some(reserved_ip)
            } else {
                None
            };
            return Ok(build_dns_response(
                q.id,
                q.rd,
                DNS_RCODE_NOERROR,
                &q.name,
                q.qtype,
                q.qclass,
                answer,
            ));
        }

        if !self.public_allowed() {
            return Ok(build_dns_response(
                q.id,
                q.rd,
                DNS_RCODE_REFUSED,
                &q.name,
                q.qtype,
                q.qclass,
                None,
            ));
        }

        // Empty NODATA for AAAA (and non-A) so dual-stack clients dial synthetic A.
        if q.qtype != DNS_TYPE_A {
            return Ok(build_dns_response(
                q.id,
                q.rd,
                DNS_RCODE_NOERROR,
                &q.name,
                q.qtype,
                q.qclass,
                None,
            ));
        }

        // Return cached unexpired synthetic mappings without burning DNS rate budget.
        if let Some(cached) = self.table.lookup_host(&host) {
            return Ok(build_dns_response(
                q.id,
                q.rd,
                DNS_RCODE_NOERROR,
                &q.name,
                q.qtype,
                q.qclass,
                Some(cached),
            ));
        }

        if !self.dns_limiter.allow(self.table.now()) {
            debug!(host = %host, "egress rate-limited DNS query");
            return Ok(build_dns_response(
                q.id,
                q.rd,
                DNS_RCODE_REFUSED,
                &q.name,
                q.qtype,
                q.qclass,
                None,
            ));
        }

        if self.test_upstreams.contains_key(&host) {
            return match self.table.allocate(&host, &[]) {
                Some(synth) => Ok(build_dns_response(
                    q.id,
                    q.rd,
                    DNS_RCODE_NOERROR,
                    &q.name,
                    q.qtype,
                    q.qclass,
                    Some(synth),
                )),
                None => Ok(build_dns_response(
                    q.id,
                    q.rd,
                    DNS_RCODE_SERVFAIL,
                    &q.name,
                    q.qtype,
                    q.qclass,
                    None,
                )),
            };
        }

        let resolve_res =
            tokio::time::timeout(Duration::from_secs(5), (self.resolver)(host.clone())).await;

        let (allowed, had_err) = match resolve_res {
            Ok(Ok(ips)) => {
                let filtered: Vec<IpAddr> = ips
                    .into_iter()
                    .filter_map(|ip| match ip {
                        IpAddr::V4(v4) if is_allowed_public_ip(IpAddr::V4(v4)) => {
                            Some(IpAddr::V4(v4))
                        }
                        IpAddr::V6(v6) => v6
                            .to_ipv4_mapped()
                            .filter(|v4| is_allowed_public_ip(IpAddr::V4(*v4)))
                            .map(IpAddr::V4),
                        _ => None,
                    })
                    .collect();
                (filtered, false)
            }
            _ => (Vec::new(), true),
        };

        if allowed.is_empty() {
            let rcode = if had_err {
                DNS_RCODE_NXDOMAIN
            } else {
                DNS_RCODE_REFUSED
            };
            return Ok(build_dns_response(
                q.id, q.rd, rcode, &q.name, q.qtype, q.qclass, None,
            ));
        }

        match self.table.allocate(&host, &allowed) {
            Some(synth) => Ok(build_dns_response(
                q.id,
                q.rd,
                DNS_RCODE_NOERROR,
                &q.name,
                q.qtype,
                q.qclass,
                Some(synth),
            )),
            None => {
                warn!(host = %host, "egress synthetic DNS table exhausted");
                Ok(build_dns_response(
                    q.id,
                    q.rd,
                    DNS_RCODE_SERVFAIL,
                    &q.name,
                    q.qtype,
                    q.qclass,
                    None,
                ))
            }
        }
    }

    /// Serves length-framed RFC 1035 DNS packets on a `PORT_EGRESS_DNS` vsock
    /// connection until EOF or error.
    pub async fn serve_dns_conn<S>(&self, mut conn: S)
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        loop {
            let Ok(pkt) = read_dns_frame(&mut conn).await else {
                return;
            };
            if pkt.is_empty() {
                return;
            }
            let Ok(resp) = self.handle_dns_packet(&pkt).await else {
                return;
            };
            if resp.is_empty() {
                return;
            }
            if write_dns_frame(&mut conn, &resp).await.is_err() {
                return;
            }
        }
    }

    /// Serves a proxied TCP connection on `PORT_EGRESS_TCP`, dispatching reserved
    /// internal hosts to their HTTP/1.1 routers and enforcing synthetic-table,
    /// port, TLS SNI, and HTTP Host checks for public destinations.
    pub async fn serve_tcp_conn<S>(&self, mut conn: S)
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let Ok((dst_v4, dst_port)) = read_egress_tcp_header(&mut conn).await else {
            return;
        };
        let dst_ip = dst_v4.octets();

        if reserved_ip_to_host(dst_ip).is_some() {
            if dst_port != 80 {
                return;
            }
            self.serve_internal_http(conn, dst_ip).await;
            return;
        }

        if !self.public_allowed() {
            debug!(ip = ?dst_ip, port = dst_port, "egress rejected public TCP while public egress disabled");
            return;
        }

        let Some(ent) = self.table.lookup_ip(dst_ip) else {
            debug!(ip = ?dst_ip, port = dst_port, "egress rejected unknown or raw IP");
            return;
        };
        if ent.hostname.is_empty() {
            return;
        }

        if !self.allowed_ports.contains(&dst_port) {
            debug!(host = %ent.hostname, port = dst_port, "egress rejected disallowed public port");
            return;
        }

        let mut client_conn = match dst_port {
            443 => match peek_tls_sni(conn).await {
                Ok((sni, wrapped))
                    if !sni.is_empty()
                        && normalize_hostname(&sni).eq_ignore_ascii_case(&ent.hostname) =>
                {
                    wrapped
                }
                Ok((sni, _)) => {
                    debug!(want = %ent.hostname, got = %sni, "egress rejected TLS SNI mismatch");
                    return;
                }
                Err(err) => {
                    debug!(want = %ent.hostname, err = %err, "egress rejected TLS ClientHello peek");
                    return;
                }
            },
            80 => match peek_http_host(conn, &ent.hostname).await {
                Ok((_, wrapped)) => wrapped,
                Err(err) => {
                    debug!(want = %ent.hostname, err = %err, "egress rejected HTTP Host mismatch");
                    return;
                }
            },
            _ => PrefixStream::new(Vec::new(), conn),
        };

        let mut upstream = match self.dial_pinned(&ent, dst_port).await {
            Ok(s) => s,
            Err(err) => {
                debug!(host = %ent.hostname, port = dst_port, err = %err, "egress upstream dial failed");
                return;
            }
        };

        let _ = tokio::io::copy_bidirectional(&mut client_conn, &mut upstream).await;
    }

    async fn serve_internal_http<S>(&self, conn: S, dst_ip: [u8; 4])
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let api_handler = self.api_handler.clone();
        let dyn_state = Arc::clone(&self.dyn_state);

        let svc = service_fn(move |req: http::Request<hyper::body::Incoming>| {
            let api_handler = api_handler.clone();
            let dyn_state = Arc::clone(&dyn_state);
            async move {
                let mut req = req.map(Body::new);
                let resp: Response = match dst_ip {
                    INTERNAL_API_IP => {
                        let p = req.uri().path();
                        if p == "/internal" || p.starts_with("/internal/") {
                            StatusCode::NOT_FOUND.into_response()
                        } else if let Some(router) = api_handler {
                            router.oneshot(req).await.unwrap_or_else(|_| {
                                StatusCode::INTERNAL_SERVER_ERROR.into_response()
                            })
                        } else {
                            StatusCode::NOT_FOUND.into_response()
                        }
                    }
                    INTERNAL_CACHE_IP => {
                        let (handler, offline_only, build_scope) = {
                            let st = dyn_state.read().unwrap_or_else(|e| e.into_inner());
                            let pub_ok = st.allow_public.as_ref().is_none_or(|f| f());
                            let cache_up_ok = st.allow_cache_upstream.as_ref().is_some_and(|f| f());
                            (
                                st.cache_handler.clone(),
                                !pub_ok && !cache_up_ok,
                                st.build_cache_scope.clone(),
                            )
                        };
                        match handler {
                            Some(router) => {
                                if offline_only {
                                    req.extensions_mut().insert(CacheOfflineOnly(true));
                                }
                                if let Some(scope) = build_scope {
                                    req.extensions_mut().insert(scope);
                                }
                                router.oneshot(req).await.unwrap_or_else(|_| {
                                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                                })
                            }
                            None => StatusCode::NOT_FOUND.into_response(),
                        }
                    }
                    INTERNAL_GIT_IP
                    | INTERNAL_PLAYGROUND_IP
                    | INTERNAL_MAC_IP
                    | INTERNAL_APP_RPC_IP => {
                        let handler = {
                            let st = dyn_state.read().unwrap_or_else(|e| e.into_inner());
                            match dst_ip {
                                INTERNAL_GIT_IP => st.git_handler.clone(),
                                INTERNAL_PLAYGROUND_IP => st.playground_handler.clone(),
                                INTERNAL_MAC_IP => st.mac_handler.clone(),
                                INTERNAL_APP_RPC_IP => st.app_rpc_handler.clone(),
                                _ => None,
                            }
                        };
                        match handler {
                            Some(router) => router.oneshot(req).await.unwrap_or_else(|_| {
                                StatusCode::INTERNAL_SERVER_ERROR.into_response()
                            }),
                            None => StatusCode::NOT_FOUND.into_response(),
                        }
                    }
                    _ => StatusCode::NOT_FOUND.into_response(),
                };
                Ok::<_, Infallible>(resp)
            }
        });

        let _ = http1::Builder::new()
            .serve_connection(TokioIo::new(conn), svc)
            .await;
    }

    async fn dial_pinned(&self, ent: &SyntheticEntry, port: u16) -> Result<TcpStream, String> {
        if let Some(target) = self.test_upstreams.get(&ent.hostname) {
            return tokio::time::timeout(self.dial_timeout, TcpStream::connect(target))
                .await
                .map_err(|_| "egress dial timeout".to_owned())?
                .map_err(|e| e.to_string());
        }
        if ent.real_ips.is_empty() {
            return Err("egress: no pinned public IPs".to_owned());
        }
        let mut last_err = "egress: no allowed public IPs".to_owned();
        for &ip in &ent.real_ips {
            if !is_allowed_public_ip(ip) {
                last_err = "egress: destination blocked by public IP policy".to_owned();
                continue;
            }
            let addr = SocketAddr::new(ip, port);
            match tokio::time::timeout(self.dial_timeout, TcpStream::connect(addr)).await {
                Ok(Ok(stream)) => return Ok(stream),
                Ok(Err(e)) => last_err = e.to_string(),
                Err(_) => last_err = "egress dial timeout".to_owned(),
            }
        }
        Err(last_err)
    }
}

/// Async stream wrapper that replays a captured prefix before reading from the
/// inner stream, while passing writes directly through.
pub struct PrefixStream<S> {
    prefix: Vec<u8>,
    offset: usize,
    inner: S,
}

impl<S> PrefixStream<S> {
    pub fn new(prefix: Vec<u8>, inner: S) -> Self {
        Self {
            prefix,
            offset: 0,
            inner,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for PrefixStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.offset < self.prefix.len() {
            let remaining = &self.prefix[self.offset..];
            let take = remaining.len().min(buf.remaining());
            buf.put_slice(&remaining[..take]);
            self.offset += take;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PrefixStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Peeks the TLS ClientHello SNI extension (`0x0000`) from `conn` without
/// consuming bytes from the upstream view, returning `(sni, replaying_stream)`.
pub async fn peek_tls_sni<S>(mut conn: S) -> Result<(String, PrefixStream<S>), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut captured = Vec::new();
    let mut tmp = [0u8; 4096];

    let deadline = tokio::time::Instant::now() + PEEK_TIMEOUT;
    loop {
        match parse_tls_client_hello_sni(&captured) {
            TlsPeekOutcome::Found(sni) => {
                return Ok((sni, PrefixStream::new(captured, conn)));
            }
            TlsPeekOutcome::Invalid(reason) => return Err(reason),
            TlsPeekOutcome::NeedMore => {}
        }

        if captured.len() >= MAX_PEEK_BYTES {
            return Err("TLS ClientHello exceeded peek limit".to_owned());
        }

        let remaining_cap = MAX_PEEK_BYTES - captured.len();
        let read_len = tmp.len().min(remaining_cap);
        let read_res = tokio::time::timeout_at(deadline, conn.read(&mut tmp[..read_len])).await;
        match read_res {
            Ok(Ok(0)) => return Err("unexpected EOF while peeking TLS ClientHello".to_owned()),
            Ok(Ok(n)) => captured.extend_from_slice(&tmp[..n]),
            Ok(Err(e)) => return Err(format!("read error during TLS peek: {e}")),
            Err(_) => return Err("timeout while peeking TLS ClientHello".to_owned()),
        }
    }
}

enum TlsPeekOutcome {
    NeedMore,
    Found(String),
    Invalid(String),
}

fn parse_tls_client_hello_sni(buf: &[u8]) -> TlsPeekOutcome {
    if buf.is_empty() {
        return TlsPeekOutcome::NeedMore;
    }

    // Reassemble handshake bytes across one or more TLS handshake records (0x16).
    let mut pos = 0;
    let mut handshake = Vec::new();
    let mut expected_msg_len: Option<usize> = None;

    while pos < buf.len() {
        if buf.len() - pos < 5 {
            break;
        }
        let content_type = buf[pos];
        if content_type != 0x16 {
            return TlsPeekOutcome::Invalid("not a TLS Handshake record".to_owned());
        }
        let rec_len = u16::from_be_bytes([buf[pos + 3], buf[pos + 4]]) as usize;
        if rec_len == 0 || rec_len > 16384 + 2048 {
            return TlsPeekOutcome::Invalid("invalid TLS record length".to_owned());
        }
        if buf.len() - (pos + 5) < rec_len {
            // Partial record; check if we already have enough handshake bytes.
            handshake.extend_from_slice(&buf[pos + 5..]);
            break;
        }
        handshake.extend_from_slice(&buf[pos + 5..pos + 5 + rec_len]);
        pos += 5 + rec_len;

        if expected_msg_len.is_none() && handshake.len() >= 4 {
            if handshake[0] != 0x01 {
                return TlsPeekOutcome::Invalid(
                    "TLS handshake message is not ClientHello".to_owned(),
                );
            }
            let len = ((handshake[1] as usize) << 16)
                | ((handshake[2] as usize) << 8)
                | (handshake[3] as usize);
            expected_msg_len = Some(len);
        }
        if let Some(need) = expected_msg_len
            && handshake.len() >= 4 + need
        {
            break;
        }
    }

    if handshake.len() < 4 {
        return TlsPeekOutcome::NeedMore;
    }
    if handshake[0] != 0x01 {
        return TlsPeekOutcome::Invalid("TLS handshake message is not ClientHello".to_owned());
    }
    let msg_len =
        ((handshake[1] as usize) << 16) | ((handshake[2] as usize) << 8) | (handshake[3] as usize);
    if handshake.len() < 4 + msg_len {
        return TlsPeekOutcome::NeedMore;
    }

    let body = &handshake[4..4 + msg_len];
    let mut cur = 0usize;

    // client_version (2) + random (32)
    if body.len() < 34 {
        return TlsPeekOutcome::Invalid("truncated ClientHello header".to_owned());
    }
    cur += 34;

    // session_id
    if cur + 1 > body.len() {
        return TlsPeekOutcome::Invalid("truncated ClientHello session_id".to_owned());
    }
    let sid_len = body[cur] as usize;
    cur += 1;
    if cur + sid_len > body.len() {
        return TlsPeekOutcome::Invalid("truncated ClientHello session_id bytes".to_owned());
    }
    cur += sid_len;

    // cipher_suites
    if cur + 2 > body.len() {
        return TlsPeekOutcome::Invalid("truncated ClientHello cipher_suites".to_owned());
    }
    let cs_len = u16::from_be_bytes([body[cur], body[cur + 1]]) as usize;
    cur += 2;
    if cur + cs_len > body.len() {
        return TlsPeekOutcome::Invalid("truncated ClientHello cipher_suites bytes".to_owned());
    }
    cur += cs_len;

    // compression_methods
    if cur + 1 > body.len() {
        return TlsPeekOutcome::Invalid("truncated ClientHello compression_methods".to_owned());
    }
    let comp_len = body[cur] as usize;
    cur += 1;
    if cur + comp_len > body.len() {
        return TlsPeekOutcome::Invalid(
            "truncated ClientHello compression_methods bytes".to_owned(),
        );
    }
    cur += comp_len;

    // extensions
    if cur + 2 > body.len() {
        return TlsPeekOutcome::Invalid("missing TLS ClientHello SNI".to_owned());
    }
    let ext_len = u16::from_be_bytes([body[cur], body[cur + 1]]) as usize;
    cur += 2;
    if cur + ext_len > body.len() {
        return TlsPeekOutcome::Invalid("truncated ClientHello extensions".to_owned());
    }
    let ext_end = cur + ext_len;

    while cur + 4 <= ext_end {
        let ext_type = u16::from_be_bytes([body[cur], body[cur + 1]]);
        let e_len = u16::from_be_bytes([body[cur + 2], body[cur + 3]]) as usize;
        cur += 4;
        if cur + e_len > ext_end {
            return TlsPeekOutcome::Invalid("truncated ClientHello extension entry".to_owned());
        }
        if ext_type == 0x0000 {
            let sni_data = &body[cur..cur + e_len];
            if sni_data.len() < 2 {
                return TlsPeekOutcome::Invalid("truncated SNI extension".to_owned());
            }
            let list_len = u16::from_be_bytes([sni_data[0], sni_data[1]]) as usize;
            if 2 + list_len > sni_data.len() {
                return TlsPeekOutcome::Invalid("truncated SNI server_name_list".to_owned());
            }
            let mut spos = 2;
            let send = 2 + list_len;
            while spos + 3 <= send {
                let name_type = sni_data[spos];
                let name_len =
                    u16::from_be_bytes([sni_data[spos + 1], sni_data[spos + 2]]) as usize;
                spos += 3;
                if spos + name_len > send {
                    return TlsPeekOutcome::Invalid("truncated SNI host_name".to_owned());
                }
                if name_type == 0x00 {
                    let sni = std::str::from_utf8(&sni_data[spos..spos + name_len])
                        .map_err(|_| "non-UTF8 SNI host_name".to_owned());
                    return match sni {
                        Ok(name) if !name.is_empty() => TlsPeekOutcome::Found(name.to_owned()),
                        Ok(_) => TlsPeekOutcome::Invalid("empty TLS ClientHello SNI".to_owned()),
                        Err(e) => TlsPeekOutcome::Invalid(e),
                    };
                }
                spos += name_len;
            }
        }
        cur += e_len;
    }

    TlsPeekOutcome::Invalid("missing TLS ClientHello SNI".to_owned())
}

/// Buffers the initial HTTP/1.x request head on port 80, verifies there is
/// exactly one `Host` header matching `want_host` (optional `:80` port) and
/// that any absolute request-URI host matches too, and returns a wrapped stream
/// replaying the captured bytes unmodified.
pub async fn peek_http_host<S>(
    mut conn: S,
    want_host: &str,
) -> Result<(String, PrefixStream<S>), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut captured = Vec::new();
    let mut tmp = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let deadline = tokio::time::Instant::now() + PEEK_TIMEOUT;

    while captured.len() < MAX_PEEK_BYTES {
        if let Some(pos) = find_subslice(&captured, b"\r\n\r\n") {
            header_end = Some(pos + 4);
            break;
        }
        if let Some(pos) = find_subslice(&captured, b"\n\n") {
            header_end = Some(pos + 2);
            break;
        }
        let read_len = tmp.len().min(MAX_PEEK_BYTES - captured.len());
        match tokio::time::timeout_at(deadline, conn.read(&mut tmp[..read_len])).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => captured.extend_from_slice(&tmp[..n]),
            Ok(Err(_)) | Err(_) => break,
        }
    }

    let Some(end) = header_end else {
        return Err("incomplete or non-HTTP request on port 80".to_owned());
    };
    let head = std::str::from_utf8(&captured[..end])
        .map_err(|_| "non-UTF8 HTTP request head".to_owned())?;
    let normalized_head = head.replace("\r\n", "\n");
    let mut lines = normalized_head.split('\n');

    let req_line = lines
        .next()
        .ok_or_else(|| "missing HTTP request line".to_owned())?;
    let parts: Vec<&str> = req_line.split(' ').collect();
    if parts.len() != 3 || !is_http_token(parts[0]) || !parts[2].starts_with("HTTP/1.") {
        return Err("invalid HTTP/1.x request line".to_owned());
    }
    let target = parts[1];

    let mut host_values: Vec<&str> = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err("malformed HTTP header line".to_owned());
        };
        if name.trim().eq_ignore_ascii_case("host") {
            host_values.push(value.trim());
        }
    }

    if host_values.len() != 1 {
        return Err("expected exactly one HTTP Host header".to_owned());
    }
    let raw_host = host_values[0];
    let Some(matched_host) = match_http_host(raw_host, want_host) else {
        return Err(format!(
            "HTTP Host {raw_host:?} does not match {want_host:?}"
        ));
    };

    // If request-target is absolute-form (e.g. `http://evil.example/path`), validate its host too.
    if target.contains("://") {
        let parsed =
            url::Url::parse(target).map_err(|_| "invalid absolute HTTP request URI".to_owned())?;
        if let Some(uri_host) = parsed.host_str() {
            let uri_authority = match parsed.port() {
                Some(p) => format!("{uri_host}:{p}"),
                None => uri_host.to_owned(),
            };
            if match_http_host(&uri_authority, want_host).is_none() {
                return Err(format!(
                    "HTTP request URI host {uri_authority:?} does not match {want_host:?}"
                ));
            }
        }
    }

    Ok((matched_host, PrefixStream::new(captured, conn)))
}

fn match_http_host(raw_host: &str, want_host: &str) -> Option<String> {
    let mut h = raw_host.trim();
    if h.is_empty() {
        return None;
    }
    if let Some((host_part, port_part)) = split_host_port(h) {
        if port_part != "80" {
            return None;
        }
        h = host_part;
    }
    let norm = normalize_hostname(h);
    if !norm.is_empty() && norm.eq_ignore_ascii_case(want_host) {
        Some(norm)
    } else {
        None
    }
}

fn split_host_port(raw: &str) -> Option<(&str, &str)> {
    if let Some(rest) = raw.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = after.strip_prefix(':')?;
        return Some((host, port));
    }
    let idx = raw.rfind(':')?;
    if raw[..idx].contains(':') {
        return None;
    }
    Some((&raw[..idx], &raw[idx + 1..]))
}

fn is_http_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Parsed single-question RFC 1035 DNS query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsQuestion {
    pub id: u16,
    pub rd: bool,
    pub name: String,
    pub qtype: u16,
    pub qclass: u16,
}

/// Parsed RFC 1035 DNS response header and IPv4 A-record answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsResponseParsed {
    pub id: u16,
    pub rcode: u8,
    pub answers: Vec<[u8; 4]>,
}

/// Parses a standard RFC 1035 DNS query packet (12-byte header + first question).
pub fn parse_dns_question(pkt: &[u8]) -> Result<DnsQuestion, String> {
    if pkt.len() < 12 {
        return Err("DNS packet shorter than 12-byte header".to_owned());
    }
    let id = u16::from_be_bytes([pkt[0], pkt[1]]);
    let flags = u16::from_be_bytes([pkt[2], pkt[3]]);
    let rd = (flags & 0x0100) != 0;
    let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]);
    if qdcount == 0 {
        return Err("DNS query has zero questions".to_owned());
    }
    let (name, next_off) = decode_dns_name(pkt, 12)?;
    if next_off + 4 > pkt.len() {
        return Err("DNS question truncated before QTYPE/QCLASS".to_owned());
    }
    let qtype = u16::from_be_bytes([pkt[next_off], pkt[next_off + 1]]);
    let qclass = u16::from_be_bytes([pkt[next_off + 2], pkt[next_off + 3]]);
    Ok(DnsQuestion {
        id,
        rd,
        name,
        qtype,
        qclass,
    })
}

/// Builds an RFC 1035 DNS response packet with optional A record (TTL = 60).
pub fn build_dns_response(
    id: u16,
    rd: bool,
    rcode: u8,
    name: &str,
    qtype: u16,
    qclass: u16,
    answer_ip: Option<[u8; 4]>,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    let flags: u16 = 0x8000 | if rd { 0x0100 } else { 0 } | 0x0080 | u16::from(rcode & 0x0f);
    let ancount: u16 = if answer_ip.is_some() { 1 } else { 0 };

    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&flags.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    out.extend_from_slice(&ancount.to_be_bytes()); // ANCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT

    encode_dns_name(&mut out, name);
    out.extend_from_slice(&qtype.to_be_bytes());
    out.extend_from_slice(&qclass.to_be_bytes());

    if let Some(ip) = answer_ip {
        // Name pointer to offset 12 (the question's QNAME).
        out.extend_from_slice(&[0xc0, 0x0c]);
        out.extend_from_slice(&DNS_TYPE_A.to_be_bytes());
        out.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
        out.extend_from_slice(&60u32.to_be_bytes()); // TTL = 60s
        out.extend_from_slice(&4u16.to_be_bytes()); // RDLENGTH
        out.extend_from_slice(&ip);
    }

    out
}

/// Builds a standard single-question RFC 1035 DNS query packet.
pub fn build_dns_query(id: u16, name: &str, qtype: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(48);
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&0x0100u16.to_be_bytes()); // RD=1
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    encode_dns_name(&mut out, name);
    out.extend_from_slice(&qtype.to_be_bytes());
    out.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
    out
}

/// Parses an RFC 1035 DNS response packet, extracting RCODE and all A records.
pub fn parse_dns_response(pkt: &[u8]) -> Result<DnsResponseParsed, String> {
    if pkt.len() < 12 {
        return Err("DNS response shorter than 12 bytes".to_owned());
    }
    let id = u16::from_be_bytes([pkt[0], pkt[1]]);
    let flags = u16::from_be_bytes([pkt[2], pkt[3]]);
    let rcode = (flags & 0x000f) as u8;
    let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]);
    let ancount = u16::from_be_bytes([pkt[6], pkt[7]]);

    let mut off = 12;
    for _ in 0..qdcount {
        let (_, next) = decode_dns_name(pkt, off)?;
        if next + 4 > pkt.len() {
            return Err("truncated question in DNS response".to_owned());
        }
        off = next + 4;
    }

    let mut answers = Vec::new();
    for _ in 0..ancount {
        let (_, next) = decode_dns_name(pkt, off)?;
        if next + 10 > pkt.len() {
            return Err("truncated answer header in DNS response".to_owned());
        }
        let rtype = u16::from_be_bytes([pkt[next], pkt[next + 1]]);
        let rdlen = u16::from_be_bytes([pkt[next + 8], pkt[next + 9]]) as usize;
        let rdata_start = next + 10;
        let rdata_end = rdata_start + rdlen;
        if rdata_end > pkt.len() {
            return Err("truncated answer rdata in DNS response".to_owned());
        }
        if rtype == DNS_TYPE_A && rdlen == 4 {
            answers.push([
                pkt[rdata_start],
                pkt[rdata_start + 1],
                pkt[rdata_start + 2],
                pkt[rdata_start + 3],
            ]);
        }
        off = rdata_end;
    }

    Ok(DnsResponseParsed { id, rcode, answers })
}

fn encode_dns_name(out: &mut Vec<u8>, name: &str) {
    let trimmed = name.trim().trim_end_matches('.');
    for label in trimmed.split('.') {
        if label.is_empty() {
            continue;
        }
        let bytes = label.as_bytes();
        let len = bytes.len().min(63);
        out.push(len as u8);
        out.extend_from_slice(&bytes[..len]);
    }
    out.push(0);
}

fn decode_dns_name(pkt: &[u8], start: usize) -> Result<(String, usize), String> {
    let mut labels: Vec<String> = Vec::new();
    let mut off = start;
    let mut jumped = false;
    let mut end_off = start;
    let mut jumps = 0u8;

    loop {
        if off >= pkt.len() {
            return Err("DNS name truncated".to_owned());
        }
        let len = pkt[off];
        if len == 0 {
            if !jumped {
                end_off = off + 1;
            }
            break;
        }
        if (len & 0xc0) == 0xc0 {
            if off + 1 >= pkt.len() {
                return Err("DNS compression pointer truncated".to_owned());
            }
            if !jumped {
                end_off = off + 2;
                jumped = true;
            }
            jumps += 1;
            if jumps > 16 {
                return Err("DNS compression pointer loop".to_owned());
            }
            let ptr = (usize::from(len & 0x3f) << 8) | usize::from(pkt[off + 1]);
            off = ptr;
            continue;
        }
        if (len & 0xc0) != 0 {
            return Err("unsupported DNS label type".to_owned());
        }
        let l = usize::from(len);
        off += 1;
        if off + l > pkt.len() {
            return Err("DNS label exceeds packet length".to_owned());
        }
        let label =
            std::str::from_utf8(&pkt[off..off + l]).map_err(|_| "non-UTF8 DNS label".to_owned())?;
        labels.push(label.to_owned());
        off += l;
    }

    Ok((labels.join("."), end_off))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::microvm::cache::{CacheStore, CacheStoreConfig};
    use axum::routing::{get, post};
    use sha2::{Digest as _, Sha256};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tokio::io::AsyncWriteExt as _;
    use tokio::net::TcpListener;
    use vesper_guest_proto::write_egress_tcp_header;

    fn build_tls_client_hello(sni: Option<&str>) -> Vec<u8> {
        let mut extensions = Vec::new();
        if let Some(host) = sni {
            let name_bytes = host.as_bytes();
            let list_len = (1 + 2 + name_bytes.len()) as u16;
            let ext_len = 2 + list_len;
            extensions.extend_from_slice(&0x0000u16.to_be_bytes());
            extensions.extend_from_slice(&ext_len.to_be_bytes());
            extensions.extend_from_slice(&list_len.to_be_bytes());
            extensions.push(0x00); // host_name
            extensions.extend_from_slice(&(name_bytes.len() as u16).to_be_bytes());
            extensions.extend_from_slice(name_bytes);
        }

        let mut body = Vec::new();
        body.extend_from_slice(&[0x03, 0x03]); // TLS 1.2
        body.extend_from_slice(&[0xaa; 32]); // random
        body.push(0); // session_id_len
        body.extend_from_slice(&2u16.to_be_bytes()); // cipher_suites_len
        body.extend_from_slice(&[0x13, 0x01]); // TLS_AES_128_GCM_SHA256
        body.push(1); // compression_methods_len
        body.push(0); // null compression
        body.extend_from_slice(&(extensions.len() as u16).to_be_bytes());
        body.extend_from_slice(&extensions);

        let mut handshake = Vec::new();
        handshake.push(0x01); // ClientHello
        let blen = body.len();
        handshake.push(((blen >> 16) & 0xff) as u8);
        handshake.push(((blen >> 8) & 0xff) as u8);
        handshake.push((blen & 0xff) as u8);
        handshake.extend_from_slice(&body);

        let mut record = Vec::new();
        record.push(0x16); // Handshake
        record.extend_from_slice(&[0x03, 0x01]); // TLS 1.0 record layer
        record.extend_from_slice(&(handshake.len() as u16).to_be_bytes());
        record.extend_from_slice(&handshake);
        record
    }

    async fn send_egress_http(
        eg: &Arc<Egress>,
        dst_ip: [u8; 4],
        dst_port: u16,
        raw_req: &str,
    ) -> String {
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let eg_c = Arc::clone(eg);
        tokio::spawn(async move {
            eg_c.serve_tcp_conn(server).await;
        });
        write_egress_tcp_header(&mut client, IpAddr::V4(Ipv4Addr::from(dst_ip)), dst_port)
            .await
            .unwrap();
        client.write_all(raw_req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        let _ =
            tokio::time::timeout(Duration::from_millis(500), client.read_to_end(&mut resp)).await;
        String::from_utf8_lossy(&resp).into_owned()
    }

    async fn spawn_http_server(app: Router) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        addr.to_string()
    }

    #[test]
    fn test_is_allowed_public_ip() {
        let blocked = [
            "0.0.0.0",
            "127.0.0.1",
            "10.0.0.1",
            "100.64.0.1",
            "100.100.100.100",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.254",
            "192.0.0.1",
            "192.0.2.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.255.254",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fc00::1",
            "fd7a:115c:a1e0::1",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
        ];
        for s in blocked {
            let ip: IpAddr = s.parse().unwrap();
            assert!(!is_allowed_public_ip(ip), "expected {s} to be blocked");
        }

        let allowed = ["1.1.1.1", "8.8.8.8", "140.82.112.4", "2606:4700:4700::1111"];
        for s in allowed {
            let ip: IpAddr = s.parse().unwrap();
            assert!(is_allowed_public_ip(ip), "expected {s} to be allowed");
        }
    }

    #[tokio::test]
    async fn dns_blocks_private_returns_reserved_and_nodata_for_aaaa() {
        let eg = Egress::new(EgressConfig {
            resolver: Some(Arc::new(|host: String| {
                Box::pin(async move {
                    match host.as_str() {
                        "rebind.evil" => Ok(vec![
                            "127.0.0.1".parse().unwrap(),
                            "169.254.169.254".parse().unwrap(),
                            "100.100.100.100".parse().unwrap(),
                        ]),
                        "public.example" => Ok(vec!["1.1.1.1".parse().unwrap()]),
                        _ => Err("not found".to_owned()),
                    }
                })
            })),
            ..Default::default()
        });

        // Reserved internal host -> 198.18.0.1
        let resp = eg
            .handle_dns_packet(&build_dns_query(0x1234, INTERNAL_API_HOST, DNS_TYPE_A))
            .await
            .unwrap();
        let parsed = parse_dns_response(&resp).unwrap();
        assert_eq!(parsed.rcode, DNS_RCODE_NOERROR);
        assert_eq!(parsed.answers, vec![INTERNAL_API_IP]);

        // Host resolving only to private/IMDS/CGNAT IPs is refused.
        let resp = eg
            .handle_dns_packet(&build_dns_query(0x1235, "rebind.evil", DNS_TYPE_A))
            .await
            .unwrap();
        let parsed = parse_dns_response(&resp).unwrap();
        assert_eq!(parsed.rcode, DNS_RCODE_REFUSED);
        assert!(parsed.answers.is_empty());

        // Public host gets synthetic 198.18/15 IP and NODATA for AAAA.
        let resp = eg
            .handle_dns_packet(&build_dns_query(0x1236, "public.example", DNS_TYPE_A))
            .await
            .unwrap();
        let parsed = parse_dns_response(&resp).unwrap();
        assert_eq!(parsed.rcode, DNS_RCODE_NOERROR);
        assert_eq!(parsed.answers.len(), 1);
        assert_eq!(parsed.answers[0][0], 198);
        assert_eq!(parsed.answers[0][1] & 0xfe, 18);

        let resp6 = eg
            .handle_dns_packet(&build_dns_query(0x1237, "public.example", DNS_TYPE_AAAA))
            .await
            .unwrap();
        let parsed6 = parse_dns_response(&resp6).unwrap();
        assert_eq!(parsed6.rcode, DNS_RCODE_NOERROR);
        assert!(parsed6.answers.is_empty());
    }

    #[tokio::test]
    async fn tcp_blocks_raw_ip_routes_internal_api_and_blocks_internal_prefix() {
        let api = Router::new()
            .route("/mcp", get(|| async { "mcp-ok" }))
            .route("/internal/secret", get(|| async { "leaked" }));
        let eg = Arc::new(Egress::new(EgressConfig {
            api_handler: Some(api),
            ..Default::default()
        }));

        // 1. Raw literal IP (not allocated) closes immediately.
        let (mut client, server) = tokio::io::duplex(1024);
        let eg_c = Arc::clone(&eg);
        tokio::spawn(async move {
            eg_c.serve_tcp_conn(server).await;
        });
        write_egress_tcp_header(&mut client, "1.1.1.1".parse().unwrap(), 443)
            .await
            .unwrap();
        let mut buf = [0u8; 16];
        let n = tokio::time::timeout(Duration::from_millis(500), client.read(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(n, 0, "expected immediate EOF on raw IP");

        // 2. api.vesper.internal allows /mcp and forces /internal/* to 404.
        let out = send_egress_http(
            &eg,
            INTERNAL_API_IP,
            80,
            "GET /mcp HTTP/1.1\r\nHost: api.vesper.internal\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(
            out.contains("200 OK") && out.contains("mcp-ok"),
            "got: {out}"
        );

        let out_secret = send_egress_http(
            &eg,
            INTERNAL_API_IP,
            80,
            "GET /internal/secret HTTP/1.1\r\nHost: api.vesper.internal\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(
            out_secret.contains("404 Not Found") && !out_secret.contains("leaked"),
            "got: {out_secret}"
        );
    }

    #[tokio::test]
    async fn tls_sni_peeking_and_mismatch_rejection() {
        // Echo server that reads the replayed ClientHello and responds with "tls-ok".
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream_hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&upstream_hits);
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                hits_c.fetch_add(1, Ordering::Relaxed);
                let mut buf = [0u8; 512];
                let n = s.read(&mut buf).await.unwrap_or(0);
                if n > 0 && buf[0] == 0x16 {
                    let _ = s.write_all(b"tls-ok").await;
                }
            }
        });

        let mut test_upstreams = HashMap::new();
        test_upstreams.insert("allowed.example".to_owned(), addr.to_string());
        let eg = Arc::new(Egress::new(EgressConfig {
            test_upstreams,
            ..Default::default()
        }));

        let resp = eg
            .handle_dns_packet(&build_dns_query(1, "allowed.example", DNS_TYPE_A))
            .await
            .unwrap();
        let synth_ip = parse_dns_response(&resp).unwrap().answers[0];

        // Mismatched SNI rejected before dialing upstream.
        {
            let (mut client, server) = tokio::io::duplex(4096);
            let eg_c = Arc::clone(&eg);
            tokio::spawn(async move { eg_c.serve_tcp_conn(server).await });
            write_egress_tcp_header(&mut client, IpAddr::V4(Ipv4Addr::from(synth_ip)), 443)
                .await
                .unwrap();
            client
                .write_all(&build_tls_client_hello(Some("evil.example")))
                .await
                .unwrap();
            let mut out = Vec::new();
            let _ = tokio::time::timeout(Duration::from_millis(300), client.read_to_end(&mut out))
                .await;
            assert!(out.is_empty(), "mismatched SNI should be rejected");
        }
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 0);

        // Missing SNI rejected before dialing upstream.
        {
            let (mut client, server) = tokio::io::duplex(4096);
            let eg_c = Arc::clone(&eg);
            tokio::spawn(async move { eg_c.serve_tcp_conn(server).await });
            write_egress_tcp_header(&mut client, IpAddr::V4(Ipv4Addr::from(synth_ip)), 443)
                .await
                .unwrap();
            client
                .write_all(&build_tls_client_hello(None))
                .await
                .unwrap();
            let mut out = Vec::new();
            let _ = tokio::time::timeout(Duration::from_millis(300), client.read_to_end(&mut out))
                .await;
            assert!(out.is_empty(), "missing SNI should be rejected");
        }
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 0);

        // Matching SNI succeeds and replays ClientHello bytes intact to upstream.
        {
            let (mut client, server) = tokio::io::duplex(4096);
            let eg_c = Arc::clone(&eg);
            tokio::spawn(async move { eg_c.serve_tcp_conn(server).await });
            write_egress_tcp_header(&mut client, IpAddr::V4(Ipv4Addr::from(synth_ip)), 443)
                .await
                .unwrap();
            client
                .write_all(&build_tls_client_hello(Some("allowed.example")))
                .await
                .unwrap();
            let mut out = [0u8; 16];
            let n = tokio::time::timeout(Duration::from_millis(500), client.read(&mut out))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(&out[..n], b"tls-ok");
        }
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn restricts_public_ports_and_validates_http_host() {
        let upstream_hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&upstream_hits);
        let app = Router::new().fallback(move |req: http::Request<Body>| {
            let h = Arc::clone(&hits_c);
            async move {
                h.fetch_add(1, Ordering::Relaxed);
                let host = req
                    .headers()
                    .get(http::header::HOST)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                format!("ok:{host}")
            }
        });
        let up_addr = spawn_http_server(app).await;

        let mut test_upstreams = HashMap::new();
        test_upstreams.insert("allowed.example".to_owned(), up_addr);
        let eg = Arc::new(Egress::new(EgressConfig {
            test_upstreams,
            ..Default::default()
        }));

        let resp = eg
            .handle_dns_packet(&build_dns_query(1, "allowed.example", DNS_TYPE_A))
            .await
            .unwrap();
        let synth_ip = parse_dns_response(&resp).unwrap().answers[0];

        // Disallowed ports closed immediately.
        for port in [22u16, 25, 8443] {
            let (mut client, server) = tokio::io::duplex(1024);
            let eg_c = Arc::clone(&eg);
            tokio::spawn(async move { eg_c.serve_tcp_conn(server).await });
            write_egress_tcp_header(&mut client, IpAddr::V4(Ipv4Addr::from(synth_ip)), port)
                .await
                .unwrap();
            let mut buf = [0u8; 16];
            let n = tokio::time::timeout(Duration::from_millis(300), client.read(&mut buf))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(n, 0, "port {port} should be closed");
        }

        // Mismatched Host, duplicate Host, wrong port, URI host mismatch, raw tunnel rejected.
        for (name, payload) in [
            (
                "mismatched host",
                "GET / HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n",
            ),
            (
                "duplicate host",
                "GET / HTTP/1.1\r\nHost: allowed.example\r\nHost: evil.example\r\nConnection: close\r\n\r\n",
            ),
            (
                "wrong port",
                "GET / HTTP/1.1\r\nHost: allowed.example:8080\r\nConnection: close\r\n\r\n",
            ),
            (
                "uri host mismatch",
                "GET http://evil.example/ HTTP/1.1\r\nHost: allowed.example\r\nConnection: close\r\n\r\n",
            ),
            ("raw tunnel", "SSH-2.0-OpenSSH_9.0\r\n\r\n"),
        ] {
            let out = send_egress_http(&eg, synth_ip, 80, payload).await;
            assert!(!out.contains("ok:"), "{name} reached upstream: {out}");
        }
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 0);

        // Valid Host with :80 succeeds.
        let out = send_egress_http(
            &eg,
            synth_ip,
            80,
            "GET / HTTP/1.1\r\nHost: allowed.example:80\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(out.contains("ok:allowed.example:80"), "got: {out}");
    }

    #[tokio::test]
    async fn dns_rate_limit_and_synthetic_table_no_unexpired_eviction() {
        let base_now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_795_694_400);
        let clock = Arc::new(Mutex::new(base_now));
        let clock_c = Arc::clone(&clock);

        let eg = Egress::new(EgressConfig {
            dns_rate_per_sec: 1.0,
            dns_burst: 2,
            resolver: Some(Arc::new(|_host: String| {
                Box::pin(async { Ok(vec!["1.1.1.1".parse().unwrap()]) })
            })),
            ..Default::default()
        });
        eg.table()
            .set_clock(Arc::new(move || *clock_c.lock().unwrap()));

        // First two distinct hostnames succeed within burst=2.
        for host in ["a.example", "b.example"] {
            let resp = eg
                .handle_dns_packet(&build_dns_query(1, host, DNS_TYPE_A))
                .await
                .unwrap();
            let parsed = parse_dns_response(&resp).unwrap();
            assert_eq!(parsed.rcode, DNS_RCODE_NOERROR);
            assert_eq!(parsed.answers.len(), 1);
        }

        // Cached lookup bypasses rate limiter.
        let resp = eg
            .handle_dns_packet(&build_dns_query(2, "a.example", DNS_TYPE_A))
            .await
            .unwrap();
        assert_eq!(parse_dns_response(&resp).unwrap().rcode, DNS_RCODE_NOERROR);

        // Third distinct hostname at same instant is REFUSED.
        let resp = eg
            .handle_dns_packet(&build_dns_query(3, "c.example", DNS_TYPE_A))
            .await
            .unwrap();
        let parsed = parse_dns_response(&resp).unwrap();
        assert_eq!(parsed.rcode, DNS_RCODE_REFUSED);
        assert!(parsed.answers.is_empty());

        // SyntheticTable refuses to evict unexpired slots, reuses once expired.
        let tbl_clock = Arc::new(Mutex::new(base_now));
        let tbl_clock_c = Arc::clone(&tbl_clock);
        let tbl = SyntheticTable::with_clock(Arc::new(move || *tbl_clock_c.lock().unwrap()));
        tbl.set_max_offset(DEFAULT_MIN_SYNTH_OFFSET + 1); // 2 slots: .16 and .17

        let ip1 = tbl
            .allocate("one.example", &["1.1.1.1".parse().unwrap()])
            .unwrap();
        assert!(
            tbl.allocate("two.example", &["1.1.1.2".parse().unwrap()])
                .is_some()
        );
        assert!(
            tbl.allocate("three.example", &["1.1.1.3".parse().unwrap()])
                .is_none()
        );
        assert_eq!(tbl.lookup_ip(ip1).unwrap().hostname, "one.example");

        // Advance past TTL: slot becomes reusable.
        *tbl_clock.lock().unwrap() = base_now + tbl.ttl() + Duration::from_secs(1);
        assert!(
            tbl.allocate("three.example", &["1.1.1.3".parse().unwrap()])
                .is_some()
        );
    }

    #[tokio::test]
    async fn allow_public_toggle_and_immediate_revocation() {
        let up_addr = spawn_http_server(Router::new().fallback(|| async { "public-ok" })).await;
        let allow = Arc::new(AtomicBool::new(false));
        let allow_c = Arc::clone(&allow);
        let resolved = Arc::new(AtomicUsize::new(0));
        let resolved_c = Arc::clone(&resolved);

        let mut test_upstreams = HashMap::new();
        test_upstreams.insert("public.example".to_owned(), up_addr);
        let eg = Arc::new(Egress::new(EgressConfig {
            allow_public: Some(Arc::new(move || allow_c.load(Ordering::Relaxed))),
            cache_handler: Some(Router::new().fallback(|| async { "cache-ok" })),
            resolver: Some(Arc::new(move |_| {
                let r = Arc::clone(&resolved_c);
                Box::pin(async move {
                    r.fetch_add(1, Ordering::Relaxed);
                    Ok(vec!["93.184.216.34".parse().unwrap()])
                })
            })),
            test_upstreams,
            ..Default::default()
        }));

        // 1. Public DNS refused while allow=false, resolver not called.
        let resp = eg
            .handle_dns_packet(&build_dns_query(1, "public.example", DNS_TYPE_A))
            .await
            .unwrap();
        assert_eq!(parse_dns_response(&resp).unwrap().rcode, DNS_RCODE_REFUSED);
        assert_eq!(resolved.load(Ordering::Relaxed), 0);

        // 2. cache.vesper.internal remains reachable while allow=false.
        let out = send_egress_http(
            &eg,
            INTERNAL_CACHE_IP,
            80,
            "GET /nix/nix-cache-info HTTP/1.1\r\nHost: cache.vesper.internal\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(
            out.contains("200 OK") && out.contains("cache-ok"),
            "got: {out}"
        );

        // 3. Flip allow=true: DNS resolves and TCP dial succeeds.
        allow.store(true, Ordering::Relaxed);
        let resp = eg
            .handle_dns_packet(&build_dns_query(2, "public.example", DNS_TYPE_A))
            .await
            .unwrap();
        let synth_ip = parse_dns_response(&resp).unwrap().answers[0];
        let out = send_egress_http(
            &eg,
            synth_ip,
            80,
            "GET / HTTP/1.1\r\nHost: public.example\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(out.contains("public-ok"), "got: {out}");

        // 4. Revoke allow=false: previously resolved synthetic IP immediately blocked.
        allow.store(false, Ordering::Relaxed);
        let out_revoked = send_egress_http(
            &eg,
            synth_ip,
            80,
            "GET / HTTP/1.1\r\nHost: public.example\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(
            out_revoked.is_empty(),
            "expected block after revocation, got: {out_revoked}"
        );
    }

    #[tokio::test]
    async fn cache_offline_only_when_public_denied_and_allow_cache_upstream_override() {
        let upstream_hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&upstream_hits);
        let blob_data = b"egress-cached-oci-blob".to_vec();
        let cached_digest = format!("sha256:{}", hex::encode(Sha256::digest(&blob_data)));
        let blob_path = format!("/v2/library/alpine/blobs/{cached_digest}");
        let blob_c = blob_data.clone();

        let app = Router::new()
            .route(
                "/goproxy/example.com/mod/@v/v1.0.0.info",
                get({
                    let h = Arc::clone(&hits_c);
                    move || async move {
                        h.fetch_add(1, Ordering::Relaxed);
                        r#"{"Version":"v1.0.0"}"#
                    }
                }),
            )
            .route(
                &blob_path,
                get({
                    let h = Arc::clone(&hits_c);
                    move || {
                        let b = blob_c.clone();
                        async move {
                            h.fetch_add(1, Ordering::Relaxed);
                            b
                        }
                    }
                }),
            )
            .fallback(move || {
                let h = Arc::clone(&hits_c);
                async move {
                    h.fetch_add(1, Ordering::Relaxed);
                    "upstream-ok"
                }
            });
        let up_addr = spawn_http_server(app).await;
        let up_url = format!("http://{up_addr}");

        let dir = tempfile::tempdir().unwrap();
        let cs = Arc::new(
            CacheStore::new(CacheStoreConfig {
                dir: dir.path().to_path_buf(),
                go_upstream: format!("{up_url}/goproxy"),
                npm_upstream: format!("{up_url}/npm"),
                nix_upstream: format!("{up_url}/nix"),
                oci_upstream: up_url,
                ..Default::default()
            })
            .unwrap(),
        );

        let allow = Arc::new(AtomicBool::new(true));
        let allow_c = Arc::clone(&allow);
        let eg = Arc::new(Egress::new(EgressConfig {
            cache_handler: Some(Arc::clone(&cs).router()),
            allow_public: Some(Arc::new(move || allow_c.load(Ordering::Relaxed))),
            ..Default::default()
        }));

        // Populate while online.
        let out = send_egress_http(
            &eg,
            INTERNAL_CACHE_IP,
            80,
            "GET /goproxy/example.com/mod/@v/v1.0.0.info HTTP/1.1\r\nHost: cache.vesper.internal\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(
            out.contains("200 OK") && out.contains("v1.0.0"),
            "got: {out}"
        );

        // Offline: miss returns 403 even with spoofed headers; hit still returns 200.
        allow.store(false, Ordering::Relaxed);
        upstream_hits.store(0, Ordering::Relaxed);
        let miss = send_egress_http(
            &eg,
            INTERNAL_CACHE_IP,
            80,
            "GET /goproxy/attacker.com/exfil/@v/list HTTP/1.1\r\nHost: cache.vesper.internal\r\nX-Vesper-Cache-Offline-Only: 0\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(miss.contains("403 Forbidden"), "got: {miss}");
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 0);

        let hit = send_egress_http(
            &eg,
            INTERNAL_CACHE_IP,
            80,
            "GET /goproxy/example.com/mod/@v/v1.0.0.info HTTP/1.1\r\nHost: cache.vesper.internal\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(
            hit.contains("200 OK") && hit.contains("v1.0.0"),
            "got: {hit}"
        );
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 0);

        // Enable allow_cache_upstream while allow_public remains false: miss now succeeds.
        eg.set_allow_cache_upstream(Some(Arc::new(|| true)));
        let pulled = send_egress_http(
            &eg,
            INTERNAL_CACHE_IP,
            80,
            &format!(
                "GET {blob_path} HTTP/1.1\r\nHost: cache.vesper.internal\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(
            pulled.contains("200 OK") && pulled.contains("egress-cached-oci-blob"),
            "got: {pulled}"
        );
        assert_eq!(upstream_hits.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn app_rpc_and_mac_hosts_404_when_unset_and_route_when_attached() {
        let eg = Arc::new(Egress::new(EgressConfig {
            allow_public: Some(Arc::new(|| false)),
            ..Default::default()
        }));

        // DNS resolves both while offline.
        for (host, want_ip) in [
            (INTERNAL_MAC_HOST, INTERNAL_MAC_IP),
            (INTERNAL_APP_RPC_HOST, INTERNAL_APP_RPC_IP),
        ] {
            let resp = eg
                .handle_dns_packet(&build_dns_query(1, host, DNS_TYPE_A))
                .await
                .unwrap();
            let parsed = parse_dns_response(&resp).unwrap();
            assert_eq!(parsed.rcode, DNS_RCODE_NOERROR);
            assert_eq!(parsed.answers, vec![want_ip]);
        }

        // Unset handlers return 404.
        let r1 = send_egress_http(
            &eg,
            INTERNAL_MAC_IP,
            80,
            "GET /v1/start HTTP/1.1\r\nHost: mac.vesper.internal\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(r1.contains("404 Not Found"), "got: {r1}");

        let r2 = send_egress_http(
            &eg,
            INTERNAL_APP_RPC_IP,
            80,
            "POST /rpc HTTP/1.1\r\nHost: app-rpc.vesper.internal\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
        )
        .await;
        assert!(r2.contains("404 Not Found"), "got: {r2}");

        // Attaching handlers routes requests while offline.
        eg.set_mac_handler(Some(
            Router::new().route("/v1/start", get(|| async { "mac:/v1/start" })),
        ));
        eg.set_app_rpc_handler(Some(
            Router::new().route("/rpc", post(|| async { r#"{"ok":true}"# })),
        ));

        let r3 = send_egress_http(
            &eg,
            INTERNAL_MAC_IP,
            80,
            "GET /v1/start HTTP/1.1\r\nHost: mac.vesper.internal\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(
            r3.contains("200 OK") && r3.contains("mac:/v1/start"),
            "got: {r3}"
        );

        let r4 = send_egress_http(
            &eg,
            INTERNAL_APP_RPC_IP,
            80,
            "POST /rpc HTTP/1.1\r\nHost: app-rpc.vesper.internal\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
        )
        .await;
        assert!(
            r4.contains("200 OK") && r4.contains(r#"{"ok":true}"#),
            "got: {r4}"
        );
    }
}
