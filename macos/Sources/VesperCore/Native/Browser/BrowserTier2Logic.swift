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

    /// Creates a new profile with a guaranteed-unique `dataStoreID` separate from all existing
    /// profiles and from the default Personal store.
    public static func makeProfile(
        name: String,
        icon: String = "briefcase.fill",
        color: BrowserProfileColor = .purple,
        existing: [BrowserProfile]
    ) -> BrowserProfile {
        struct Req: Encodable {
            let name: String
            let icon: String
            let existingCount: Int
        }
        struct Resp: Decodable {
            let name: String
            let icon: String
        }
        let json = brCoreCall(
            op: "tier2.profile_defaults",
            inputJson: RustBridge.encode(Req(name: name, icon: icon, existingCount: existing.count))
        )
        let resolved = RustBridge.decode(Resp.self, from: json)
        let finalName = resolved?.name ?? "Profile \(existing.count + 1)"
        let finalIcon = resolved?.icon ?? "person.crop.circle"

        let usedStores = Set(existing.map(\.dataStoreID)).union([BrowserProfile.defaultDataStoreID])
        var storeID = UUID()
        while usedStores.contains(storeID) {
            storeID = UUID()
        }
        return BrowserProfile(
            name: finalName,
            icon: finalIcon,
            color: color,
            dataStoreID: storeID
        )
    }

    public static func canDeleteProfile(id: UUID, in profiles: [BrowserProfile]) -> Bool {
        struct Req: Encodable { let id: String; let profileIds: [String] }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(
            op: "tier2.can_delete_profile",
            inputJson: RustBridge.encode(Req(
                id: id.uuidString,
                profileIds: profiles.map { $0.id.uuidString }
            ))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? false
    }
}

// MARK: - Tab Group, Reordering & Split View Logic

public struct BrowserSplitState: Sendable, Equatable {
    public var primaryTabId: UUID?
    public var secondaryTabId: UUID?
    public var ratio: Double

    public init(primaryTabId: UUID?, secondaryTabId: UUID?, ratio: Double = 0.5) {
        struct Req: Encodable { let ratio: Double }
        struct Resp: Decodable { let value: Double }
        self.primaryTabId = primaryTabId
        self.secondaryTabId = secondaryTabId
        if ratio.isFinite {
            let json = brCoreCall(op: "tier2.clamp_split_ratio", inputJson: RustBridge.encode(Req(ratio: ratio)))
            self.ratio = RustBridge.decode(Resp.self, from: json)?.value ?? min(0.8, max(0.2, ratio))
        } else {
            self.ratio = 0.5
        }
    }

    public var isSplit: Bool {
        primaryTabId != nil && secondaryTabId != nil && primaryTabId != secondaryTabId
    }
}

public enum BrowserTabGroupLogic {
    private struct SplitWire: Codable {
        let primaryTabId: String?
        let secondaryTabId: String?
        let ratio: Double

        init(_ s: BrowserSplitState) {
            self.primaryTabId = s.primaryTabId?.uuidString
            self.secondaryTabId = s.secondaryTabId?.uuidString
            self.ratio = s.ratio
        }

        func toModel() -> BrowserSplitState {
            BrowserSplitState(
                primaryTabId: primaryTabId.flatMap(UUID.init(uuidString:)),
                secondaryTabId: secondaryTabId.flatMap(UUID.init(uuidString:)),
                ratio: ratio
            )
        }
    }

    private struct MoveIndicesReq: Encodable {
        let ids: [String]
        let sourceId: String
        let targetId: String
    }
    private struct TabGroupItemWire: Encodable {
        let isPinned: Bool
        let groupId: String?
    }
    private struct TabGroupOrderReq: Encodable {
        let tabs: [TabGroupItemWire]
        let groupIds: [String]
    }
    private struct IndicesResp: Decodable { let indices: [Int] }

