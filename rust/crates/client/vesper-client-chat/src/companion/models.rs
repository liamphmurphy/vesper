//! Pairing QR payload encoding/decoding, validation, and transport metadata
//! (`CompanionModels.swift`).

use serde::{Deserialize, Serialize};

use super::time::{base64url_decode, base64url_encode};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum CcCompPairingError {
    InvalidUri,
    UnsupportedVersion { version: i64 },
    MissingData,
    InvalidFingerprint,
    NoEndpoints,
    InvalidServerUrl,
    PairingFailed { message: String },
}

impl std::fmt::Display for CcCompPairingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&cc_comp_pairing_error_message(self.clone()))
    }
}

impl std::error::Error for CcCompPairingError {}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompPairingPayload {
    pub v: i64,
    pub name: String,
    pub port: i64,
    pub cert_sha256: String,
    pub code: String,
    pub lan_hosts: Vec<String>,
    pub tailscale_hosts: Vec<String>,
    pub bonjour_service: String,
    /// A standalone server's HTTPS origin. When set, the phone talks to it
    /// directly and verifies it with the system trust store; `port`,
    /// `cert_sha256` and the host lists are unused.
    pub server_url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompTransportKind {
    Lan,
    Tailscale,
    /// A standalone server's HTTPS address (`vesper serve`).
    Server,
}

#[derive(Debug, Serialize, Deserialize)]
struct WirePairingPayload {
    v: i64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    port: i64,
    #[serde(default)]
    cert_sha256: String,
    code: String,
    #[serde(default)]
    lan_hosts: Vec<String>,
    #[serde(default)]
    tailscale_hosts: Vec<String>,
    #[serde(default)]
    bonjour_service: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    server_url: String,
}

#[uniffi::export]
pub fn cc_comp_pairing_error_message(error: CcCompPairingError) -> String {
    match error {
        CcCompPairingError::InvalidUri => "Not a valid Vesper pairing QR code.".to_string(),
        CcCompPairingError::UnsupportedVersion { version } => {
            format!("Pairing QR version {version} isn't supported by this app.")
        }
        CcCompPairingError::MissingData => "Pairing QR code is incomplete.".to_string(),
        CcCompPairingError::InvalidFingerprint => {
            "Pairing QR code has an invalid TLS certificate fingerprint.".to_string()
        }
        CcCompPairingError::NoEndpoints => {
            "No server address was found in the pairing code.".to_string()
        }
        CcCompPairingError::InvalidServerUrl => {
            "Enter your Vesper server's https:// address, like https://vesper.example.ts.net."
                .to_string()
        }
        CcCompPairingError::PairingFailed { message } => message,
    }
}

#[uniffi::export]
pub fn cc_comp_transport_display_name(kind: CcCompTransportKind) -> String {
    match kind {
        CcCompTransportKind::Lan => "Local Wi-Fi".to_string(),
        CcCompTransportKind::Tailscale => "Tailscale".to_string(),
        CcCompTransportKind::Server => "Server".to_string(),
    }
}

/// Normalizes the server address a person types (or a QR carries) to the
/// HTTPS origin the phone connects to: `vesper.example.ts.net` becomes
/// `https://vesper.example.ts.net`. Only HTTPS is accepted, because the
/// address is all the phone has to authenticate the server by. A path,
/// query or credentials are refused: API paths are joined onto the origin.
#[uniffi::export]
pub fn cc_comp_normalize_server_url(raw: String) -> Result<String, CcCompPairingError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CcCompPairingError::InvalidServerUrl);
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = url::Url::parse(&with_scheme).map_err(|_| CcCompPairingError::InvalidServerUrl)?;
    let clean = parsed.scheme() == "https"
        && parsed.host_str().is_some_and(|h| !h.is_empty())
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && matches!(parsed.path(), "" | "/")
        && parsed.query().is_none()
        && parsed.fragment().is_none();
    if !clean {
        return Err(CcCompPairingError::InvalidServerUrl);
    }
    Ok(parsed.origin().ascii_serialization())
}

