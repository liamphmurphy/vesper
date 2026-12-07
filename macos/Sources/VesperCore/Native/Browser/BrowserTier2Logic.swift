import Foundation
import VesperClient

// MARK: - Profile Management Logic

public enum BrowserProfileLogic {
    public static let presetIcons: [String] = [
        "person.crop.circle",
        "briefcase.fill",
        "hammer.fill",
        "sparkles",
        "book.closed.fill",
        "gamecontroller.fill",
        "globe.americas.fill",
        "terminal.fill",
    ]

    public static func makeProfile(
        name: String,
        icon: String = "briefcase.fill",
        color: BrowserProfileColor = .purple,
        existing: [BrowserProfile]
    ) -> BrowserProfile {
        let resolved = brTier2ProfileDefaults(name: name, icon: icon, existingCount: Int64(existing.count))
        let usedStores = Set(existing.map(\.dataStoreID)).union([BrowserProfile.defaultDataStoreID])
        var storeID = UUID()
        while usedStores.contains(storeID) {
            storeID = UUID()
        }
        return BrowserProfile(
            name: resolved.name,
            icon: resolved.icon,
            color: color,
            dataStoreID: storeID
        )
    }

    public static func canDeleteProfile(id: UUID, in profiles: [BrowserProfile]) -> Bool {
        brTier2CanDeleteProfile(id: id.uuidString, profileIds: profiles.map { $0.id.uuidString })
    }
}

// MARK: - Tab Group, Reordering & Split View Logic

public struct BrowserSplitState: Sendable, Equatable {
    public var primaryTabId: UUID?
    public var secondaryTabId: UUID?
    public var ratio: Double

    public init(primaryTabId: UUID?, secondaryTabId: UUID?, ratio: Double = 0.5) {
        self.primaryTabId = primaryTabId
        self.secondaryTabId = secondaryTabId
        self.ratio = ratio.isFinite ? brTier2ClampSplitRatio(ratio: ratio) : 0.5
    }

    public var isSplit: Bool {
        primaryTabId != nil && secondaryTabId != nil && primaryTabId != secondaryTabId
    }

    fileprivate var wire: BrSplitStateWire {
        BrSplitStateWire(
            primaryTabId: primaryTabId?.uuidString,
            secondaryTabId: secondaryTabId?.uuidString,
            ratio: ratio
        )
    }

    fileprivate init(wire: BrSplitStateWire) {
        self.init(
            primaryTabId: wire.primaryTabId.flatMap(UUID.init(uuidString:)),
            secondaryTabId: wire.secondaryTabId.flatMap(UUID.init(uuidString:)),
            ratio: wire.ratio
        )
    }
}

public enum BrowserTabGroupLogic {
    public static func move<T: Identifiable>(_ sourceID: T.ID, before targetID: T.ID, in items: [T]) -> [T] {
        let indices = brTier2MoveIndices(
            ids: items.map { String(describing: $0.id) },
            sourceId: String(describing: sourceID),
            targetId: String(describing: targetID)
        )
        return indices.compactMap { idx in
            let i = Int(idx)
            return i >= 0 && i < items.count ? items[i] : nil
        }
    }

    public static func displayOrder<T>(
        tabs: [T],
        groups: [BrowserTabGroup],
        isPinned: (T) -> Bool,
        groupId: (T) -> UUID?
    ) -> [T] {
        let indices = brTier2TabGroupDisplayOrder(
            tabs: tabs.map { BrTabOrderItem(isPinned: isPinned($0), groupId: groupId($0)?.uuidString) },
            groupIds: groups.map { $0.id.uuidString }
        )
        return indices.compactMap { idx in
            let i = Int(idx)
            return i >= 0 && i < tabs.count ? tabs[i] : nil
        }
    }

    public static func reconcileSplitAfterClose(
        closedTabId: UUID,
        state: BrowserSplitState,
        remainingTabIds: [UUID]
    ) -> BrowserSplitState {
        BrowserSplitState(wire: brTier2ReconcileSplitAfterClose(
            closedTabId: closedTabId.uuidString,
            state: state.wire,
            remainingTabIds: remainingTabIds.map(\.uuidString)
        ))
    }

    public static func openInSplit(tabId: UUID, current: BrowserSplitState) -> BrowserSplitState {
        BrowserSplitState(wire: brTier2OpenInSplit(tabId: tabId.uuidString, current: current.wire))
    }

    public static func swapPanes(_ current: BrowserSplitState) -> BrowserSplitState {
        BrowserSplitState(wire: brTier2SwapPanes(current: current.wire))
    }
}

// MARK: - AutoFill & Credential Matching Logic