    /// Moves `sourceID` immediately before `targetID` in the array, returning the reordered array.
    public static func move<T: Identifiable>(_ sourceID: T.ID, before targetID: T.ID, in items: [T]) -> [T] {
        let json = brCoreCall(
            op: "tier2.move_indices",
            inputJson: RustBridge.encode(MoveIndicesReq(
                ids: items.map { String(describing: $0.id) },
                sourceId: String(describing: sourceID),
                targetId: String(describing: targetID)
            ))
        )
        guard let indices = RustBridge.decode(IndicesResp.self, from: json)?.indices else { return items }
        return indices.compactMap { $0 < items.count ? items[$0] : nil }
    }

    /// Computes sidebar display order for tabs: pinned tabs first, then grouped tabs (in group order),
    /// then ungrouped regular tabs. Keeps `⌘⌃1`–`⌘⌃9` visually aligned with the sidebar.
    public static func displayOrder<T>(
        tabs: [T],
        groups: [BrowserTabGroup],
        isPinned: (T) -> Bool,
        groupId: (T) -> UUID?
    ) -> [T] {
        let json = brCoreCall(
            op: "tier2.tab_group_display_order",
            inputJson: RustBridge.encode(TabGroupOrderReq(
                tabs: tabs.map { TabGroupItemWire(isPinned: isPinned($0), groupId: groupId($0)?.uuidString) },
                groupIds: groups.map { $0.id.uuidString }
            ))
        )
        guard let indices = RustBridge.decode(IndicesResp.self, from: json)?.indices else { return tabs }
        return indices.compactMap { $0 < tabs.count ? tabs[$0] : nil }
    }

    /// Reconciles split view state after a tab is closed.
    /// - If the secondary tab closes, split view ends and primary stays active.
    /// - If the primary tab closes while split, the secondary tab is promoted to primary and split ends.
    public static func reconcileSplitAfterClose(
        closedTabId: UUID,
        state: BrowserSplitState,
        remainingTabIds: [UUID]
    ) -> BrowserSplitState {
        struct Req: Encodable {
            let closedTabId: String
            let state: SplitWire
            let remainingTabIds: [String]
        }
        let json = brCoreCall(
            op: "tier2.reconcile_split_after_close",
            inputJson: RustBridge.encode(Req(
                closedTabId: closedTabId.uuidString,
                state: SplitWire(state),
                remainingTabIds: remainingTabIds.map(\.uuidString)
            ))
        )
        return RustBridge.decode(SplitWire.self, from: json)?.toModel() ?? state
    }

    /// Opens `tabId` as the secondary split pane beside `currentPrimary`.
    public static func openInSplit(tabId: UUID, current: BrowserSplitState) -> BrowserSplitState {
        struct Req: Encodable { let tabId: String; let current: SplitWire }
        let json = brCoreCall(
            op: "tier2.open_in_split",
            inputJson: RustBridge.encode(Req(tabId: tabId.uuidString, current: SplitWire(current)))
        )
        return RustBridge.decode(SplitWire.self, from: json)?.toModel() ?? current
    }

    /// Swaps the left (primary) and right (secondary) split panes.
    public static func swapPanes(_ current: BrowserSplitState) -> BrowserSplitState {
        struct Req: Encodable { let current: SplitWire }
        let json = brCoreCall(
            op: "tier2.swap_panes",
            inputJson: RustBridge.encode(Req(current: SplitWire(current)))
        )
        return RustBridge.decode(SplitWire.self, from: json)?.toModel() ?? current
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
}

public struct BrowserPendingCredentialSave: Codable, Sendable, Equatable {
    public var host: String
    public var username: String
    public var password: String
    public var existingCredentialId: String?

    public init(host: String, username: String, password: String, existingCredentialId: String? = nil) {
        self.host = host
        self.username = username
        self.password = password
        self.existingCredentialId = existingCredentialId
    }

    public var isUpdate: Bool { existingCredentialId != nil }
}

public enum BrowserAutofillLogic {
    private struct CredWire: Codable {
        let id: String
        let host: String
        let username: String
        let password: String
        let label: String
        let updatedAt: Double

