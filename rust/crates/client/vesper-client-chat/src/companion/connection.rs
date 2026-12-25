//! Companion connection manager and direct client policies, request builders, and messages
//! (`CompanionConnectionManager.swift` and `CompanionDirectClient.swift`).

use serde::{Deserialize, Serialize};

use super::models::CcCompPairingError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompConnectionPhase {
    Unpaired,
    Connecting,
    Connected,
    Unreachable,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompPairRequest {
    pub path: String,
    pub method: String,
    pub content_type: String,
    pub accept: String,
    pub body_json: String,
    pub timeout_secs: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct CcCompSessionTimeouts {
    pub api_request_secs: i64,
    pub api_resource_secs: i64,
    pub sse_request_secs: i64,
    pub sse_resource_secs: i64,
    pub sse_reconnect_delay_secs: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompForegroundProbeDecision {
    NoAction,
    Reconnect,
    FlushOfflineQueue,
}

#[derive(Serialize)]
struct PairRequestBody<'a> {
    code: &'a str,
    device_name: &'a str,
    platform: &'a str,
}

#[uniffi::export]
pub fn cc_comp_connection_session_timeouts() -> CcCompSessionTimeouts {
    CcCompSessionTimeouts {
        api_request_secs: 20,
        api_resource_secs: 120,
        sse_request_secs: 3600,
        sse_resource_secs: 24 * 3600,
        sse_reconnect_delay_secs: 5,
    }
}

#[uniffi::export]
pub fn cc_comp_initial_connection_phase(has_host: bool, has_token: bool) -> CcCompConnectionPhase {
    if has_host && has_token {
        CcCompConnectionPhase::Connecting
    } else {
        CcCompConnectionPhase::Unpaired
    }
}

#[uniffi::export]
pub fn cc_comp_pair_unreachable_message(host_name: String) -> String {
    format!(
        "Couldn't reach {host_name}. Make sure Vesper is running there and this iPhone can reach it, on the same Wi-Fi or over Tailscale."
    )
}

#[uniffi::export]
pub fn cc_comp_reconnect_unreachable_message(host_name: String) -> String {
    format!("{host_name} isn't reachable right now. Check this iPhone's network or Tailscale.")
}

#[uniffi::export]
pub fn cc_comp_build_pair_request(code: String, device_name: String) -> CcCompPairRequest {
    let body = PairRequestBody {
        code: &code,
        device_name: &device_name,
        platform: "ios",
    };
    let body_json = serde_json::to_string(&body).unwrap_or_else(|_| "{}".to_string());
    CcCompPairRequest {
        path: "/api/v1/companion/pair".to_string(),
        method: "POST".to_string(),
        content_type: "application/json".to_string(),
        accept: "application/json".to_string(),
        body_json,
        timeout_secs: 15,
    }
}

/// Starts the browser-approved sign-in a phone uses to reach a server by URL
/// (the same `cli-auth` flow the CLI uses, with the phone's platform so the
/// server mints a companion-scoped token).
#[uniffi::export]
pub fn cc_comp_build_sign_in_start_request(device_name: String) -> CcCompPairRequest {
    #[derive(Serialize)]
    struct Body<'a> {
        device_name: &'a str,
        platform: &'a str,
    }
    let body_json = serde_json::to_string(&Body {
        device_name: &device_name,
        platform: "ios",
    })
    .unwrap_or_else(|_| "{}".to_string());
    CcCompPairRequest {
        path: "/api/v1/cli-auth/start".to_string(),
        method: "POST".to_string(),
        content_type: "application/json".to_string(),
        accept: "application/json".to_string(),
        body_json,
        timeout_secs: 15,
    }
}

/// A started sign-in: open `verify_url` for the person, then poll.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompSignInStart {
    pub poll_path: String,
    pub poll_token: String,
    pub poll_token_header: String,
    pub verify_url: String,
    pub poll_interval_secs: i64,
    pub timeout_secs: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompSignInPoll {
    Pending,
    Approved {
        device_id: String,
        device_name: String,
        device_token: String,
        host_name: String,
    },
    Denied,
    Expired,
}

/// The scheme the server's approval page navigates to so the app's in-app
/// browser sheet closes (`vesper://companion/signed-in`).
#[uniffi::export]
pub fn cc_comp_sign_in_callback_scheme() -> String {
    "vesper".to_string()
}

/// Parses `POST /api/v1/cli-auth/start`. The approval link is rebuilt on the
/// URL the phone already connects to: the server builds it from request
/// headers, which a proxy may report as plain http or an internal host.
#[uniffi::export]
pub fn cc_comp_parse_sign_in_start(
    server_url: String,
    body_json: String,
) -> Result<CcCompSignInStart, CcCompPairingError> {
    #[derive(Deserialize)]
    struct Wire {
        session_id: String,
        poll_token: String,
        verify_url: String,
    }
    let wire: Wire =
        serde_json::from_str(&body_json).map_err(|_| CcCompPairingError::MissingData)?;
    if wire.session_id.is_empty() || wire.poll_token.is_empty() {
        return Err(CcCompPairingError::MissingData);
    }
    let base = url::Url::parse(&server_url).map_err(|_| CcCompPairingError::InvalidServerUrl)?;
    let verify = url::Url::parse(&wire.verify_url)
        .or_else(|_| base.join(&wire.verify_url))
        .map_err(|_| CcCompPairingError::MissingData)?;
    let mut rebuilt = base
        .join(verify.path())
        .map_err(|_| CcCompPairingError::MissingData)?;
    rebuilt.set_query(verify.query());
    let session: String =
        url::form_urlencoded::byte_serialize(wire.session_id.as_bytes()).collect();
    Ok(CcCompSignInStart {
        poll_path: format!("/api/v1/cli-auth/poll/{session}"),
        poll_token: wire.poll_token,
        poll_token_header: "X-Vesper-Poll-Token".to_string(),
        verify_url: rebuilt.to_string(),
        poll_interval_secs: 2,
        // The server forgets a pending sign-in after five minutes.
        timeout_secs: 5 * 60,
    })
}

/// Parses `GET /api/v1/cli-auth/poll/{id}`. An approval without a token is
/// treated as expired: the token is delivered once, so it can't be refetched.
#[uniffi::export]
pub fn cc_comp_parse_sign_in_poll(
    body_json: String,
) -> Result<CcCompSignInPoll, CcCompPairingError> {
    #[derive(Deserialize)]
    struct Wire {
        status: String,
        #[serde(default)]
        device_id: Option<String>,
        #[serde(default)]
        device_name: Option<String>,
        #[serde(default)]
        device_token: Option<String>,
        #[serde(default)]
        host_name: Option<String>,
    }
    let wire: Wire =
        serde_json::from_str(&body_json).map_err(|_| CcCompPairingError::MissingData)?;
    Ok(match wire.status.as_str() {
        "pending" => CcCompSignInPoll::Pending,
        "denied" => CcCompSignInPoll::Denied,
        "approved" => match (wire.device_id, wire.device_token) {
            (Some(device_id), Some(device_token))
                if !device_id.is_empty() && !device_token.is_empty() =>
            {
                CcCompSignInPoll::Approved {
                    device_id,
                    device_name: wire.device_name.unwrap_or_default(),
                    device_token,
                    host_name: wire.host_name.unwrap_or_default(),
                }
            }
            _ => CcCompSignInPoll::Expired,
        },
        _ => CcCompSignInPoll::Expired,
    })
}

/// Why a sign-in ended without a token: the person denied it, or it ran out
/// of time (the server's five minutes, or the one-time token was missed).
#[uniffi::export]
pub fn cc_comp_sign_in_end_message(denied: bool) -> String {
    if denied {
        "Sign-in was denied in the browser.".to_string()
    } else {
        "The sign-in request expired. Try again.".to_string()
    }
}

#[uniffi::export]
pub fn cc_comp_resolve_paired_host_name(
    response_host_name: String,
    payload_name: String,
) -> String {
    if response_host_name.is_empty() {
        payload_name
    } else {
        response_host_name
    }
}

#[uniffi::export]
pub fn cc_comp_should_schedule_disconnect_failover(
    is_connected: bool,
    has_paired_host: bool,
    is_reconnecting: bool,
    has_failover_task: bool,
) -> bool {
    is_connected && has_paired_host && !is_reconnecting && !has_failover_task
}

#[uniffi::export]
pub fn cc_comp_foreground_probe_decision(
    healthy: bool,
    pending_offline_count: i64,
    is_flushing: bool,
) -> CcCompForegroundProbeDecision {
    if !healthy {
        CcCompForegroundProbeDecision::Reconnect
    } else if pending_offline_count > 0 && !is_flushing {
        CcCompForegroundProbeDecision::FlushOfflineQueue
    } else {
        CcCompForegroundProbeDecision::NoAction
    }
}

#[uniffi::export]
pub fn cc_comp_offline_sync_invalidation_prefixes() -> Vec<Vec<String>> {
    vec![
        vec!["calendar".to_string()],
        vec!["chats".to_string()],
        vec!["knowledge".to_string()],
        vec!["inbox".to_string()],
        vec!["home".to_string()],
    ]
}

#[uniffi::export]
pub fn cc_comp_direct_error_message(not_paired: bool, host_name: Option<String>) -> String {
    if not_paired {
        "This iPhone isn't connected to a Vesper server yet. Open Vesper and sign in first."
            .to_string()
    } else {
        let host = host_name.unwrap_or_else(|| "your Vesper server".to_string());
        format!(
            "Couldn't reach {host}. Make sure Vesper is running there and this iPhone can reach it."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_phase_requires_both_host_and_token() {
        assert_eq!(
            cc_comp_initial_connection_phase(true, true),
            CcCompConnectionPhase::Connecting
        );
        assert_eq!(
            cc_comp_initial_connection_phase(true, false),
            CcCompConnectionPhase::Unpaired
        );
        assert_eq!(
            cc_comp_initial_connection_phase(false, true),
            CcCompConnectionPhase::Unpaired
        );
    }

    #[test]
    fn pair_request_serializes_ios_platform() {
        let req = cc_comp_build_pair_request("vcp_123".to_string(), "Liam's iPhone".to_string());
        assert_eq!(req.path, "/api/v1/companion/pair");
        assert_eq!(req.method, "POST");
        assert_eq!(req.timeout_secs, 15);
        let parsed: serde_json::Value = serde_json::from_str(&req.body_json).unwrap();
        assert_eq!(parsed["code"], "vcp_123");
        assert_eq!(parsed["device_name"], "Liam's iPhone");
        assert_eq!(parsed["platform"], "ios");
    }

    #[test]
    fn failover_and_foreground_probe_policies() {
        assert!(cc_comp_should_schedule_disconnect_failover(
            true, true, false, false
        ));
        assert!(!cc_comp_should_schedule_disconnect_failover(
            false, true, false, false
        ));
        assert!(!cc_comp_should_schedule_disconnect_failover(
            true, true, true, false
        ));
        assert!(!cc_comp_should_schedule_disconnect_failover(
            true, true, false, true
        ));

        assert_eq!(
            cc_comp_foreground_probe_decision(false, 5, false),
            CcCompForegroundProbeDecision::Reconnect
        );
        assert_eq!(
            cc_comp_foreground_probe_decision(true, 2, false),
            CcCompForegroundProbeDecision::FlushOfflineQueue
        );
        assert_eq!(
            cc_comp_foreground_probe_decision(true, 2, true),
            CcCompForegroundProbeDecision::NoAction
        );
        assert_eq!(
            cc_comp_foreground_probe_decision(true, 0, false),
            CcCompForegroundProbeDecision::NoAction
        );
    }

    #[test]
    fn direct_client_error_messages() {
        assert!(cc_comp_direct_error_message(true, None).contains("isn't connected"));
        assert_eq!(
            cc_comp_direct_error_message(false, Some("Studio".to_string())),
            "Couldn't reach Studio. Make sure Vesper is running there and this iPhone can reach it."
        );
        // Nothing the phone says assumes the server is a Mac.
        for msg in [
            cc_comp_direct_error_message(true, None),
            cc_comp_direct_error_message(false, None),
            cc_comp_pair_unreachable_message("vesper.tailnet.ts.net".to_string()),
            cc_comp_reconnect_unreachable_message("vesper.tailnet.ts.net".to_string()),
        ] {
            assert!(!msg.contains("Mac"), "{msg}");
        }
    }

    #[test]
    fn sign_in_start_request_asks_for_a_phone_token() {
        let req = cc_comp_build_sign_in_start_request("Liam's iPhone".to_string());
        assert_eq!(req.path, "/api/v1/cli-auth/start");
        assert_eq!(req.method, "POST");
        let body: serde_json::Value = serde_json::from_str(&req.body_json).unwrap();
        assert_eq!(body["platform"], "ios");
        assert_eq!(body["device_name"], "Liam's iPhone");
    }

    #[test]
    fn sign_in_start_rebuilds_the_approval_link_on_the_server_url() {
        // Behind an ingress the server may see plain http and an internal host.
        let body = r#"{"session_id":"s/1","poll_token":"pt","code":"c1","verify_url":"http://vesper-cp:8000/auth/cli/c1","expires_at":"2026-12-24T00:00:00Z"}"#;
        let start = cc_comp_parse_sign_in_start(
            "https://vesper.tailnet.ts.net".to_string(),
            body.to_string(),
        )
        .unwrap();
        assert_eq!(
            start.verify_url,
            "https://vesper.tailnet.ts.net/auth/cli/c1"
        );
        assert_eq!(start.poll_path, "/api/v1/cli-auth/poll/s%2F1");
        assert_eq!(start.poll_token, "pt");
        assert_eq!(start.poll_token_header, "X-Vesper-Poll-Token");
        assert_eq!(start.timeout_secs, 300);

        assert_eq!(
            cc_comp_parse_sign_in_start("https://v.example".to_string(), "{}".to_string()),
            Err(CcCompPairingError::MissingData)
        );
    }

    #[test]
    fn sign_in_poll_maps_each_status() {
        assert_eq!(
            cc_comp_parse_sign_in_poll(r#"{"status":"pending"}"#.to_string()),
            Ok(CcCompSignInPoll::Pending)
        );
        assert_eq!(
            cc_comp_parse_sign_in_poll(r#"{"status":"denied"}"#.to_string()),
            Ok(CcCompSignInPoll::Denied)
        );
        assert_eq!(
            cc_comp_parse_sign_in_poll(r#"{"status":"expired"}"#.to_string()),
            Ok(CcCompSignInPoll::Expired)
        );
        assert_eq!(
            cc_comp_parse_sign_in_poll(
                r#"{"status":"approved","device_id":"d1","device_name":"Liam's iPhone","device_token":"vcd_x","host_name":"vesper.tailnet.ts.net"}"#.to_string()
            ),
            Ok(CcCompSignInPoll::Approved {
                device_id: "d1".to_string(),
                device_name: "Liam's iPhone".to_string(),
                device_token: "vcd_x".to_string(),
                host_name: "vesper.tailnet.ts.net".to_string(),
            })
        );
        // Approved without the one-time token can't be recovered.
        assert_eq!(
            cc_comp_parse_sign_in_poll(r#"{"status":"approved","device_id":"d1"}"#.to_string()),
            Ok(CcCompSignInPoll::Expired)
        );
        assert_eq!(
            cc_comp_parse_sign_in_poll("not json".to_string()),
            Err(CcCompPairingError::MissingData)
        );
    }
}