/// The host part of a normalized server URL, for display.
#[uniffi::export]
pub fn cc_comp_server_url_host(server_url: String) -> String {
    url::Url::parse(&server_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or(server_url)
}

/// Decodes and validates a `vesper-pair://v1?data=<base64url-json>` URI.
#[uniffi::export]
pub fn cc_comp_decode_pairing_uri(uri: String) -> Result<CcCompPairingPayload, CcCompPairingError> {
    let trimmed = uri.trim();
    let Some(rest) = trimmed
        .strip_prefix("vesper-pair://")
        .or_else(|| strip_prefix_case_insensitive(trimmed, "vesper-pair://"))
    else {
        return Err(CcCompPairingError::InvalidUri);
    };

    let (host_and_path, query) = match rest.split_once('?') {
        Some((h, q)) => (h, q),
        None => return Err(CcCompPairingError::InvalidUri),
    };
    let host = host_and_path
        .split_once('/')
        .map(|(h, _)| h)
        .unwrap_or(host_and_path);
    if !host.eq_ignore_ascii_case("v1") {
        return Err(CcCompPairingError::InvalidUri);
    }

    let query_no_frag = query.split_once('#').map(|(q, _)| q).unwrap_or(query);
    let mut encoded_data: Option<&str> = None;
    for pair in query_no_frag.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "data"
            && !v.is_empty()
        {
            encoded_data = Some(v);
            break;
        }
    }
    let Some(encoded) = encoded_data else {
        return Err(CcCompPairingError::InvalidUri);
    };
    let decoded_query = percent_decode(encoded);
    let Some(raw) = base64url_decode(&decoded_query) else {
        return Err(CcCompPairingError::InvalidUri);
    };

    let wire: WirePairingPayload =
        serde_json::from_slice(&raw).map_err(|_| CcCompPairingError::MissingData)?;

    if wire.v != 1 {
        return Err(CcCompPairingError::UnsupportedVersion { version: wire.v });
    }
    if !wire.server_url.trim().is_empty() {
        let server_url = cc_comp_normalize_server_url(wire.server_url)?;
        if wire.code.is_empty() {
            return Err(CcCompPairingError::MissingData);
        }
        let name = if wire.name.is_empty() {
            cc_comp_server_url_host(server_url.clone())
        } else {
            wire.name
        };
        // The system trust store authenticates a server URL; a pin alongside
        // it is ignored rather than half-honoured.
        return Ok(CcCompPairingPayload {
            v: wire.v,
            name,
            port: 0,
            cert_sha256: String::new(),
            code: wire.code,
            lan_hosts: Vec::new(),
            tailscale_hosts: Vec::new(),
            bonjour_service: String::new(),
            server_url,
        });
    }
    let normalized_fp = wire.cert_sha256.trim().to_ascii_lowercase();
    if normalized_fp.len() != 64 || !normalized_fp.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(CcCompPairingError::InvalidFingerprint);
    }
    if wire.port <= 0 || wire.port > 65535 || wire.code.is_empty() {
        return Err(CcCompPairingError::MissingData);
    }
    if wire.lan_hosts.is_empty() && wire.tailscale_hosts.is_empty() {
        return Err(CcCompPairingError::NoEndpoints);
    }

    Ok(CcCompPairingPayload {
        v: wire.v,
        name: if wire.name.is_empty() {
            "Vesper".to_string()
        } else {
            wire.name
        },
        port: wire.port,
        cert_sha256: normalized_fp,
        code: wire.code,
        lan_hosts: wire.lan_hosts,
        tailscale_hosts: wire.tailscale_hosts,
        bonjour_service: if wire.bonjour_service.is_empty() {
            "_vesper._tcp".to_string()
        } else {
            wire.bonjour_service
        },
        server_url: String::new(),
    })
}

/// Encodes a `CcCompPairingPayload` into `vesper-pair://v1?data=<base64url-json>`.
#[uniffi::export]
pub fn cc_comp_encode_pairing_uri(
    payload: CcCompPairingPayload,
) -> Result<String, CcCompPairingError> {
    let wire = WirePairingPayload {
        v: payload.v,
        name: payload.name,
        port: payload.port,
        cert_sha256: payload.cert_sha256,
        code: payload.code,
        lan_hosts: payload.lan_hosts,
        tailscale_hosts: payload.tailscale_hosts,
        bonjour_service: payload.bonjour_service,
        server_url: payload.server_url,
    };
    let raw = serde_json::to_vec(&wire).map_err(|_| CcCompPairingError::MissingData)?;
    let encoded = base64url_encode(&raw);
    Ok(format!("vesper-pair://v1?data={encoded}"))
}