        init(_ c: BrowserCredential) {
            self.id = c.id
            self.host = c.host
            self.username = c.username
            self.password = c.password
            self.label = c.label
            self.updatedAt = c.updatedAt.timeIntervalSince1970
        }

        func toModel() -> BrowserCredential {
            BrowserCredential(
                id: id,
                host: host,
                username: username,
                password: password,
                label: label,
                updatedAt: Date(timeIntervalSince1970: updatedAt)
            )
        }
    }

    /// AutoFill only activates on HTTPS origins or loopback development servers (localhost / 127.0.0.1 / ::1)
    /// so credentials are never injected into unencrypted remote HTTP pages.
    public static func isSecureAutofillOrigin(_ urlString: String) -> Bool {
        struct Req: Encodable { let value: String }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(op: "tier2.is_secure_autofill_origin", inputJson: RustBridge.encode(Req(value: urlString)))
        return RustBridge.decode(Resp.self, from: json)?.value ?? false
    }

    /// Strict autofill guard: HTTPS pages must also report `hasOnlySecureContent == true` so
    /// mixed-content pages cannot receive credentials; loopback HTTP dev servers remain allowed.
    public static func canAutofill(urlString: String, hasOnlySecureContent: Bool) -> Bool {
        struct Req: Encodable { let urlString: String; let hasOnlySecureContent: Bool }
        struct Resp: Decodable { let value: Bool }
        let json = brCoreCall(
            op: "tier2.can_autofill",
            inputJson: RustBridge.encode(Req(urlString: urlString, hasOnlySecureContent: hasOnlySecureContent))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? false
    }

    /// Parses standard Apple Passwords / Safari CSV exports (`Title,URL,Username,Password,Notes,OTPAuth`).
    public static func parseApplePasswordsCSV(_ csv: String) -> [BrowserCredential] {
        struct Req: Encodable { let value: String }
        struct ParsedRow: Decodable {
            let host: String
            let username: String
            let password: String
            let label: String
        }
        let json = brCoreCall(op: "tier2.parse_apple_passwords_csv", inputJson: RustBridge.encode(Req(value: csv)))
        guard let rows = RustBridge.decode([ParsedRow].self, from: json) else { return [] }
        return rows.map {
            BrowserCredential(host: $0.host, username: $0.username, password: $0.password, label: $0.label)
        }
    }

    /// Computes the Public Suffix List registrable domain (eTLD+1) for matching subdomains like
    /// `accounts.github.com` with `github.com`, while isolating multi-tenant suffixes
    /// (`alice.github.io` vs `evil.github.io`) and international public suffixes (`bank.co.in` vs `evil.co.in`).
    /// Returns the full normalized host for IP literals, single-label hosts (`localhost`), and bare public suffixes.
    public static func domainGroup(for rawHost: String) -> String {
        struct Req: Encodable { let value: String }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(op: "tier2.domain_group", inputJson: RustBridge.encode(Req(value: rawHost)))
        return RustBridge.decode(Resp.self, from: json)?.value ?? PublicSuffixList.domainGroup(for: rawHost)
    }

    /// Returns credentials matching `urlString`, ranking exact-host matches ahead of sibling subdomains
    /// within the same PSL registrable domain. Never matches across bare public suffixes, different
    /// registrable domains, or from an `https://` credential onto an `http://` page.
    public static func matchingCredentials(
        for urlString: String,
        in credentials: [BrowserCredential]
    ) -> [BrowserCredential] {
        struct Req: Encodable {
            let urlString: String
            let credentials: [CredWire]
        }
        let json = brCoreCall(
            op: "tier2.matching_credentials",
            inputJson: RustBridge.encode(Req(urlString: urlString, credentials: credentials.map(CredWire.init)))
        )
        return RustBridge.decode([CredWire].self, from: json)?.map { $0.toModel() } ?? []
    }

    /// Evaluates whether the browser should prompt the person to save or update a submitted login.
    public static func evaluateSavePrompt(
        urlString: String,
        username: String,
        password: String,
        isPrivate: Bool,
        autofillEnabled: Bool,
        neverSaveHosts: [String],
        existing: [BrowserCredential]
    ) -> BrowserPendingCredentialSave? {
        struct Req: Encodable {
            let urlString: String
            let username: String
            let password: String
            let isPrivate: Bool
            let autofillEnabled: Bool
            let neverSaveHosts: [String]
            let existing: [CredWire]
        }
        struct Resp: Decodable { let prompt: BrowserPendingCredentialSave? }
        let json = brCoreCall(
            op: "tier2.evaluate_save_prompt",
            inputJson: RustBridge.encode(Req(
                urlString: urlString,
                username: username,
                password: password,
                isPrivate: isPrivate,
                autofillEnabled: autofillEnabled,
                neverSaveHosts: neverSaveHosts,
                existing: existing.map(CredWire.init)
            ))
        )
        return RustBridge.decode(Resp.self, from: json)?.prompt
    }

    /// Generates a cryptographically strong random password guaranteeing at least one character
    /// from each enabled class (uppercase, lowercase, digits, optional symbols).
    public static func generateStrongPassword(length: Int = 20, includeSymbols: Bool = true) -> String {
        struct Req: Encodable { let length: Int; let includeSymbols: Bool }
        struct Resp: Decodable { let value: String }
        let json = brCoreCall(
            op: "tier2.generate_strong_password",
            inputJson: RustBridge.encode(Req(length: length, includeSymbols: includeSymbols))
        )
        return RustBridge.decode(Resp.self, from: json)?.value ?? ""
    }
}

// MARK: - WebExtension Manifest Validation

public struct BrowserExtensionManifestSummary: Codable, Sendable, Equatable {
    public var name: String
    public var version: String
    public var manifestVersion: Int
    public var description: String
    public var permissions: [String]
    public var hostPermissions: [String]

