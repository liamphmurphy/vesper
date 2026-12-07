import Foundation
import VesperClient

/// Pure presentation logic for the iOS Companion top connection banner and More-tab status badge.
/// Healthy `.connected` sessions hide the top banner to reclaim vertical screen space on iPhone;
/// transport details remain visible in More › Mac Connection.
public enum CompanionConnectionBannerLogic: Sendable {
    public typealias BannerState = CcCompBannerState

    public enum StatusTone: Sendable, Equatable {
        case connectedLAN
        case connectedTailscale
        case connecting
        case offline
    }

    public struct ConnectionSummary: Sendable, Equatable {
        public let label: String
        public let tone: StatusTone

        public init(label: String, tone: StatusTone) {
            self.label = label
            self.tone = tone
        }
    }

    public static func banner(for state: CompanionConnectionState, hostName: String?) -> BannerState {
        let (phase, _, message) = rustState(state)
        return ccCompConnectionBanner(phase: phase, unreachableMessage: message, hostName: hostName)
    }

    public static func summary(for state: CompanionConnectionState, hostName: String?) -> ConnectionSummary {
        let (phase, transport, _) = rustState(state)
        let res = ccCompConnectionSummary(phase: phase, transport: transport, hostName: hostName)
        let tone: StatusTone = switch res.tone {
        case .connectedLan: .connectedLAN
        case .connectedTailscale: .connectedTailscale
        case .connecting: .connecting
        case .offline: .offline
        }
        return ConnectionSummary(label: res.label, tone: tone)
    }

    private static func rustState(_ state: CompanionConnectionState) -> (CcCompConnectionPhase, CcCompTransportKind?, String?) {
        switch state {
        case .unpaired:
            return (.unpaired, nil, nil)
        case .connecting:
            return (.connecting, nil, nil)
        case .connected(let transport, _):
            return (.connected, transport, nil)
        case .unreachable(let msg):
            return (.unreachable, nil, msg)
        }
    }
}

/// Pure route mapping from validated `DeepLinks` navigation paths into iOS Companion destinations.
public enum CompanionRouteLogic: Sendable {
    public typealias Destination = CcCompRouteDestination

    public static func destination(forPath path: String) -> Destination? {
        ccCompRouteDestination(path: path)
    }
}
