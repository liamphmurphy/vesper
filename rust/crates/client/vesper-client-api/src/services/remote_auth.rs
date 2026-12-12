//! Remote profile owner authentication, browser-link pairing, and companion QR
//! pairing services exposed over UniFFI (`Api*` / `api_*`).

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::client::ApiHeaderPair;
use crate::transport::{ApiHttpTransport, ApiSessionConfig, ApiTransportClient, ApiTransportError};

const PAIRING_URI_PREFIX: &str = "vesper-pair://v1?data=";
const PAIRING_CODE_PREFIX: &str = "vcp_";
const POLL_TOKEN_HEADER: &str = "X-Vesper-Poll-Token";

// ============================================================================
// MARK: - Owner Credential -> Device Token Exchange
// ============================================================================

#[derive(Serialize)]
struct AuthDeviceTokenBody<'a> {
    login: &'a str,
    password: &'a str,
    device_name: &'a str,
    platform: &'a str,
}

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

/// Exchanges owner credentials directly for an owner-scoped `vcd_` device token
/// (`POST /api/v1/auth/device-token`).
#[uniffi::export]
pub async fn api_auth_exchange_device_token(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    login: String,
    password: String,
    device_name: String,
    platform: String,
    timeout_secs: f64,
) -> Result<ApiRemoteDeviceToken, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let req = AuthDeviceTokenBody {
        login: &login,
        password: &password,
        device_name: &device_name,
        platform: &platform,
    };
    client
        .send_json(
            "POST",
            "/api/v1/auth/device-token",
            Some(&req),
            timeout_secs,
        )
        .await
}

// ============================================================================
// MARK: - Browser-Link Remote Desktop / CLI Pairing
// ============================================================================

#[derive(Serialize)]
struct RemotePairingStartBody<'a> {
    device_name: &'a str,
    platform: &'a str,
}

/// Pending browser-link pairing session returned by `POST /api/v1/cli-auth/start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRemotePairingSession {
    pub session_id: String,
    pub poll_token: String,
    pub code: String,
    pub verify_url: String,
    pub expires_at: String,
}

/// Starts a browser-link pairing session (`POST /api/v1/cli-auth/start`).
#[uniffi::export]
pub async fn api_remote_pairing_start(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    device_name: String,
    platform: String,
    timeout_secs: f64,
) -> Result<ApiRemotePairingSession, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let req = RemotePairingStartBody {
        device_name: &device_name,
        platform: &platform,
    };
    client
        .send_json("POST", "/api/v1/cli-auth/start", Some(&req), timeout_secs)
        .await
}

/// Current approval state of a browser-link pairing session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum ApiRemotePairingStatus {
    Pending,
    Approved,
    Denied,
    Expired,
}

/// Poll outcome returned by `GET /api/v1/cli-auth/poll/{session_id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRemotePairingPoll {
    pub status: ApiRemotePairingStatus,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub device_token: Option<String>,
    #[serde(default)]
    pub host_name: Option<String>,
}

/// Polls a browser-link pairing session (`GET /api/v1/cli-auth/poll/{session_id}`)
/// authenticating with `X-Vesper-Poll-Token`.
#[uniffi::export]
pub async fn api_remote_pairing_poll(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    session_id: String,
    poll_token: String,
    timeout_secs: f64,
) -> Result<ApiRemotePairingPoll, ApiTransportError> {
    let trimmed = session_id.trim();
    if trimmed.is_empty() || trimmed.contains(['/', '?', '#', '&']) || trimmed.contains("..") {
        return Err(ApiTransportError::InvalidPath {
            path: format!("/api/v1/cli-auth/poll/{session_id}"),
        });
    }
    let path = format!("/api/v1/cli-auth/poll/{trimmed}");
    let client = ApiTransportClient::from_config(config, transport);
    let extra = [ApiHeaderPair {
        name: POLL_TOKEN_HEADER.to_string(),
        value: poll_token,
    }];
    let bytes = client
        .request_raw_with_headers("GET", &path, &extra, None, timeout_secs)
        .await?;
    serde_json::from_slice(&bytes).map_err(|e| ApiTransportError::Decoding {
        message: e.to_string(),
    })
}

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
    let mut chunks = sextets.chunks_exact(4);
    for chunk in &mut chunks {
        if let [a, b, c, d] = *chunk {
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
            out.push((c << 6) | d);
        }
    }
    match chunks.remainder() {
        [] => {}
        [a, b] => {
            out.push((a << 2) | (b >> 4));
        }
        [a, b, c] => {
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
        }
        _ => return None,
    }
    Some(out)
}

