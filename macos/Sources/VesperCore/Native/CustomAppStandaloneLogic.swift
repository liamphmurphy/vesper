import Foundation
import VesperClient

/// Pure logic for standalone Custom App macOS windows and their Permissions popover.
/// Backed by Rust core (`shell/workspace/custom_app_standalone.rs`).
public enum CustomAppStandaloneLogic {
    public static let defaultWindowWidth: Double = 960
    public static let defaultWindowHeight: Double = 700
    public static let minWindowWidth: Double = 480
    public static let minWindowHeight: Double = 360

    public static func standalonePath(slug: String) -> String {
        shWsCustomAppStandalonePath(slug: slug)
    }

    public static func workbenchPath(slug: String) -> String {
        shWsCustomAppWorkbenchPath(slug: slug)
    }

    public static func frameAutosaveName(slug: String) -> String {
        shWsCustomAppFrameAutosaveName(slug: slug)
    }

    /// True when a navigation inside a standalone Custom App window belongs to this app itself.
    /// Any other Vesper route redirects to the main Vesper workbench window.
    public static func shouldStayInStandaloneWindow(url: URL, baseURL: URL, slug: String) -> Bool {
        guard BridgeOrigin.matches(url: url, base: baseURL) else { return false }
        return CustomAppOSPolicy.urlMatchesSlug(url, slug: slug)
    }

    public enum CapabilityGroup: String, Sendable, Equatable, CaseIterable {
        case os
        case bridge
        case external

        public var title: String {
            switch self {
            case .os: "macOS Capabilities"
            case .bridge: "App & Vesper Bridge"
            case .external: "MCP, Secrets & Nix"
            }
        }
    }

    public struct CapabilityEntry: Sendable, Equatable, Identifiable {
        public var id: String { key }
        public let key: String
        public let label: String
        public let hint: String
        public let group: CapabilityGroup
        public let mode: API.CustomAppCapabilityMode
        public let requested: API.CustomAppCapabilityMode?

        public init(
            key: String,
            label: String,
            hint: String,
            group: CapabilityGroup,
            mode: API.CustomAppCapabilityMode,
            requested: API.CustomAppCapabilityMode? = nil
        ) {
            self.key = key
            self.label = label
            self.hint = hint
            self.group = group
            self.mode = mode
            self.requested = requested
        }

        /// True when the manifest requested this capability (non-denied) and it has not been allowed yet.
        public var isPendingRequest: Bool {
            shWsCustomAppIsPendingRequest(mode: mode.rawValue, requested: requested?.rawValue)
        }
    }

    public struct MountEntry: Sendable, Equatable, Identifiable {
        public var id: String { name }
        public let name: String
        public let hostPath: String?
        public let description: String?

        public var isConfigured: Bool {
            guard let hostPath else { return false }
            return !hostPath.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }

        public init(name: String, hostPath: String?, description: String?) {
            self.name = name
            self.hostPath = hostPath
            self.description = description
        }
    }

    public struct PermissionsSnapshot: Sendable, Equatable {
        public let osCapabilities: [CapabilityEntry]
        public let bridgeCapabilities: [CapabilityEntry]
        public let externalCapabilities: [CapabilityEntry]
        public let mounts: [MountEntry]

        public var allCapabilities: [CapabilityEntry] {
            osCapabilities + bridgeCapabilities + externalCapabilities
        }

        public var allowedCount: Int {
            allCapabilities.filter { $0.mode == .allowed }.count
        }

        public var askCount: Int {
            allCapabilities.filter { $0.mode == .requiresApproval }.count
        }

        public var pendingRequestCount: Int {
            let pendingCaps = allCapabilities.filter(\.isPendingRequest).count
            let pendingMounts = mounts.filter { !$0.isConfigured }.count
            return pendingCaps + pendingMounts
        }
    }

    public static func buildPermissions(from app: API.CustomAppDetail) -> PermissionsSnapshot {
        let osSpecs = CustomAppOSCapability.allCases.map {
            ShWsCustomAppCapabilitySpec(key: $0.rawValue, label: $0.label, hint: $0.hint)
        }
        let granted = app.capabilities.mapValues(\.rawValue)
        let requested = (app.manifest.requestedCapabilities ?? [:]).mapValues(\.rawValue)
        let reqMounts = (app.manifest.requestedMounts ?? []).map {
            ShWsCustomAppMountRequest(name: $0.name, description: $0.description)
        }
        let res = shWsCustomAppBuildPermissions(
            osSpecs: osSpecs,
            granted: granted,
            requested: requested,
            requestedMounts: reqMounts,
            configuredMounts: app.mounts ?? [:]
        )

        func mapEntry(_ e: ShWsCustomAppCapabilityEntry) -> CapabilityEntry {
            CapabilityEntry(
                key: e.key,
                label: e.label,
                hint: e.hint,
                group: CapabilityGroup(rawValue: e.group) ?? .external,
                mode: API.CustomAppCapabilityMode(rawValue: e.mode),
                requested: e.requested.map(API.CustomAppCapabilityMode.init(rawValue:))
            )
        }

        return PermissionsSnapshot(
            osCapabilities: res.osCapabilities.map(mapEntry),
            bridgeCapabilities: res.bridgeCapabilities.map(mapEntry),
            externalCapabilities: res.externalCapabilities.map(mapEntry),
            mounts: res.mounts.map { MountEntry(name: $0.name, hostPath: $0.hostPath, description: $0.description) }
        )
    }

    public struct VMStatus: Decodable, Sendable, Equatable {
        public let available: Bool
        public let state: String
        public let activeCalls: Int
        public let mountCount: Int
        public let allowPublic: Bool

        enum CodingKeys: String, CodingKey {
            case available
            case state
            case activeCalls = "active_calls"
            case mountCount = "mount_count"
            case allowPublic = "allow_public"
        }

        public init(available: Bool, state: String, activeCalls: Int = 0, mountCount: Int = 0, allowPublic: Bool = false) {
            self.available = available
            self.state = state
            self.activeCalls = activeCalls
            self.mountCount = mountCount
            self.allowPublic = allowPublic
        }

        public var stateLabel: String {
            shWsCustomAppVmStateLabel(state: state)
        }
    }

    public static func getVMStatusRequest(slug: String) -> APIRequest<VMStatus> {
        APIRequest(
            method: "GET",
            template: "/custom-apps/{slug}/vm",
            path: shWsCustomAppVmEndpointPath(slug: slug, suffix: ""),
            decode: .json
        )
    }

    public static func stopVMRequest(slug: String) -> APIRequest<VMStatus> {
        APIRequest(
            method: "POST",
            template: "/custom-apps/{slug}/vm/stop",
            path: shWsCustomAppVmEndpointPath(slug: slug, suffix: "stop"),
            decode: .json
        )
    }

    public static func restartVMRequest(slug: String) -> APIRequest<VMStatus> {
        APIRequest(
            method: "POST",
            template: "/custom-apps/{slug}/vm/restart",
            path: shWsCustomAppVmEndpointPath(slug: slug, suffix: "restart"),
            decode: .json
        )
    }

    public static func notifyWindowClosedRequest(slug: String) -> APIRequest<APIEmpty> {
        APIRequest(
            method: "POST",
            template: "/custom-apps/{slug}/vm/window-closed",
            path: shWsCustomAppVmEndpointPath(slug: slug, suffix: "window-closed"),
            decode: .empty
        )
    }

    public static func updatedCapabilities(
        _ current: API.CustomAppCapabilities,
        key: String,
        mode: API.CustomAppCapabilityMode
    ) -> API.CustomAppCapabilities {
        var next = current
        next[key] = mode
        return next
    }
}
