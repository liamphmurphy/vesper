import Foundation
import Security

/// Persistence abstraction for the paired Mac's metadata and secret bearer token.
public protocol CompanionCredentialStore: Sendable {
    func loadToken() -> String?
    func saveToken(_ token: String) throws
    func deleteToken() throws
    func loadHost() -> CompanionPairedHost?
    func saveHost(_ host: CompanionPairedHost) throws
    func deleteHost() throws
}

public enum CompanionKeychainError: Error, Sendable {
    case osStatus(OSStatus)
}

/// Raw storage for the store's Keychain items. The store talks to it instead of `SecItem*` directly
/// so the UserDefaults → Keychain host migration can be tested without a real Keychain.
public protocol CompanionSecureItemBacking: Sendable {
    func data(forAccount account: String) -> Data?
    func setData(_ data: Data, forAccount account: String) throws
    func removeData(forAccount account: String) throws
}

/// Generic-password items in the Apple Keychain under one service, optionally in a shared access
/// group (Keychain Sharing), so the iPhone app and its share extension read the same pairing.
public struct SystemKeychainBacking: CompanionSecureItemBacking {
    public let service: String
    public let accessGroup: String?

    public init(service: String, accessGroup: String? = nil) {
        self.service = service
        self.accessGroup = accessGroup
    }

    public func data(forAccount account: String) -> Data? {
        if let found = copy(account: account, group: accessGroup) { return found }
        // An item saved before the access group was configured lives in the app's default group,
        // which the share extension can't read. Move it into the shared group the first time the
        // app sees it, so existing pairings keep working in both.
        guard let accessGroup, let legacy = copy(account: account, group: nil) else { return nil }
        let update: [String: Any] = [kSecAttrAccessGroup as String: accessGroup]
        SecItemUpdate(baseQuery(account: account, group: nil) as CFDictionary, update as CFDictionary)
        return legacy
    }

    public func setData(_ data: Data, forAccount account: String) throws {
        try? removeData(forAccount: account)
        var status = add(data, account: account, group: accessGroup)
        // A build signed without the Keychain Sharing entitlement (a simulator build with signing
        // off, or a team that dropped the capability) can't write to the group. Keep working as a
        // single-app store rather than failing pairing.
        if status == errSecMissingEntitlement, accessGroup != nil {
            status = add(data, account: account, group: nil)
        }
        guard status == errSecSuccess else { throw CompanionKeychainError.osStatus(status) }
    }

    public func removeData(forAccount account: String) throws {
        // No group in the query: removes the item from every group this process can read,
        // including a not-yet-migrated copy in the app's default group.
        let status = SecItemDelete(baseQuery(account: account, group: nil) as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw CompanionKeychainError.osStatus(status)
        }
    }

    private func baseQuery(account: String, group: String?) -> [String: Any] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        if let group { query[kSecAttrAccessGroup as String] = group }
        return query
    }

    private func copy(account: String, group: String?) -> Data? {
        var query = baseQuery(account: account, group: group)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        guard status == errSecSuccess, let data = result as? Data else { return nil }
        return data
    }

    private func add(_ data: Data, account: String, group: String?) -> OSStatus {
        var query = baseQuery(account: account, group: group)
        query[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        query[kSecValueData as String] = data
        return SecItemAdd(query as CFDictionary, nil)
    }
}

/// Production store: keeps the companion bearer token in the Apple Keychain. On macOS the
/// non-secret host metadata stays in `UserDefaults` (the original layout). On iOS the host moves
/// into the Keychain too, because the share extension can't read the app's `UserDefaults` without
/// an App Group, which a free (Personal Team) account may not get; Keychain Sharing it does get.
///
/// The iPhone app and extension don't pass an access group: both list the shared group first in
/// `keychain-access-groups`, which makes it the default group for new items, and queries without a
/// group search every group the process can read. That needs no team prefix at runtime and leaves
/// items saved before the entitlement existed (in the app's own group, which is the same
/// `<team>.com.liamphmurphy.vesper.companion` string) where both can already read them.
public final class KeychainCompanionStore: CompanionCredentialStore, @unchecked Sendable {
    /// Whether the default store keeps the paired host in the Keychain.
    #if os(iOS)
    public static let defaultHostInKeychain = true
    #else
    public static let defaultHostInKeychain = false
    #endif

