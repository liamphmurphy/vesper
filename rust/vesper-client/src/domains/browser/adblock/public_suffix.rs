//! Public Suffix List (PSL) host normalization and registrable domain resolution
//! powered by Mozilla's PSL via the `psl` crate.

use serde::{Deserialize, Serialize};

/// Normalizes a raw host or URL string into a lowercase hostname without scheme,
/// port, trailing dots, or IPv6 brackets. Returns `None` for empty or malformed inputs.
pub fn normalize_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return None;
    }

    let mut host = if let Some(scheme_idx) = trimmed.find("://") {
        let scheme = trimmed.get(..scheme_idx)?;
        if scheme.is_empty()
            || !scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            return None;
        }
        let after_scheme = trimmed.get(scheme_idx + 3..)?;
        let authority_end = after_scheme
            .find(['/', '?', '#'])
            .unwrap_or(after_scheme.len());
        let authority = after_scheme.get(..authority_end)?;
        if authority.is_empty() {
            return None;
        }
        let host_port = match authority.rfind('@') {
            Some(at_idx) => authority.get(at_idx + 1..)?,
            None => authority,
        };
        if let Some(after_open) = host_port.strip_prefix('[') {
            let close_idx = after_open.find(']')?;
            let inside = after_open.get(..close_idx)?;
            let trailing = after_open.get(close_idx + 1..)?;
            if !trailing.is_empty() {
                let port = trailing.strip_prefix(':')?;
                if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
            }
            inside.to_string()
        } else {
            match (host_port.find(':'), host_port.rfind(':')) {
                (Some(first), Some(last)) if first == last => {
                    let port = host_port.get(first + 1..)?;
                    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                        return None;
                    }
                    host_port.get(..first)?.to_string()
                }
                _ => host_port.to_string(),
            }
        }
    } else if let Some(after_open) = trimmed.strip_prefix('[') {
        let close_idx = after_open.find(']')?;
        let trailing = after_open.get(close_idx + 1..)?;
        if !trailing.is_empty() {
            let port = trailing.strip_prefix(':')?;
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
        }
        after_open.get(..close_idx)?.to_string()
    } else {
        // Strip `:port` only when there is a single colon (so IPv6 literals are preserved).
        match (trimmed.find(':'), trimmed.rfind(':')) {
            (Some(first), Some(last)) if first == last => {
                let port = trimmed.get(first + 1..)?;
                if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                trimmed.get(..first)?.to_string()
            }
            _ => trimmed,
        }
    };

    while host.ends_with('.') {
        host.pop();
    }

    if host.is_empty() || host.len() > 253 {
        return None;
    }

    if host
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@' | '\\' | '[' | ']'))
    {
        return None;
    }

    // Allow IPv6 literals containing colons; reject malformed dot placement on hostnames.
    if !host.contains(':') && (host.starts_with('.') || host.contains("..")) {
        return None;
    }

    Some(host)
}

/// Returns `true` if the normalized host is an IPv4 or IPv6 address literal.
pub fn is_ip_address(host: &str) -> bool {
    if host.contains(':') {
        return host
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.');
    }
    let mut count = 0usize;
    for label in host.split('.') {
        count += 1;
        if label.is_empty()
            || !label.bytes().all(|b| b.is_ascii_digit())
            || label.parse::<u8>().is_err()
        {
            return false;
        }
    }
    count == 4
}

fn has_numeric_tld(host: &str) -> bool {
    host.rsplit('.')
        .next()
        .is_some_and(|last| !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()))
}

/// Returns the public suffix (eTLD) for `raw_host`, or `None` if invalid or an IP literal.
pub fn public_suffix(raw_host: &str) -> Option<String> {
    let host = normalize_host(raw_host)?;
    if is_ip_address(&host) || has_numeric_tld(&host) {
        return None;
    }
    psl::suffix_str(&host).map(str::to_string)
}

/// Returns `true` if `raw_host` is itself a public suffix (e.g. `github.io`, `co.uk`, `com`, `localhost`).
pub fn is_public_suffix(raw_host: &str) -> bool {
    let Some(host) = normalize_host(raw_host) else {
        return false;
    };
    if is_ip_address(&host) || has_numeric_tld(&host) {
        return false;
    }
    psl::suffix_str(&host).is_some_and(|suffix| suffix == host)
}

/// Returns the registrable domain (eTLD+1) for `raw_host`, or `None` if `raw_host` is an IP literal,
/// single-label host, invalid host, or itself a public suffix (such as `github.io` or `co.uk`).
pub fn registrable_domain(raw_host: &str) -> Option<String> {
    let host = normalize_host(raw_host)?;
    if is_ip_address(&host) || !host.contains('.') || has_numeric_tld(&host) {
        return None;
    }
    psl::domain_str(&host).map(str::to_string)
}

/// Returns the credential domain group for `raw_host`:
/// - The registrable domain (eTLD+1) when one exists (e.g. `sub.alice.github.io` -> `alice.github.io`).
/// - The full normalized host for IP addresses, single-label hosts (`localhost`), or bare public
///   suffixes (`github.io`, `co.uk`) so bare suffixes never group with subdomains.
pub fn domain_group(raw_host: &str) -> String {
    let Some(host) = normalize_host(raw_host) else {
        return raw_host.trim().to_ascii_lowercase();
    };
    registrable_domain(&host).unwrap_or(host)
}