#[derive(Serialize)]
struct CompanionPairBody<'a> {
    code: &'a str,
    device_name: &'a str,
    platform: &'a str,
}

/// Redeemed companion device token returned by `POST /api/v1/companion/pair`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCompanionPairResult {
    pub device_id: String,
    pub device_name: String,
    pub device_token: String,
    pub host_name: String,
}

/// Redeems a one-time `vcp_` QR pairing code (`POST /api/v1/companion/pair`).
#[uniffi::export]
pub async fn api_redeem_companion_pairing_code(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    code: String,
    device_name: String,
    platform: String,
    timeout_secs: f64,
) -> Result<ApiCompanionPairResult, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let req = CompanionPairBody {
        code: &code,
        device_name: &device_name,
        platform: &platform,
    };
    client
        .send_json("POST", "/api/v1/companion/pair", Some(&req), timeout_secs)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{ApiHttpRequest, ApiHttpResponse};
    use std::future::Future;
    use std::sync::Mutex;
    use std::task::{Context, Poll, Waker};

    struct FakeTransport {
        last_request: Mutex<Option<ApiHttpRequest>>,
        response: ApiHttpResponse,
    }

    #[async_trait::async_trait]
    impl ApiHttpTransport for FakeTransport {
        async fn execute(
            &self,
            request: ApiHttpRequest,
        ) -> Result<ApiHttpResponse, ApiTransportError> {
            *self.last_request.lock().unwrap_or_else(|e| e.into_inner()) = Some(request);
            Ok(self.response.clone())
        }
    }

    fn poll_ready<F: Future>(fut: F) -> F::Output {
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        let mut pinned = Box::pin(fut);
        match pinned.as_mut().poll(&mut cx) {
            Poll::Ready(out) => out,
            Poll::Pending => panic!("FakeTransport future should complete synchronously"),
        }
    }

    fn encode_base64url_for_test(bytes: &[u8], pad: bool) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        let mut chunks = bytes.chunks_exact(3);
        for chunk in &mut chunks {
            let [b0, b1, b2] = *chunk else { unreachable!() };
            out.push(ALPHABET[usize::from(b0 >> 2)] as char);
            out.push(ALPHABET[usize::from(((b0 & 0x03) << 4) | (b1 >> 4))] as char);
            out.push(ALPHABET[usize::from(((b1 & 0x0f) << 2) | (b2 >> 6))] as char);
            out.push(ALPHABET[usize::from(b2 & 0x3f)] as char);
        }
        match chunks.remainder() {
            [] => {}
            [b0] => {
                out.push(ALPHABET[usize::from(b0 >> 2)] as char);
                out.push(ALPHABET[usize::from((b0 & 0x03) << 4)] as char);
                if pad {
                    out.push_str("==");
                }
            }
            [b0, b1] => {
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
    fn exchange_device_token_posts_credentials_and_decodes_response() {
        let fake = Arc::new(FakeTransport {
            last_request: Mutex::new(None),
            response: ApiHttpResponse {
                status_code: 201,
                body: br#"{"device_id":"dev-1","device_name":"Studio Mac","platform":"macos-owner","device_token":"vcd_secret_123","login":"liam"}"#.to_vec(),
            },
        });
        let cfg = ApiSessionConfig {
            base_url: "https://vesper.tailnet.ts.net".to_string(),
            auth: None,
        };
        let res = poll_ready(api_auth_exchange_device_token(
            cfg,
            fake.clone(),
            "liam".to_string(),
            "correct horse".to_string(),
            "Studio Mac".to_string(),
            "macos-owner".to_string(),
            15.0,
        ))
        .expect("exchange succeeded");

        assert_eq!(
            res,
            ApiRemoteDeviceToken {
                device_id: "dev-1".to_string(),
                device_name: "Studio Mac".to_string(),
                platform: "macos-owner".to_string(),
                device_token: "vcd_secret_123".to_string(),
                login: "liam".to_string(),
            }
        );

        let captured = fake
            .last_request
            .lock()
            .unwrap()
            .clone()
            .expect("captured request");
        assert_eq!(captured.method, "POST");
        assert_eq!(
            captured.url,
            "https://vesper.tailnet.ts.net/api/v1/auth/device-token"
        );
        let sent_json: serde_json::Value =
            serde_json::from_slice(captured.body.as_deref().unwrap()).unwrap();
        assert_eq!(sent_json["login"], "liam");
        assert_eq!(sent_json["device_name"], "Studio Mac");
        assert_eq!(sent_json["platform"], "macos-owner");
    }

    #[test]
    fn remote_pairing_start_and_poll_send_poll_token_header() {
        let start_transport = Arc::new(FakeTransport {
            last_request: Mutex::new(None),
            response: ApiHttpResponse {
                status_code: 201,
                body: br#"{"session_id":"sess-42","poll_token":"pt-xyz","code":"code-42","verify_url":"https://vesper.example.com/auth/cli/code-42","expires_at":"2030-01-01T00:00:00Z"}"#.to_vec(),
            },
        });
        let cfg = ApiSessionConfig {
            base_url: "https://vesper.example.com".to_string(),
            auth: None,
        };
        let started = poll_ready(api_remote_pairing_start(
            cfg.clone(),
            start_transport.clone(),
            "Studio Mac".to_string(),
            "macos-owner".to_string(),
            10.0,
        ))
        .expect("start succeeded");
        assert_eq!(started.session_id, "sess-42");
        assert_eq!(started.poll_token, "pt-xyz");

        let poll_transport = Arc::new(FakeTransport {
            last_request: Mutex::new(None),
            response: ApiHttpResponse {
                status_code: 200,
                body: br#"{"status":"approved","device_id":"dev-99","device_name":"Studio Mac","device_token":"vcd_owner_99","host_name":"vesper-cloud"}"#.to_vec(),
            },
        });
        let polled = poll_ready(api_remote_pairing_poll(
            cfg.clone(),
            poll_transport.clone(),
            started.session_id,
            started.poll_token,
            10.0,
        ))
        .expect("poll succeeded");
        assert_eq!(polled.status, ApiRemotePairingStatus::Approved);
        assert_eq!(polled.device_token.as_deref(), Some("vcd_owner_99"));
        assert_eq!(polled.host_name.as_deref(), Some("vesper-cloud"));

        let captured = poll_transport
            .last_request
            .lock()
            .unwrap()
            .clone()
            .expect("captured poll request");
        assert_eq!(captured.method, "GET");
        assert_eq!(
            captured.url,
            "https://vesper.example.com/api/v1/cli-auth/poll/sess-42"
        );
        assert!(
            captured
                .headers
                .iter()
                .any(|h| h.name == "X-Vesper-Poll-Token" && h.value == "pt-xyz"),
            "expected X-Vesper-Poll-Token header in {:?}",
            captured.headers
        );

        // Reject unsafe session_id characters before hitting transport.
        for bad_id in ["", "   ", "a/b", "a?b=1", "a#frag", "a&b", ".."] {
            let err = poll_ready(api_remote_pairing_poll(
                cfg.clone(),
                poll_transport.clone(),
                bad_id.to_string(),
                "pt-xyz".to_string(),
                5.0,
            ))
            .expect_err("bad session_id must fail");
            assert!(
                matches!(err, ApiTransportError::InvalidPath { .. }),
                "unexpected error for {bad_id:?}: {err:?}"
            );
        }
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
