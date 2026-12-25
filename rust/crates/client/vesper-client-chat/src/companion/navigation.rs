//! Connection banner presentation and deep-link route mapping for the iOS Companion
//! (`CompanionNavigationLogic.swift`).

use super::connection::CcCompConnectionPhase;
use super::models::{CcCompTransportKind, cc_comp_transport_display_name};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompBannerState {
    Hidden,
    Connecting { host_name: String },
    Unreachable { message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompStatusTone {
    ConnectedLan,
    ConnectedTailscale,
    ConnectedServer,
    Connecting,
    Offline,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompConnectionSummary {
    pub label: String,
    pub tone: CcCompStatusTone,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompRouteDestination {
    Inbox,
    VoiceTriage,
    Mission,
    Chat { id: String },
    Knowledge { id: String },
    Run { id: String },
    Spaces,
    Space { id: String },
    ActivityWork,
}

fn normalized_host(host_name: Option<&str>) -> String {
    let trimmed = host_name.unwrap_or("").trim();
    if trimmed.is_empty() {
        "Vesper".to_string()
    } else {
        trimmed.to_string()
    }
}

#[uniffi::export]
pub fn cc_comp_connection_banner(
    phase: CcCompConnectionPhase,
    unreachable_message: Option<String>,
    host_name: Option<String>,
) -> CcCompBannerState {
    match phase {
        CcCompConnectionPhase::Unpaired | CcCompConnectionPhase::Connected => {
            CcCompBannerState::Hidden
        }
        CcCompConnectionPhase::Connecting => CcCompBannerState::Connecting {
            host_name: normalized_host(host_name.as_deref()),
        },
        CcCompConnectionPhase::Unreachable => CcCompBannerState::Unreachable {
            message: unreachable_message.unwrap_or_default(),
        },
    }
}

#[uniffi::export]
pub fn cc_comp_connection_summary(
    phase: CcCompConnectionPhase,
    transport: Option<CcCompTransportKind>,
    host_name: Option<String>,
) -> CcCompConnectionSummary {
    let host = normalized_host(host_name.as_deref());
    match phase {
        CcCompConnectionPhase::Unpaired => CcCompConnectionSummary {
            label: "Not paired".to_string(),
            tone: CcCompStatusTone::Offline,
        },
        CcCompConnectionPhase::Connecting => CcCompConnectionSummary {
            label: "Connecting\u{2026}".to_string(),
            tone: CcCompStatusTone::Connecting,
        },
        CcCompConnectionPhase::Connected => {
            let kind = transport.unwrap_or(CcCompTransportKind::Lan);
            let tone = match kind {
                CcCompTransportKind::Lan => CcCompStatusTone::ConnectedLan,
                CcCompTransportKind::Tailscale => CcCompStatusTone::ConnectedTailscale,
                CcCompTransportKind::Server => CcCompStatusTone::ConnectedServer,
            };
            CcCompConnectionSummary {
                label: format!("{host} \u{00B7} {}", cc_comp_transport_display_name(kind)),
                tone,
            }
        }
        CcCompConnectionPhase::Unreachable => CcCompConnectionSummary {
            label: "Offline".to_string(),
            tone: CcCompStatusTone::Offline,
        },
    }
}

#[uniffi::export]
pub fn cc_comp_route_destination(path: String) -> Option<CcCompRouteDestination> {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match (parts.first().copied(), parts.len()) {
        (Some("inbox"), 1) => Some(CcCompRouteDestination::Inbox),
        (Some("voice-triage"), 1) => Some(CcCompRouteDestination::VoiceTriage),
        (Some("mission"), 1) => Some(CcCompRouteDestination::Mission),
        (Some("chat"), 2) => Some(CcCompRouteDestination::Chat {
            id: parts[1].to_string(),
        }),
        (Some("knowledge"), 2) => Some(CcCompRouteDestination::Knowledge {
            id: parts[1].to_string(),
        }),
        (Some("runs"), 2) => Some(CcCompRouteDestination::Run {
            id: parts[1].to_string(),
        }),
        (Some("spaces"), 1) => Some(CcCompRouteDestination::Spaces),
        (Some("spaces"), 2) => Some(CcCompRouteDestination::Space {
            id: parts[1].to_string(),
        }),
        (Some("tickets"), 2) | (Some("epics"), 2) => Some(CcCompRouteDestination::ActivityWork),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banner_hides_when_unpaired_or_connected_and_shows_connecting_or_unreachable() {
        assert_eq!(
            cc_comp_connection_banner(
                CcCompConnectionPhase::Unpaired,
                None,
                Some("Liam's Mac".to_string())
            ),
            CcCompBannerState::Hidden
        );
        assert_eq!(
            cc_comp_connection_banner(
                CcCompConnectionPhase::Connected,
                None,
                Some("Liam's Mac".to_string())
            ),
            CcCompBannerState::Hidden
        );
        assert_eq!(
            cc_comp_connection_banner(
                CcCompConnectionPhase::Connecting,
                None,
                Some("Liam's Mac".to_string())
            ),
            CcCompBannerState::Connecting {
                host_name: "Liam's Mac".to_string()
            }
        );
        assert_eq!(
            cc_comp_connection_banner(
                CcCompConnectionPhase::Connecting,
                None,
                Some("   ".to_string())
            ),
            CcCompBannerState::Connecting {
                host_name: "Vesper".to_string()
            }
        );
        assert_eq!(
            cc_comp_connection_banner(
                CcCompConnectionPhase::Unreachable,
                Some("Mac is asleep".to_string()),
                Some("Liam's Mac".to_string())
            ),
            CcCompBannerState::Unreachable {
                message: "Mac is asleep".to_string()
            }
        );
    }

    #[test]
    fn summary_reflects_transport_and_host() {
        let lan = cc_comp_connection_summary(
            CcCompConnectionPhase::Connected,
            Some(CcCompTransportKind::Lan),
            Some("Studio".to_string()),
        );
        assert_eq!(lan.label, "Studio · Local Wi-Fi");
        assert_eq!(lan.tone, CcCompStatusTone::ConnectedLan);

        let ts = cc_comp_connection_summary(
            CcCompConnectionPhase::Connected,
            Some(CcCompTransportKind::Tailscale),
            Some("Studio".to_string()),
        );
        assert_eq!(ts.label, "Studio · Tailscale");
        assert_eq!(ts.tone, CcCompStatusTone::ConnectedTailscale);

        let server = cc_comp_connection_summary(
            CcCompConnectionPhase::Connected,
            Some(CcCompTransportKind::Server),
            Some("vesper.tailnet.ts.net".to_string()),
        );
        assert_eq!(server.label, "vesper.tailnet.ts.net · Server");
        assert_eq!(server.tone, CcCompStatusTone::ConnectedServer);

        let offline = cc_comp_connection_summary(
            CcCompConnectionPhase::Unreachable,
            None,
            Some("Studio".to_string()),
        );
        assert_eq!(offline.label, "Offline");
        assert_eq!(offline.tone, CcCompStatusTone::Offline);
    }

    #[test]
    fn routes_all_supported_paths_and_rejects_unknown() {
        let id = "0f9a3c1e-2b4d-4e6f-8a1b-3c5d7e9f1a2b";
        assert_eq!(
            cc_comp_route_destination("/spaces".to_string()),
            Some(CcCompRouteDestination::Spaces)
        );
        assert_eq!(
            cc_comp_route_destination(format!("/spaces/{id}")),
            Some(CcCompRouteDestination::Space { id: id.to_string() })
        );
        assert_eq!(cc_comp_route_destination("/calendar".to_string()), None);
        assert_eq!(cc_comp_route_destination("/maps".to_string()), None);
        assert_eq!(
            cc_comp_route_destination("/inbox".to_string()),
            Some(CcCompRouteDestination::Inbox)
        );
        assert_eq!(
            cc_comp_route_destination("/voice-triage".to_string()),
            Some(CcCompRouteDestination::VoiceTriage)
        );
        assert_eq!(
            cc_comp_route_destination("/mission".to_string()),
            Some(CcCompRouteDestination::Mission)
        );
        assert_eq!(
            cc_comp_route_destination(format!("/chat/{id}")),
            Some(CcCompRouteDestination::Chat { id: id.to_string() })
        );
        assert_eq!(
            cc_comp_route_destination(format!("/knowledge/{id}")),
            Some(CcCompRouteDestination::Knowledge { id: id.to_string() })
        );
        assert_eq!(
            cc_comp_route_destination(format!("/runs/{id}")),
            Some(CcCompRouteDestination::Run { id: id.to_string() })
        );
        assert_eq!(
            cc_comp_route_destination("/tickets/PAY-42".to_string()),
            Some(CcCompRouteDestination::ActivityWork)
        );
        assert_eq!(
            cc_comp_route_destination(format!("/epics/{id}")),
            Some(CcCompRouteDestination::ActivityWork)
        );
        assert_eq!(cc_comp_route_destination("/settings".to_string()), None);
        assert_eq!(
            cc_comp_route_destination(format!("/spaces/{id}/extra")),
            None
        );
    }
}