    private let backing: CompanionSecureItemBacking
    private let account: String
    private let hostAccount: String
    private let hostDefaultsKey: String
    private let hostInKeychain: Bool
    private let defaults: UserDefaults

    /// - Parameters:
    ///   - accessGroup: an explicit Keychain Sharing group (with its team prefix) to read and
    ///     write; nil uses the process's default group.
    ///   - hostInKeychain: keep the paired host in the Keychain (migrating one left in
    ///     `UserDefaults` on first load) instead of in `UserDefaults`.
    public convenience init(
        service: String = "com.liamphmurphy.vesper.companion",
        account: String = "device-token",
        hostDefaultsKey: String = "vesper.companion.pairedHost",
        accessGroup: String? = nil,
        hostInKeychain: Bool = KeychainCompanionStore.defaultHostInKeychain
    ) {
        self.init(
            backing: SystemKeychainBacking(service: service, accessGroup: accessGroup),
            account: account,
            hostDefaultsKey: hostDefaultsKey,
            hostInKeychain: hostInKeychain
        )
    }

    /// Store over any backing (tests pass an in-memory one).
    public init(
        backing: CompanionSecureItemBacking,
        account: String = "device-token",
        hostAccount: String = "paired-host",
        hostDefaultsKey: String = "vesper.companion.pairedHost",
        hostInKeychain: Bool,
        defaults: UserDefaults = .standard
    ) {
        self.backing = backing
        self.account = account
        self.hostAccount = hostAccount
        self.hostDefaultsKey = hostDefaultsKey
        self.hostInKeychain = hostInKeychain
        self.defaults = defaults
    }

    public func loadToken() -> String? {
        guard let data = backing.data(forAccount: account) else { return nil }
        return String(data: data, encoding: .utf8)
    }

    public func saveToken(_ token: String) throws {
        try backing.setData(Data(token.utf8), forAccount: account)
    }

    public func deleteToken() throws {
        try backing.removeData(forAccount: account)
    }

    public func loadHost() -> CompanionPairedHost? {
        guard hostInKeychain else { return decodeHost(defaults.data(forKey: hostDefaultsKey)) }
        if let host = decodeHost(backing.data(forAccount: hostAccount)) { return host }
        // Pairings made before the host moved to the Keychain left it in UserDefaults; move it
        // over once so the share extension can see it. Keep the old copy if the move fails.
        guard let legacy = decodeHost(defaults.data(forKey: hostDefaultsKey)) else { return nil }
        if (try? saveHost(legacy)) != nil {
            defaults.removeObject(forKey: hostDefaultsKey)
        }
        return legacy
    }

    public func saveHost(_ host: CompanionPairedHost) throws {
        let data = try JSONEncoder().encode(host)
        if hostInKeychain {
            try backing.setData(data, forAccount: hostAccount)
        } else {
            defaults.set(data, forKey: hostDefaultsKey)
        }
    }

    public func deleteHost() throws {
        defaults.removeObject(forKey: hostDefaultsKey)
        if hostInKeychain {
            try backing.removeData(forAccount: hostAccount)
        }
    }

    private func decodeHost(_ data: Data?) -> CompanionPairedHost? {
        guard let data else { return nil }
        return try? JSONDecoder().decode(CompanionPairedHost.self, from: data)
    }
}

/// In-memory store for unit tests and SwiftUI previews.
public final class InMemoryCompanionStore: CompanionCredentialStore, @unchecked Sendable {
    private let lock = NSLock()
    private var token: String?
    private var host: CompanionPairedHost?

    public init(token: String? = nil, host: CompanionPairedHost? = nil) {
        self.token = token
        self.host = host
    }

    public func loadToken() -> String? {
        lock.withLock { token }
    }

    public func saveToken(_ token: String) throws {
        lock.withLock { self.token = token }
    }

    public func deleteToken() throws {
        lock.withLock { self.token = nil }
    }

    public func loadHost() -> CompanionPairedHost? {
        lock.withLock { host }
    }

    public func saveHost(_ host: CompanionPairedHost) throws {
        lock.withLock { self.host = host }
    }

    public func deleteHost() throws {
        lock.withLock { self.host = nil }
    }
}