#[uniffi::export]
pub fn br_psl_normalize_host(raw: String) -> Option<String> {
    normalize_host(&raw)
}

#[uniffi::export]
pub fn br_psl_is_ip_address(host: String) -> bool {
    is_ip_address(&host)
}

#[uniffi::export]
pub fn br_psl_public_suffix(raw_host: String) -> Option<String> {
    public_suffix(&raw_host)
}

#[uniffi::export]
pub fn br_psl_is_public_suffix(raw_host: String) -> bool {
    is_public_suffix(&raw_host)
}

#[uniffi::export]
pub fn br_psl_registrable_domain(raw_host: String) -> Option<String> {
    registrable_domain(&raw_host)
}

#[uniffi::export]
pub fn br_psl_domain_group(raw_host: String) -> String {
    domain_group(&raw_host)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostReq {
    host: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OptStrResp {
    value: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BoolResp {
    value: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StrResp {
    value: String,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    let req: HostReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
    match op {
        "psl.normalize_host" => serde_json::to_string(&OptStrResp {
            value: normalize_host(&req.host),
        }),
        "psl.is_ip_address" => serde_json::to_string(&BoolResp {
            value: is_ip_address(&req.host),
        }),
        "psl.public_suffix" => serde_json::to_string(&OptStrResp {
            value: public_suffix(&req.host),
        }),
        "psl.is_public_suffix" => serde_json::to_string(&BoolResp {
            value: is_public_suffix(&req.host),
        }),
        "psl.registrable_domain" => serde_json::to_string(&OptStrResp {
            value: registrable_domain(&req.host),
        }),
        "psl.domain_group" => serde_json::to_string(&StrResp {
            value: domain_group(&req.host),
        }),
        _ => return Err(format!("unknown psl op: {op}")),
    }
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_hosts_urls_ports_and_ipv6() {
        assert_eq!(
            normalize_host("  Example.COM.  ").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            normalize_host("https://Sub.Alice.GitHub.IO.../login").as_deref(),
            Some("sub.alice.github.io")
        );
        assert_eq!(
            normalize_host("example.com:8080").as_deref(),
            Some("example.com")
        );
        assert_eq!(normalize_host("[::1]:8080").as_deref(), Some("::1"));
        assert_eq!(
            normalize_host("http://[::1]:8080/login").as_deref(),
            Some("::1")
        );
        assert_eq!(
            normalize_host("2001:DB8::1").as_deref(),
            Some("2001:db8::1")
        );
        assert!(normalize_host("").is_none());
        assert!(normalize_host(".leading.com").is_none());
        assert!(normalize_host("double..dot.com").is_none());
        assert!(normalize_host("bad:port").is_none());
        assert!(normalize_host("[::1]:bad").is_none());
    }

    #[test]
    fn classifies_ipv4_and_ipv6() {
        assert!(is_ip_address("127.0.0.1"));
        assert!(is_ip_address("::1"));
        assert!(is_ip_address("2001:db8::1"));
        assert!(!is_ip_address("999.0.0.1"));
        assert!(!is_ip_address("example.com"));
    }

    #[test]
    fn resolves_icann_private_wildcards_and_exceptions() {
        assert_eq!(public_suffix("login.bbc.co.uk").as_deref(), Some("co.uk"));
        assert_eq!(
            registrable_domain("login.bbc.co.uk").as_deref(),
            Some("bbc.co.uk")
        );
        assert_eq!(
            registrable_domain("sub.alice.github.io").as_deref(),
            Some("alice.github.io")
        );
        assert_eq!(
            registrable_domain("docs.app.vercel.app").as_deref(),
            Some("app.vercel.app")
        );
        assert_eq!(domain_group("a.ts.net"), "a.ts.net");
        assert_eq!(domain_group("a.supabase.co"), "a.supabase.co");
        assert_eq!(
            domain_group("ec2-1.us-east-1.compute.amazonaws.com"),
            "ec2-1.us-east-1.compute.amazonaws.com"
        );

        // Wildcard & exception rules
        assert!(registrable_domain("foo.ck").is_none());
        assert_eq!(domain_group("sub.a.foo.ck"), "a.foo.ck");
        assert_eq!(domain_group("sub.www.ck"), "www.ck");
        assert_eq!(domain_group("sub.city.kawasaki.jp"), "city.kawasaki.jp");
        assert_eq!(domain_group("a.ward.kawasaki.jp"), "a.ward.kawasaki.jp");

        // Bare public suffixes & loopback/local isolation
        for suffix in [
            "github.io",
            "co.uk",
            "co.in",
            "vercel.app",
            "com",
            "localhost",
        ] {
            assert!(
                is_public_suffix(suffix),
                "{suffix} should be a public suffix"
            );
            assert!(registrable_domain(suffix).is_none());
            assert_eq!(domain_group(suffix), suffix);
        }
        assert_eq!(domain_group("app1.localhost"), "app1.localhost");
        assert_eq!(domain_group("app2.localhost"), "app2.localhost");
        assert_eq!(domain_group("127.0.0.1"), "127.0.0.1");
        assert!(public_suffix("127.1").is_none());
    }
}
