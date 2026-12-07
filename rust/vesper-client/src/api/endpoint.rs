//! Companion LAN / Bonjour / Tailscale endpoint candidate ordering and HTTPS URL construction.

use std::collections::HashSet;

/// Transport category for a companion candidate endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ApiCompanionTransport {
    Lan,
    Tailscale,
}

/// One candidate HTTPS endpoint for reaching the paired Mac.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ApiCompanionEndpoint {
    pub url: String,
    pub host: String,
    pub port: i64,
    pub transport: ApiCompanionTransport,
}

/// Builds the deduplicated candidate list in priority order:
/// 1. Live Bonjour-discovered LAN hosts
/// 2. Saved LAN hosts from pairing
/// 3. Tailscale MagicDNS / Tailscale IPv4 hosts
#[uniffi::export]
pub fn api_companion_candidates(
    lan_hosts: Vec<String>,
    tailscale_hosts: Vec<String>,
    port: i64,
    bonjour_lan_hosts: Vec<String>,
) -> Vec<ApiCompanionEndpoint> {
    if !(0..=65535).contains(&port) {
        return Vec::new();
    }

    let mut result = Vec::new();
    let mut seen = HashSet::new();

    let mut push_host = |raw_host: String, transport: ApiCompanionTransport| {
        let trimmed = raw_host.trim();
        if trimmed.is_empty() {
            return;
        }
        if !seen.insert(trimmed.to_ascii_lowercase()) {
            return;
        }
        if let Some(url) = format_https_url(trimmed, port) {
            result.push(ApiCompanionEndpoint {
                url,
                host: trimmed.to_string(),
                port,
                transport,
            });
        }
    };

    for h in bonjour_lan_hosts {
        push_host(h, ApiCompanionTransport::Lan);
    }
    for h in lan_hosts {
        push_host(h, ApiCompanionTransport::Lan);
    }
    for h in tailscale_hosts {
        push_host(h, ApiCompanionTransport::Tailscale);
    }

    result
}

fn format_https_url(host: &str, port: i64) -> Option<String> {
    if host.is_empty()
        || host
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'/' | b'?' | b'#' | b'@' | b'\\'))
    {
        return None;
    }

    // Wrap bare IPv6 literals in brackets, matching URLComponents.
    if host.contains(':') {
        if host.starts_with('[') && host.ends_with(']') && host.len() > 2 {
            let inner = &host[1..host.len() - 1];
            if inner.contains('[') || inner.contains(']') {
                return None;
            }
            return Some(format!("https://{host}:{port}"));
        }
        if host.contains('[') || host.contains(']') {
            return None;
        }
        return Some(format!("https://[{host}]:{port}"));
    }

    if host.contains('[') || host.contains(']') {
        return None;
    }
    Some(format!("https://{host}:{port}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn companion_candidates_order_dedup_and_ipv6() {
        let candidates = api_companion_candidates(
            vec![
                " 192.168.1.42 ".to_string(),
                "192.168.1.50".to_string(), // duplicate of Bonjour LAN
                "".to_string(),
                "   ".to_string(),
            ],
            vec![
                "MAC.TAILNET.TS.NET".to_string(),
                "mac.tailnet.ts.net".to_string(), // case-insensitive dup
                "100.64.0.10".to_string(),
            ],
            8443,
            vec!["192.168.1.50".to_string(), "fe80::1".to_string()],
        );

        let summary: Vec<(&str, ApiCompanionTransport)> = candidates
            .iter()
            .map(|c| (c.url.as_str(), c.transport))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("https://192.168.1.50:8443", ApiCompanionTransport::Lan),
                ("https://[fe80::1]:8443", ApiCompanionTransport::Lan),
                ("https://192.168.1.42:8443", ApiCompanionTransport::Lan),
                (
                    "https://MAC.TAILNET.TS.NET:8443",
                    ApiCompanionTransport::Tailscale
                ),
                ("https://100.64.0.10:8443", ApiCompanionTransport::Tailscale),
            ]
        );
    }

    #[test]
    fn companion_candidates_handles_bracketed_ipv6_and_invalid_inputs() {
        let ok = api_companion_candidates(
            vec!["[::1]".to_string(), "bad/host".to_string()],
            vec![],
            443,
            vec![],
        );
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].url, "https://[::1]:443");

        assert!(
            api_companion_candidates(vec!["192.168.1.1".to_string()], vec![], -1, vec![])
                .is_empty()
        );
        assert!(
            api_companion_candidates(vec!["192.168.1.1".to_string()], vec![], 70000, vec![])
                .is_empty()
        );
    }
}
