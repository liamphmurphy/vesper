import Foundation
import Security
import VesperCore
import XCTest
@testable import Vesper

@MainActor
final class BrowserKeychainTests: XCTestCase {
    private func makeDefaults() -> UserDefaults {
        let suiteName = "com.vesper.tests.browser-keychain.\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suiteName)!
        addTeardownBlock {
            UserDefaults(suiteName: suiteName)?.removePersistentDomain(forName: suiteName)
        }
        return defaults
    }

    private func makeCredential(id: String, host: String = "example.com", username: String = "alice") -> BrowserCredential {
        BrowserCredential(
            id: id,
            host: host,
            username: username,
            password: "secret-\(id)",
            label: host,
            updatedAt: Date(timeIntervalSince1970: 1_700_000_000)
        )
    }

    func testMigratesLegacyCredentialsOnceAndStopsTouchingLegacyKeychain() throws {
        let defaults = makeDefaults()
        let profileID = UUID()
        let service = "com.vesper.mac.browser.autofill.\(profileID.uuidString.lowercased())"
        let cred = makeCredential(id: "cred-1")
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601
        let ops = FakeBrowserKeychainOps(legacy: [service: ["cred-1": try encoder.encode(cred)]])

        let store = KeychainBrowserCredentialStore(ops: ops, defaults: defaults)

        // First load migrates from legacy to Data Protection Keychain and removes the legacy copy.
        let first = store.loadAll(profileID: profileID)
        XCTAssertEqual(first.map(\.id), ["cred-1"])
        XCTAssertEqual(ops.dpItems[service]?.count, 1)
        XCTAssertTrue(ops.legacyItems[service]?.isEmpty ?? true)
        XCTAssertEqual(ops.legacyCopyCount, 1)

        // Second load reads strictly from Data Protection Keychain without touching legacy.
        let second = store.loadAll(profileID: profileID)
        XCTAssertEqual(second.map(\.id), ["cred-1"])
        XCTAssertEqual(ops.legacyCopyCount, 1)

        // Deleting after migration only touches Data Protection Keychain.
        try store.delete(id: "cred-1", profileID: profileID)
        XCTAssertTrue(ops.dpItems[service]?.isEmpty ?? true)
        XCTAssertEqual(ops.legacyDeleteCount, 1, "only the migration cleanup should have touched legacy delete")
    }

    func testFallsBackToLegacyKeychainOnMissingEntitlement() throws {
        let defaults = makeDefaults()
        let profileID = UUID()
        let ops = FakeBrowserKeychainOps(dpMissingEntitlement: true)
        let store = KeychainBrowserCredentialStore(ops: ops, defaults: defaults)

        let cred = makeCredential(id: "cred-fallback")
        try store.save(cred, profileID: profileID)

        let loaded = store.loadAll(profileID: profileID)
        XCTAssertEqual(loaded.map(\.id), ["cred-fallback"])

        try store.delete(id: "cred-fallback", profileID: profileID)
        XCTAssertTrue(store.loadAll(profileID: profileID).isEmpty)
    }

    func testSavePropagatesRealDataProtectionError() {
        let defaults = makeDefaults()
        let profileID = UUID()
        let ops = FakeBrowserKeychainOps(dpError: errSecAuthFailed)
        let store = KeychainBrowserCredentialStore(ops: ops, defaults: defaults)

        XCTAssertThrowsError(try store.save(makeCredential(id: "cred-err"), profileID: profileID))
    }
}

private final class FakeBrowserKeychainOps: BrowserKeychainOperations, @unchecked Sendable {
    private let lock = NSLock()
    var dpItems: [String: [String: Data]]
    var legacyItems: [String: [String: Data]]
    var dpMissingEntitlement: Bool
    var dpError: OSStatus?
    var legacyCopyCount = 0
    var legacyDeleteCount = 0

    init(
        dp: [String: [String: Data]] = [:],
        legacy: [String: [String: Data]] = [:],
        dpMissingEntitlement: Bool = false,
        dpError: OSStatus? = nil
    ) {
        self.dpItems = dp
        self.legacyItems = legacy
        self.dpMissingEntitlement = dpMissingEntitlement
        self.dpError = dpError
    }

    func copyAll(service: String, dataProtection: Bool) -> (OSStatus, [Data]) {
        lock.lock(); defer { lock.unlock() }
        if dataProtection {
            if let dpError { return (dpError, []) }
            if dpMissingEntitlement { return (errSecMissingEntitlement, []) }
            guard let items = dpItems[service], !items.isEmpty else { return (errSecItemNotFound, []) }
            return (errSecSuccess, Array(items.values))
        }
        legacyCopyCount += 1
        guard let items = legacyItems[service], !items.isEmpty else { return (errSecItemNotFound, []) }
        return (errSecSuccess, Array(items.values))
    }

    func upsert(service: String, account: String, label: String, description: String, data: Data, dataProtection: Bool) -> OSStatus {
        lock.lock(); defer { lock.unlock() }
        if dataProtection {
            if let dpError { return dpError }
            if dpMissingEntitlement { return errSecMissingEntitlement }
            dpItems[service, default: [:]][account] = data
            return errSecSuccess
        }
        legacyItems[service, default: [:]][account] = data
        return errSecSuccess
    }

    func delete(service: String, account: String, dataProtection: Bool) -> OSStatus {
        lock.lock(); defer { lock.unlock() }
        if dataProtection {
            if let dpError { return dpError }
            if dpMissingEntitlement { return errSecMissingEntitlement }
            guard dpItems[service]?.removeValue(forKey: account) != nil else { return errSecItemNotFound }
            return errSecSuccess
        }
        legacyDeleteCount += 1
        guard legacyItems[service]?.removeValue(forKey: account) != nil else { return errSecItemNotFound }
        return errSecSuccess
    }
}