fn strip_prefix_case_insensitive<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() {
        return None;
    }
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(hi), Some(lo)) = (hex_val(b[i + 1]), hex_val(b[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_payload() -> CcCompPairingPayload {
        CcCompPairingPayload {
            v: 1,
            name: "Liam-MBP".to_string(),
            port: 8443,
            cert_sha256: "a1".repeat(32),
            code: "vcp_abc123".to_string(),
            lan_hosts: vec!["192.168.1.42".to_string()],
            tailscale_hosts: vec![
                "liam-mbp.tailnet.ts.net".to_string(),
                "100.64.0.10".to_string(),
            ],
            bonjour_service: "_vesper._tcp".to_string(),
            server_url: String::new(),
        }
    }

    #[test]
    fn pairing_payload_uri_round_trip() {
        let payload = sample_payload();
        let uri = cc_comp_encode_pairing_uri(payload.clone()).unwrap();
        assert!(uri.starts_with("vesper-pair://v1?data="));
        let decoded = cc_comp_decode_pairing_uri(uri).unwrap();
        assert_eq!(decoded, payload);
    }

    #[test]
    fn rejects_invalid_scheme_and_fingerprint() {
        assert_eq!(
            cc_comp_decode_pairing_uri("https://example.com".to_string()),
            Err(CcCompPairingError::InvalidUri)
        );
        let mut bad = sample_payload();
        bad.cert_sha256 = "not-a-sha256".to_string();
        let uri = cc_comp_encode_pairing_uri(bad).unwrap();
        assert_eq!(
            cc_comp_decode_pairing_uri(uri),
            Err(CcCompPairingError::InvalidFingerprint)
        );
    }

    #[test]
    fn rejects_unsupported_version_and_no_endpoints() {
        let mut v2 = sample_payload();
        v2.v = 2;
        let uri = cc_comp_encode_pairing_uri(v2).unwrap();
        assert_eq!(
            cc_comp_decode_pairing_uri(uri),
            Err(CcCompPairingError::UnsupportedVersion { version: 2 })
        );

        let mut no_ep = sample_payload();
        no_ep.lan_hosts.clear();
        no_ep.tailscale_hosts.clear();
        let uri2 = cc_comp_encode_pairing_uri(no_ep).unwrap();
        assert_eq!(
            cc_comp_decode_pairing_uri(uri2),
            Err(CcCompPairingError::NoEndpoints)
        );
    }

    #[test]
    fn normalizes_empty_name_bonjour_and_uppercase_fingerprint() {
        let mut p = sample_payload();
        p.name = String::new();
        p.bonjour_service = String::new();
        p.cert_sha256 = "A1".repeat(32);
        let uri = cc_comp_encode_pairing_uri(p).unwrap();
        let decoded = cc_comp_decode_pairing_uri(uri).unwrap();
        assert_eq!(decoded.name, "Vesper");
        assert_eq!(decoded.bonjour_service, "_vesper._tcp");
        assert_eq!(decoded.cert_sha256, "a1".repeat(32));
    }

    #[test]
    fn server_url_payload_skips_pin_and_host_checks() {
        // What `vesper serve` encodes: no listener port, pin or hosts.
        let raw = serde_json::json!({
            "v": 1,
            "name": "",
            "port": 0,
            "cert_sha256": "",
            "code": "vcp_abc123",
            "lan_hosts": [],
            "tailscale_hosts": [],
            "bonjour_service": "",
            "server_url": "https://Vesper.Tailnet.ts.net/",
        });
        let uri = format!(
            "vesper-pair://v1?data={}",
            base64url_encode(raw.to_string().as_bytes())
        );
        let decoded = cc_comp_decode_pairing_uri(uri).unwrap();
        assert_eq!(decoded.server_url, "https://vesper.tailnet.ts.net");
        assert_eq!(decoded.name, "vesper.tailnet.ts.net");
        assert_eq!(decoded.cert_sha256, "");
        assert_eq!(decoded.port, 0);
        assert!(decoded.lan_hosts.is_empty() && decoded.tailscale_hosts.is_empty());

        // A pin next to a server URL is dropped, never used to half-trust it.
        let mut pinned = decoded.clone();
        pinned.cert_sha256 = "a1".repeat(32);
        let again =
            cc_comp_decode_pairing_uri(cc_comp_encode_pairing_uri(pinned).unwrap()).unwrap();
        assert_eq!(again, decoded);

        let mut plain_http = decoded.clone();
        plain_http.server_url = "http://vesper.tailnet.ts.net".to_string();
        assert_eq!(
            cc_comp_decode_pairing_uri(cc_comp_encode_pairing_uri(plain_http).unwrap()),
            Err(CcCompPairingError::InvalidServerUrl)
        );
    }

    #[test]
    fn normalize_server_url_accepts_only_https_origins() {
        for (raw, want) in [
            ("vesper.tailnet.ts.net", "https://vesper.tailnet.ts.net"),
            (
                "  https://vesper.tailnet.ts.net/  ",
                "https://vesper.tailnet.ts.net",
            ),
            (
                "HTTPS://Vesper.Example.com:8443",
                "https://vesper.example.com:8443",
            ),
            (
                "https://vesper.example.com:443/",
                "https://vesper.example.com",
            ),
            ("100.64.0.10", "https://100.64.0.10"),
        ] {
            assert_eq!(
                cc_comp_normalize_server_url(raw.to_string()).as_deref(),
                Ok(want),
                "{raw}"
            );
        }
        for raw in [
            "",
            "   ",
            "http://vesper.example.com",
            "ftp://vesper.example.com",
            "https://user:pw@vesper.example.com",
            "https://vesper.example.com/vesper",
            "https://vesper.example.com/?a=1",
            "https://vesper.example.com/#x",
            "https://",
        ] {
            assert_eq!(
                cc_comp_normalize_server_url(raw.to_string()),
                Err(CcCompPairingError::InvalidServerUrl),
                "{raw}"
            );
        }
        assert_eq!(
            cc_comp_server_url_host("https://vesper.example.com:8443".to_string()),
            "vesper.example.com"
        );
    }

    #[test]
    fn transport_display_names_and_error_messages() {
        assert_eq!(
            cc_comp_transport_display_name(CcCompTransportKind::Lan),
            "Local Wi-Fi"
        );
        assert_eq!(
            cc_comp_transport_display_name(CcCompTransportKind::Tailscale),
            "Tailscale"
        );
        assert_eq!(
            cc_comp_transport_display_name(CcCompTransportKind::Server),
            "Server"
        );
        assert!(
            cc_comp_pairing_error_message(CcCompPairingError::UnsupportedVersion { version: 3 })
                .contains("version 3")
        );
    }
}
