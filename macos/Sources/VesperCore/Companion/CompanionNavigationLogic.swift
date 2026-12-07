import Foundation
import VesperClient

/// Pure presentation logic for the iOS Companion top connection banner and More-tab status badge.
/// Healthy `.connected` sessions hide the top banner to reclaim vertical screen space on iPhone;
/// transport details remain visible in More › Mac Connection.
public enum CompanionConnectionBannerLogic: Sendable {
    public enum BannerState: Sendable, Equatable {
        case hidden
        case connecting(hostName: String)
        case unreachable(message: String)
    }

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
        switch ccCompConnectionBanner(phase: phase, unreachableMessage: message, hostName: hostName) {
        case .hidden:
            return .hidden
        case .connecting(let host):
            return .connecting(hostName: host)
        case .unreachable(let msg):
            return .unreachable(message: msg)
        }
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
            return (.connected, transport == .lan ? .lan : .tailscale, nil)
        case .unreachable(let msg):
            return (.unreachable, nil, msg)
        }
    }
}

/// Pure route mapping from validated `DeepLinks` navigation paths into iOS Companion destinations.
public enum CompanionRouteLogic: Sendable {
    public enum Destination: Sendable, Equatable {
        case inbox
        case voiceTriage
        case mission
        case chat(id: String)
        case knowledge(id: String)
        case run(id: String)
        case spaces
        case space(id: String)
        case calendar
        case maps
        case activityWork
    }

    public static func destination(forPath path: String) -> Destination? {
        guard let dest = ccCompRouteDestination(path: path) else { return nil }
        switch dest {
        case .inbox: return .inbox
        case .voiceTriage: return .voiceTriage
        case .mission: return .mission
        case .chat(let id): return .chat(id: id)
        case .knowledge(let id): return .knowledge(id: id)
        case .run(let id): return .run(id: id)
        case .spaces: return .spaces
        case .space(let id): return .space(id: id)
        case .calendar: return .calendar
        case .maps: return .maps
        case .activityWork: return .activityWork
        }
    }
}