public struct BrowserCredential: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var host: String
    public var username: String
    public var password: String
    public var label: String
    public var updatedAt: Date

    public init(
        id: String = UUID().uuidString.lowercased(),
        host: String,
        username: String,
        password: String,
        label: String = "",
        updatedAt: Date = Date()
    ) {
        self.id = id
        self.host = host
        self.username = username
        self.password = password
        self.label = label
        self.updatedAt = updatedAt
    }

    fileprivate var wire: BrCredentialWire {
        BrCredentialWire(
            id: id,
            host: host,
            username: username,
            password: password,
            label: label,
            updatedAt: updatedAt.timeIntervalSince1970
        )
    }

    fileprivate init(wire: BrCredentialWire) {
        self.init(
            id: wire.id,
            host: wire.host,
            username: wire.username,
            password: wire.password,
            label: wire.label,
            updatedAt: Date(timeIntervalSince1970: wire.updatedAt)
        )
    }
}

public typealias BrowserPendingCredentialSave = BrPendingCredentialSave

extension BrPendingCredentialSave {
    public var isUpdate: Bool { existingCredentialId != nil }

    public init(host: String, username: String, password: String) {
        self.init(host: host, username: username, password: password, existingCredentialId: nil)
    }
}

public enum BrowserAutofillLogic {
    public static func isSecureAutofillOrigin(_ urlString: String) -> Bool {
        brTier2IsSecureAutofillOrigin(urlString: urlString)
    }

    public static func canAutofill(urlString: String, hasOnlySecureContent: Bool) -> Bool {
        brTier2CanAutofill(urlString: urlString, hasOnlySecureContent: hasOnlySecureContent)
    }

    public static func parseApplePasswordsCSV(_ csv: String) -> [BrowserCredential] {
        brTier2ParseApplePasswordsCsv(csv: csv).map {
            BrowserCredential(host: $0.host, username: $0.username, password: $0.password, label: $0.label)
        }
    }

    public static func domainGroup(for rawHost: String) -> String {
        brTier2DomainGroup(rawHost: rawHost)
    }

    public static func matchingCredentials(
        for urlString: String,
        in credentials: [BrowserCredential]
    ) -> [BrowserCredential] {
        brTier2MatchingCredentials(
            urlString: urlString,
            credentials: credentials.map(\.wire)
        ).map(BrowserCredential.init(wire:))
    }

    public static func evaluateSavePrompt(
        urlString: String,
        username: String,
        password: String,
        isPrivate: Bool,
        autofillEnabled: Bool,
        neverSaveHosts: [String],
        existing: [BrowserCredential]
    ) -> BrowserPendingCredentialSave? {
        brTier2EvaluateSavePrompt(
            urlString: urlString,
            username: username,
            password: password,
            isPrivate: isPrivate,
            autofillEnabled: autofillEnabled,
            neverSaveHosts: neverSaveHosts,
            existing: existing.map(\.wire)
        )
    }

    public static func generateStrongPassword(length: Int = 20, includeSymbols: Bool = true) -> String {
        brTier2GenerateStrongPassword(length: Int64(length), includeSymbols: includeSymbols)
    }
}

// MARK: - WebExtension Manifest Validation

public typealias BrowserExtensionManifestSummary = BrExtensionManifestSummary

extension BrExtensionManifestSummary {
    public var manifestVersion: Int { Int(rawManifestVersion) }

    public init(
        name: String,
        version: String,
        manifestVersion: Int,
        description: String = "",
        permissions: [String] = [],
        hostPermissions: [String] = []
    ) {
        self.init(
            name: name,
            version: version,
            rawManifestVersion: Int64(manifestVersion),
            description: description,
            permissions: permissions,
            hostPermissions: hostPermissions
        )
    }
}

public enum BrowserExtensionValidationError: Error, LocalizedError, Equatable, Sendable {
    case missingManifest
    case invalidJSON
    case missingName
    case unsupportedManifestVersion(Int)

    public var errorDescription: String? {
        switch self {
        case .missingManifest:
            return "No manifest.json found in the selected extension folder."
        case .invalidJSON:
            return "The extension's manifest.json isn't valid JSON."
        case .missingName:
            return "The extension's manifest.json is missing a name."
        case .unsupportedManifestVersion(let v):
            return "Manifest version \(v) isn't supported (expected 2 or 3)."
        }
    }
}

public enum BrowserExtensionLogic {
    public static func parseManifest(data: Data) throws -> BrowserExtensionManifestSummary {
        guard let rawStr = String(data: data, encoding: .utf8) else {
            throw BrowserExtensionValidationError.invalidJSON
        }
        let resp = brTier2ParseManifest(jsonStr: rawStr)
        if let summary = resp.summary {
            return summary
        }
        switch resp.errorKind {
        case "missing_name":
            throw BrowserExtensionValidationError.missingName
        case "unsupported_manifest_version":
            throw BrowserExtensionValidationError.unsupportedManifestVersion(Int(resp.unsupportedVersion ?? 0))
        default:
            throw BrowserExtensionValidationError.invalidJSON
        }
    }

    public static func validateUnpackedDirectory(_ dir: URL) throws -> BrowserExtensionManifestSummary {
        let manifestURL = dir.appendingPathComponent("manifest.json")
        guard let data = try? Data(contentsOf: manifestURL) else {
            throw BrowserExtensionValidationError.missingManifest
        }
        return try parseManifest(data: data)
    }
}