    public init(
        name: String,
        version: String,
        manifestVersion: Int,
        description: String = "",
        permissions: [String] = [],
        hostPermissions: [String] = []
    ) {
        self.name = name
        self.version = version
        self.manifestVersion = manifestVersion
        self.description = description
        self.permissions = permissions
        self.hostPermissions = hostPermissions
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
    /// Parses and validates a WebExtension `manifest.json` payload.
    public static func parseManifest(data: Data) throws -> BrowserExtensionManifestSummary {
        guard let rawStr = String(data: data, encoding: .utf8) else {
            throw BrowserExtensionValidationError.invalidJSON
        }
        struct Req: Encodable { let value: String }
        struct Resp: Decodable {
            let summary: BrowserExtensionManifestSummary?
            let errorKind: String?
            let unsupportedVersion: Int?
        }
        let json = brCoreCall(op: "tier2.parse_manifest", inputJson: RustBridge.encode(Req(value: rawStr)))
        guard let resp = RustBridge.decode(Resp.self, from: json) else {
            throw BrowserExtensionValidationError.invalidJSON
        }
        if let summary = resp.summary {
            return summary
        }
        switch resp.errorKind {
        case "missing_name":
            throw BrowserExtensionValidationError.missingName
        case "unsupported_manifest_version":
            throw BrowserExtensionValidationError.unsupportedManifestVersion(resp.unsupportedVersion ?? 0)
        default:
            throw BrowserExtensionValidationError.invalidJSON
        }
    }

    /// Validates an unpacked extension directory containing `manifest.json`.
    public static func validateUnpackedDirectory(_ dir: URL) throws -> BrowserExtensionManifestSummary {
        let manifestURL = dir.appendingPathComponent("manifest.json")
        guard let data = try? Data(contentsOf: manifestURL) else {
            throw BrowserExtensionValidationError.missingManifest
        }
        return try parseManifest(data: data)
    }
}
