//! Remote profile owner authentication, browser-link pairing, and companion QR
//! pairing services exposed over UniFFI (`Api*` / `api_*`).

use serde::{Deserialize, Serialize};

use crate::transport::ApiTransportError;

const PAIRING_URI_PREFIX: &str = "vesper-pair://v1?data=";
const PAIRING_CODE_PREFIX: &str = "vcp_";

// ============================================================================
// MARK: - Owner Credential -> Device Token Exchange
// ============================================================================

/// Minted revocable `vcd_` device token returned by `POST /api/v1/auth/device-token`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRemoteDeviceToken {
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub device_token: String,
    #[serde(default)]
    pub login: String,
}

// ============================================================================
// MARK: - Browser-Link Remote Desktop / CLI Pairing
// ============================================================================

// ============================================================================
// MARK: - Companion QR Pairing URI Parser & Code Redemption
// ============================================================================

#[derive(Deserialize)]
struct RawPairingPayload {
    #[serde(rename = "v", default)]
    version: i64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    port: i64,
    #[serde(default)]
    cert_sha256: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    lan_hosts: Option<Vec<String>>,
    #[serde(default)]
    tailscale_hosts: Option<Vec<String>>,
    #[serde(default)]
    bonjour_service: String,
}

/// Decoded `vesper-pair://v1?data=<base64url>` mobile companion QR payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiParsedPairingUri {
    pub version: i64,
    pub name: String,
    pub port: u16,
    pub cert_sha256: String,
    pub code: String,
    pub lan_hosts: Vec<String>,
    pub tailscale_hosts: Vec<String>,
    pub bonjour_service: String,
}

/// Parses and validates a `vesper-pair://v1?data=<base64url(json)>` QR pairing URI.
#[uniffi::export]
pub fn api_parse_companion_pairing_uri(
    uri: String,
) -> Result<ApiParsedPairingUri, ApiTransportError> {
    let trimmed = uri.trim();
    let Some(encoded) = trimmed.strip_prefix(PAIRING_URI_PREFIX) else {
        return Err(ApiTransportError::Decoding {
            message: "pairing URI must start with vesper-pair://v1?data=".to_string(),
        });
    };
    if encoded.is_empty() {
        return Err(ApiTransportError::Decoding {
            message: "pairing URI data payload is empty".to_string(),
        });
    }
    let raw_bytes = decode_base64url(encoded).ok_or_else(|| ApiTransportError::Decoding {
        message: "invalid base64url in pairing URI".to_string(),
    })?;
    let raw: RawPairingPayload =
        serde_json::from_slice(&raw_bytes).map_err(|e| ApiTransportError::Decoding {
            message: format!("invalid pairing JSON: {e}"),
        })?;

    let port = u16::try_from(raw.port)
        .ok()
        .filter(|&p| p >= 1)
        .ok_or_else(|| ApiTransportError::Decoding {
            message: format!("pairing port out of range: {}", raw.port),
        })?;
    let code = raw.code.trim().to_string();
    if !code.starts_with(PAIRING_CODE_PREFIX) {
        return Err(ApiTransportError::Decoding {
            message: "pairing code must start with vcp_".to_string(),
        });
    }

    Ok(ApiParsedPairingUri {
        version: if raw.version == 0 { 1 } else { raw.version },
        name: raw.name,
        port,
        cert_sha256: raw.cert_sha256,
        code,
        lan_hosts: raw.lan_hosts.unwrap_or_default(),
        tailscale_hosts: raw.tailscale_hosts.unwrap_or_default(),
        bonjour_service: raw.bonjour_service,
    })
}

fn decode_base64url_sextet(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'-' | b'+' => Some(62),
        b'_' | b'/' => Some(63),
        _ => None,
    }
}

