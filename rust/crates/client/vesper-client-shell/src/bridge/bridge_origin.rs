//! Origin checks for the page bridge (`BridgeOrigin.swift`).

use super::common::parse_url;

/// Default port for a URL scheme (`https` → 443, anything else → 80).
#[uniffi::export]
pub fn sh_br_default_port(scheme: String) -> i64 {
    default_port_str(&scheme)
}

fn default_port_str(scheme: &str) -> i64 {
    if scheme.eq_ignore_ascii_case("https") {
        443
    } else {
        80
    }
}

/// Lowercases a host, strips optional IPv6 brackets, and folds loopback names to `"localhost"`.
#[uniffi::export]
pub fn sh_br_normalized_host(host: String) -> String {
    normalized_host_str(&host)
}

fn normalized_host_str(host: &str) -> String {
    let mut h = host.to_lowercase();
    if h.starts_with('[') && h.ends_with(']') && h.len() >= 2 {
        h = h[1..h.len() - 1].to_string();
    }
    if h == "127.0.0.1" || h == "::1" {
        "localhost".to_string()
    } else {
        h
    }
}

/// Checks whether `(scheme, host, port)` matches `(base_scheme, base_host, base_port)`.
/// `port` `None` or `Some(0)` means the scheme's default port.
#[uniffi::export]
pub fn sh_br_origin_matches(
    scheme: String,
    host: String,
    port: Option<i64>,
    base_scheme: String,
    base_host: String,
    base_port: Option<i64>,
) -> bool {
    if !scheme.eq_ignore_ascii_case(&base_scheme) {
        return false;
    }
    if normalized_host_str(&host) != normalized_host_str(&base_host) {
        return false;
    }
    let bp = base_port.unwrap_or_else(|| default_port_str(&base_scheme));
    let p = match port {
        None | Some(0) => default_port_str(&scheme),
        Some(v) => v,
    };
    p == bp
}

/// Checks whether `url` has the same origin as `base_url` (with loopback folding).
#[uniffi::export]
pub fn sh_br_origin_matches_url(url: String, base_url: String) -> bool {
    let Some(u) = parse_url(&url) else {
        return false;
    };
    let Some(b) = parse_url(&base_url) else {
        return false;
    };
    sh_br_origin_matches(
        u.scheme,
        u.host,
        u.port.map(i64::from),
        b.scheme,
        b.host,
        b.port.map(i64::from),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_loopback_variants_and_rejects_mismatches() {
        let base_s = "http".to_string();
        let base_h = "127.0.0.1".to_string();
        let base_p = Some(8080);

        assert!(sh_br_origin_matches(
            "http".into(),
            "127.0.0.1".into(),
            Some(8080),
            base_s.clone(),
            base_h.clone(),
            base_p
        ));
        assert!(sh_br_origin_matches(
            "http".into(),
            "localhost".into(),
            Some(8080),
            base_s.clone(),
            base_h.clone(),
            base_p
        ));
        assert!(sh_br_origin_matches(
            "http".into(),
            "::1".into(),
            Some(8080),
            base_s.clone(),
            base_h.clone(),
            base_p
        ));
        assert!(sh_br_origin_matches(
            "http".into(),
            "[::1]".into(),
            Some(8080),
            base_s.clone(),
            base_h.clone(),
            base_p
        ));
        assert!(!sh_br_origin_matches(
            "http".into(),
            "127.0.0.1".into(),
            Some(8090),
            base_s.clone(),
            base_h.clone(),
            base_p
        ));
        assert!(!sh_br_origin_matches(
            "https".into(),
            "127.0.0.1".into(),
            Some(8080),
            base_s.clone(),
            base_h.clone(),
            base_p
        ));
        assert!(!sh_br_origin_matches(
            "http".into(),
            "evil.example".into(),
            Some(8080),
            base_s,
            base_h,
            base_p
        ));
    }

    #[test]
    fn default_ports_and_url_form() {
        assert_eq!(sh_br_default_port("HTTPS".into()), 443);
        assert_eq!(sh_br_default_port("http".into()), 80);
        assert!(sh_br_origin_matches(
            "https".into(),
            "vesper.example".into(),
            Some(0),
            "https".into(),
            "vesper.example".into(),
            None
        ));
        assert!(sh_br_origin_matches(
            "https".into(),
            "vesper.example".into(),
            Some(443),
            "https".into(),
            "vesper.example".into(),
            None
        ));
        assert!(!sh_br_origin_matches(
            "https".into(),
            "vesper.example".into(),
            Some(8443),
            "https".into(),
            "vesper.example".into(),
            None
        ));
        assert!(sh_br_origin_matches_url(
            "http://localhost:8080/chat".into(),
            "http://127.0.0.1:8080".into()
        ));
        assert!(!sh_br_origin_matches_url(
            "http://localhost:8091/chat".into(),
            "http://127.0.0.1:8080".into()
        ));
    }
}
