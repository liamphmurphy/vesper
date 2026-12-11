//! Companion connection manager and direct client policies, request builders, and messages
//! (`CompanionConnectionManager.swift` and `CompanionDirectClient.swift`).

use serde::Serialize;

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
        "Couldn't reach {host_name} on local Wi-Fi or Tailscale. Make sure Vesper is open on your Mac and both devices are on the same network or Tailscale."
    )
}

#[uniffi::export]
pub fn cc_comp_reconnect_unreachable_message(host_name: String) -> String {
    format!("{host_name} appears to be asleep or unreachable on Wi-Fi and Tailscale.")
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
        "This iPhone isn't paired with a Mac yet. Open Vesper and scan the pairing code first."
            .to_string()
    } else {
        let host = host_name.unwrap_or_else(|| "Mac".to_string());
        format!(
            "Couldn't reach {host} on Wi-Fi or Tailscale. Make sure Vesper is open on your Mac."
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
        assert!(cc_comp_direct_error_message(true, None).contains("isn't paired"));
        assert_eq!(
            cc_comp_direct_error_message(false, Some("Studio".to_string())),
            "Couldn't reach Studio on Wi-Fi or Tailscale. Make sure Vesper is open on your Mac."
        );
    }
}
