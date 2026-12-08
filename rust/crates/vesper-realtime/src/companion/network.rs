//! Finds how a paired companion can reach this Mac: RFC 1918 LAN addresses,
//! Tailscale CGNAT addresses, and (best effort) the Tailscale MagicDNS name.

use std::ffi::CStr;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkInfo {
    pub host_name: String,
    pub lan_addresses: Vec<String>,
    pub tailscale_addresses: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tailscale_dns: String,
}

const TAILSCALE_TIMEOUT: Duration = Duration::from_millis(800);
/// On macOS the App Store / standalone Tailscale app often keeps its CLI
/// inside the bundle rather than on PATH.
const MAC_APP_CLI: &str = "/Applications/Tailscale.app/Contents/MacOS/Tailscale";

/// Inspects up, non-loopback interfaces for IPv4 LAN/Tailscale addresses
/// (each list sorted and deduplicated) and asks `tailscale status --json` for
/// the MagicDNS name.
pub async fn discover_network() -> NetworkInfo {
    let host = hostname();
    let host = host.trim();
    let host = host.strip_suffix(".local").unwrap_or(host);
    let mut info = NetworkInfo {
        host_name: if host.is_empty() {
            "Mac".into()
        } else {
            host.to_owned()
        },
        ..Default::default()
    };
    classify_into(&mut info, up_ipv4_addresses());
    info.tailscale_dns = discover_tailscale_dns().await;
    info
}

fn classify_into(info: &mut NetworkInfo, addrs: impl IntoIterator<Item = Ipv4Addr>) {
    for ip in addrs {
        if ip.is_loopback() || ip.is_link_local() {
            continue;
        }
        let list = if is_tailscale_ipv4(ip) {
            &mut info.tailscale_addresses
        } else if ip.is_private() {
            &mut info.lan_addresses
        } else {
            continue;
        };
        let s = ip.to_string();
        if !list.contains(&s) {
            list.push(s);
        }
    }
    // Go sorts the dotted strings lexically (slices.Sort), not numerically.
    info.lan_addresses.sort();
    info.tailscale_addresses.sort();
}

/// Tailscale's CGNAT range, 100.64.0.0/10.
fn is_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..=127).contains(&b)
}

fn hostname() -> String {
    let mut buf = [0 as libc::c_char; 256];
    // SAFETY: buf is valid for buf.len() bytes; gethostname NUL-terminates on
    // success when the name fits, and we force a terminator regardless.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr(), buf.len()) };
    if rc != 0 {
        return String::new();
    }
    if let Some(last) = buf.last_mut() {
        *last = 0;
    }
    // SAFETY: buf is NUL-terminated (forced above) and lives for this call.
    unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

/// IPv4 addresses of interfaces that are up and not loopback (Go:
/// `net.Interfaces` + `FlagUp`/`FlagLoopback`).
fn up_ipv4_addresses() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs writes a list head we free with freeifaddrs below.
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return out;
    }
    let mut cur = head;
    while !cur.is_null() {
        // SAFETY: cur is a non-null node of the list getifaddrs returned,
        // valid until freeifaddrs.
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;
        let flags = ifa.ifa_flags as libc::c_int;
        if flags & libc::IFF_UP == 0 || flags & libc::IFF_LOOPBACK != 0 || ifa.ifa_addr.is_null() {
            continue;
        }
        // SAFETY: ifa_addr is non-null and points at a sockaddr of at least
        // the size its family implies.
        let family = libc::c_int::from(unsafe { (*ifa.ifa_addr).sa_family });
        if family != libc::AF_INET {
            continue;
        }
        // SAFETY: an AF_INET address is a sockaddr_in.
        let sin = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
        out.push(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)));
    }
    // SAFETY: head came from a successful getifaddrs and is freed exactly once.
    unsafe { libc::freeifaddrs(head) };
    out
}

fn find_on_path(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(bin))
        .find(|p| p.is_file())
}

async fn discover_tailscale_dns() -> String {
    let bin = match find_on_path("tailscale") {
        Some(p) => p,
        None if std::path::Path::new(MAC_APP_CLI).is_file() => PathBuf::from(MAC_APP_CLI),
        None => return String::new(),
    };
    let child = tokio::process::Command::new(bin)
        .args(["status", "--json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let Ok(Ok(out)) = tokio::time::timeout(TAILSCALE_TIMEOUT, child).await else {
        return String::new();
    };
    if !out.status.success() {
        return String::new();
    }
    parse_tailscale_dns(&out.stdout)
}

fn parse_tailscale_dns(stdout: &[u8]) -> String {
    #[derive(Deserialize)]
    struct Status {
        #[serde(rename = "Self", default)]
        self_: SelfNode,
    }
    #[derive(Deserialize, Default)]
    struct SelfNode {
        #[serde(rename = "DNSName", default)]
        dns_name: String,
    }
    match serde_json::from_slice::<Status>(stdout) {
        Ok(s) => s.self_.dns_name.trim().trim_end_matches('.').to_owned(),
        Err(_) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_lan_and_tailscale_addresses() {
        let mut info = NetworkInfo::default();
        let ips = [
            "192.168.1.42",
            "10.0.0.5",
            "172.16.0.1",
            "172.32.0.1",
            "100.64.0.10",
            "100.127.255.1",
            "100.128.0.1",
            "8.8.8.8",
            "169.254.1.1",
            "127.0.0.1",
            "10.0.0.5",
            "100.100.1.1",
        ];
        classify_into(&mut info, ips.iter().map(|s| s.parse().unwrap()));
        assert_eq!(
            info.lan_addresses,
            ["10.0.0.5", "172.16.0.1", "192.168.1.42"]
        );
        assert_eq!(
            info.tailscale_addresses,
            ["100.100.1.1", "100.127.255.1", "100.64.0.10"]
        );
    }

    #[test]
    fn parses_tailscale_status() {
        assert_eq!(
            parse_tailscale_dns(br#"{"Self":{"DNSName":"mac.tail1.ts.net."}}"#),
            "mac.tail1.ts.net"
        );
        assert_eq!(parse_tailscale_dns(b"{}"), "");
        assert_eq!(parse_tailscale_dns(b"nope"), "");
    }

    #[test]
    fn network_info_json_omits_empty_dns() {
        let info = NetworkInfo {
            host_name: "m".into(),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_string(&info).unwrap(),
            r#"{"host_name":"m","lan_addresses":[],"tailscale_addresses":[]}"#
        );
    }

    #[tokio::test]
    async fn discover_network_returns_a_host_name() {
        let info = discover_network().await;
        assert!(!info.host_name.is_empty());
        assert!(!info.host_name.ends_with(".local"));
    }
}