fn decode_base64url(input: &str) -> Option<Vec<u8>> {
    let unpadded = input.trim_end_matches('=');
    let pad_len = input.len() - unpadded.len();
    if pad_len > 2 || (pad_len > 0 && !input.len().is_multiple_of(4)) {
        return None;
    }
    if unpadded.len() % 4 == 1 {
        return None;
    }
    let mut sextets = Vec::with_capacity(unpadded.len());
    for byte in unpadded.bytes() {
        sextets.push(decode_base64url_sextet(byte)?);
    }
    let mut out = Vec::with_capacity((sextets.len() * 3) / 4);
    let (chunks, remainder) = sextets.as_chunks::<4>();
    for &[a, b, c, d] in chunks {
        out.push((a << 2) | (b >> 4));
        out.push((b << 4) | (c >> 2));
        out.push((c << 6) | d);
    }
    match remainder {
        [] => {}
        &[a, b] => {
            out.push((a << 2) | (b >> 4));
        }
        &[a, b, c] => {
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
        }
        _ => return None,
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_base64url_for_test(bytes: &[u8], pad: bool) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        let (chunks, remainder) = bytes.as_chunks::<3>();
        for &[b0, b1, b2] in chunks {
            out.push(ALPHABET[usize::from(b0 >> 2)] as char);
            out.push(ALPHABET[usize::from(((b0 & 0x03) << 4) | (b1 >> 4))] as char);
            out.push(ALPHABET[usize::from(((b1 & 0x0f) << 2) | (b2 >> 6))] as char);
            out.push(ALPHABET[usize::from(b2 & 0x3f)] as char);
        }
        match remainder {
            [] => {}
            &[b0] => {
                out.push(ALPHABET[usize::from(b0 >> 2)] as char);
                out.push(ALPHABET[usize::from((b0 & 0x03) << 4)] as char);
                if pad {
                    out.push_str("==");
                }
            }
            &[b0, b1] => {
                out.push(ALPHABET[usize::from(b0 >> 2)] as char);
                out.push(ALPHABET[usize::from(((b0 & 0x03) << 4) | (b1 >> 4))] as char);
                out.push(ALPHABET[usize::from((b1 & 0x0f) << 2)] as char);
                if pad {
                    out.push('=');
                }
            }
            _ => unreachable!(),
        }
        out
    }

    #[test]
    fn parse_companion_pairing_uri_golden_and_invalid_cases() {
        let golden_json = br#"{"v":1,"name":"MacBook Pro","port":8443,"cert_sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","code":"vcp_testcode","lan_hosts":["192.168.1.42"],"tailscale_hosts":["macbook.tailnet.ts.net","100.64.0.10"],"bonjour_service":"_vesper._tcp"}"#;

        for pad in [false, true] {
            let uri = format!(
                "vesper-pair://v1?data={}",
                encode_base64url_for_test(golden_json, pad)
            );
            let parsed = api_parse_companion_pairing_uri(uri).expect("valid pairing URI");
            assert_eq!(
                parsed,
                ApiParsedPairingUri {
                    version: 1,
                    name: "MacBook Pro".to_string(),
                    port: 8443,
                    cert_sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                        .to_string(),
                    code: "vcp_testcode".to_string(),
                    lan_hosts: vec!["192.168.1.42".to_string()],
                    tailscale_hosts: vec![
                        "macbook.tailnet.ts.net".to_string(),
                        "100.64.0.10".to_string(),
                    ],
                    bonjour_service: "_vesper._tcp".to_string(),
                }
            );
        }

        // Invalid URIs must be rejected cleanly.
        let zero_port = format!(
            "vesper-pair://v1?data={}",
            encode_base64url_for_test(br#"{"v":1,"port":0,"code":"vcp_abc"}"#, false)
        );
        let overflow_port = format!(
            "vesper-pair://v1?data={}",
            encode_base64url_for_test(br#"{"v":1,"port":70000,"code":"vcp_abc"}"#, false)
        );
        let bad_code = format!(
            "vesper-pair://v1?data={}",
            encode_base64url_for_test(br#"{"v":1,"port":8443,"code":"wrong_prefix"}"#, false)
        );
        for bad_uri in [
            "https://example.com?data=abc",
            "vesper-pair://v1?data=",
            "vesper-pair://v1?data=a",
            "vesper-pair://v1?data=***",
            &zero_port,
            &overflow_port,
            &bad_code,
        ] {
            assert!(
                matches!(
                    api_parse_companion_pairing_uri(bad_uri.to_string()),
                    Err(ApiTransportError::Decoding { .. })
                ),
                "expected Decoding error for {bad_uri}"
            );
        }
    }
}
