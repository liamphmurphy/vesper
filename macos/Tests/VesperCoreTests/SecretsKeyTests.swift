import XCTest
@testable import VesperCore

private final class FakeKeychain: KeychainStore, @unchecked Sendable {
    private let lock = NSLock()
    private var items: [String: Data] = [:]
    var writes: [String] = []
    init(_ items: [String: Data] = [:]) { self.items = items }
    static func id(_ service: String, _ account: String) -> String { "\(service)|\(account)" }
    func read(service: String, account: String) throws -> Data? {
        lock.lock(); defer { lock.unlock() }
        return items[Self.id(service, account)]
    }
    func write(service: String, account: String, data: Data) throws {
        lock.lock(); defer { lock.unlock() }
        items[Self.id(service, account)] = data
        writes.append(Self.id(service, account))
    }
}

final class SecretsKeyTests: XCTestCase {
    private let knownKey = Data((0..<32).map { UInt8($0) }).base64EncodedString()
    private let password = Data("kQp0mY2Qx8vC5nAbc1dEfg==".utf8)

    private func tempDir() throws -> URL {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("vesper-key-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: dir) }
        return dir
    }

    func testPBKDF2KeyIsDeterministic16Bytes() {
        let k = SafeStorageCrypto.deriveKey(password: password)
        XCTAssertEqual(k.count, 16)
        XCTAssertEqual(k, SafeStorageCrypto.deriveKey(password: password))
        XCTAssertNotEqual(k, SafeStorageCrypto.deriveKey(password: Data("other".utf8)))
        // RFC-independent check: PBKDF2-HMAC-SHA1("peanuts", "saltysalt", 1003, 16) is Chromium's well-known macOS key shape.
        XCTAssertEqual(SafeStorageCrypto.deriveKey(password: Data("peanuts".utf8)).count, 16)
    }

    func testV10RoundTripAndFormat() throws {
        let enc = try XCTUnwrap(SafeStorageCrypto.encryptV10(Data(knownKey.utf8), password: password))
        XCTAssertEqual(String(decoding: enc.prefix(3), as: UTF8.self), "v10")
        XCTAssertEqual((enc.count - 3) % 16, 0)
        XCTAssertEqual(SafeStorageCrypto.decryptV10(enc, password: password), Data(knownKey.utf8))
        XCTAssertNil(SafeStorageCrypto.decryptV10(enc, password: Data("wrong password".utf8)) .flatMap { $0 == Data(knownKey.utf8) ? $0 : nil })
        XCTAssertNil(SafeStorageCrypto.decryptV10(Data("v11abc".utf8), password: password))
        XCTAssertNil(SafeStorageCrypto.decryptV10(Data("v10".utf8) + Data([1, 2, 3]), password: password))
    }

    func testValidate() throws {
        XCTAssertEqual(try SecretsKeyStore.validate("  \(knownKey)\n"), knownKey)
        XCTAssertThrowsError(try SecretsKeyStore.validate("short"))
        XCTAssertThrowsError(try SecretsKeyStore.validate(Data(repeating: 1, count: 16).base64EncodedString()))
        XCTAssertThrowsError(try SecretsKeyStore.validate("not base64!!"))
    }

    func testLoadsExistingKeychainItem() throws {
        let dir = try tempDir()
        let kc = FakeKeychain([FakeKeychain.id(SecretsKeyStore.service, SecretsKeyStore.account(for: dir)): Data(knownKey.utf8)])
        XCTAssertEqual(try SecretsKeyStore(dataDirectory: dir, keychain: kc).load(), knownKey)
        XCTAssertTrue(kc.writes.isEmpty)
    }

    func testInvalidKeychainItemThrowsAndIsNotReplaced() throws {
        let dir = try tempDir()
        let id = FakeKeychain.id(SecretsKeyStore.service, SecretsKeyStore.account(for: dir))
        let kc = FakeKeychain([FakeKeychain.id(SecretsKeyStore.legacyService, SecretsKeyStore.legacyAccount): password, id: Data("garbage".utf8)])
        XCTAssertThrowsError(try SecretsKeyStore(dataDirectory: dir, keychain: kc).load()) {
            XCTAssertEqual($0 as? SecretsKeyError, .storedKeyInvalid)
        }
        XCTAssertTrue(kc.writes.isEmpty)
    }

    func testMigratesElectronFileIntoOwnItem() throws {
        let dir = try tempDir()
        let enc = try XCTUnwrap(SafeStorageCrypto.encryptV10(Data(knownKey.utf8), password: password))
        try enc.write(to: dir.appendingPathComponent("secrets-key.enc"))
        let kc = FakeKeychain([FakeKeychain.id(SecretsKeyStore.legacyService, SecretsKeyStore.legacyAccount): password])
        let store = SecretsKeyStore(dataDirectory: dir, keychain: kc)
        XCTAssertEqual(try store.load(), knownKey)
        XCTAssertEqual(kc.writes, [FakeKeychain.id(SecretsKeyStore.service, SecretsKeyStore.account(for: dir))])
        XCTAssertEqual(try store.load(), knownKey, "second load comes from the new item")
        XCTAssertEqual(kc.writes.count, 1)
    }

    func testUndecryptableLegacyFileFailsInsteadOfOrphaningSecrets() throws {
        let dir = try tempDir()
        try Data("v10garbagegarbagegarbage!!".utf8).write(to: dir.appendingPathComponent("secrets-key.enc"))
        let kc = FakeKeychain([FakeKeychain.id(SecretsKeyStore.legacyService, SecretsKeyStore.legacyAccount): password])
        XCTAssertThrowsError(try SecretsKeyStore(dataDirectory: dir, keychain: kc).load())
        XCTAssertTrue(kc.writes.isEmpty)
    }

    func testKeyMadeForAnotherDataDirectoryNeverPreemptsMigration() throws {
        // A test run against a scratch directory generates and stores a key...
        let kc = FakeKeychain([FakeKeychain.id(SecretsKeyStore.legacyService, SecretsKeyStore.legacyAccount): password])
        let scratch = try SecretsKeyStore(dataDirectory: try tempDir(), keychain: kc).load()
        // ...and the real data directory still migrates its own Electron key.
        let real = try tempDir()
        let enc = try XCTUnwrap(SafeStorageCrypto.encryptV10(Data(knownKey.utf8), password: password))
        try enc.write(to: real.appendingPathComponent("secrets-key.enc"))
        XCTAssertNotEqual(scratch, knownKey)
        XCTAssertEqual(try SecretsKeyStore(dataDirectory: real, keychain: kc).load(), knownKey)
    }

    func testGeneratesAndSavesWhenNothingExists() throws {
        let kc = FakeKeychain()
        let store = SecretsKeyStore(dataDirectory: try tempDir(), keychain: kc)
        let key = try store.load()
        XCTAssertEqual(try SecretsKeyStore.validate(key), key)
        XCTAssertEqual(try store.load(), key)
        XCTAssertEqual(kc.writes.count, 1)
    }

    #if os(macOS)
    func testSystemKeychainMigratesOwnItemFromLegacyToDataProtection() throws {
        let ops = FakeKeychainItemOps(
            legacy: [FakeKeychainItemOps.id(SecretsKeyStore.service, "secrets-key:/tmp/a"): Data(knownKey.utf8)]
        )
        let kc = SystemKeychain(ops: ops)

        // First read finds the item in legacy and migrates it into Data Protection Keychain.
        let first = try kc.read(service: SecretsKeyStore.service, account: "secrets-key:/tmp/a")
        XCTAssertEqual(first, Data(knownKey.utf8))
        XCTAssertEqual(ops.dpItems[FakeKeychainItemOps.id(SecretsKeyStore.service, "secrets-key:/tmp/a")], Data(knownKey.utf8))
        XCTAssertEqual(ops.legacyReadCount, 1)

        // Second read hits Data Protection Keychain directly and never touches legacy again.
        let second = try kc.read(service: SecretsKeyStore.service, account: "secrets-key:/tmp/a")
        XCTAssertEqual(second, Data(knownKey.utf8))
        XCTAssertEqual(ops.legacyReadCount, 1)
    }

    func testSystemKeychainDoesNotMigrateElectronLegacyService() throws {
        let ops = FakeKeychainItemOps(
            legacy: [FakeKeychainItemOps.id(SecretsKeyStore.legacyService, SecretsKeyStore.legacyAccount): password]
        )
        let kc = SystemKeychain(ops: ops)

        let read = try kc.read(service: SecretsKeyStore.legacyService, account: SecretsKeyStore.legacyAccount)
        XCTAssertEqual(read, password)
        XCTAssertTrue(ops.dpItems.isEmpty, "Electron's legacy Safe Storage item must stay in legacy keychain")
    }

    func testSystemKeychainFallsBackToLegacyOnMissingEntitlement() throws {
        let ops = FakeKeychainItemOps(dpMissingEntitlement: true)
        let kc = SystemKeychain(ops: ops)

        try kc.write(service: SecretsKeyStore.service, account: "secrets-key:/tmp/b", data: Data(knownKey.utf8))
        XCTAssertEqual(ops.legacyItems[FakeKeychainItemOps.id(SecretsKeyStore.service, "secrets-key:/tmp/b")], Data(knownKey.utf8))

        let loaded = try kc.read(service: SecretsKeyStore.service, account: "secrets-key:/tmp/b")
        XCTAssertEqual(loaded, Data(knownKey.utf8))
    }

    func testSystemKeychainPropagatesNonEntitlementErrors() {
        let ops = FakeKeychainItemOps(dpError: errSecAuthFailed)
        let kc = SystemKeychain(ops: ops)

        XCTAssertThrowsError(try kc.read(service: SecretsKeyStore.service, account: "secrets-key:/tmp/c")) {
            XCTAssertEqual($0 as? SecretsKeyError, .keychain(errSecAuthFailed))
        }
        XCTAssertThrowsError(try kc.write(service: SecretsKeyStore.service, account: "secrets-key:/tmp/c", data: Data(knownKey.utf8))) {
            XCTAssertEqual($0 as? SecretsKeyError, .keychain(errSecAuthFailed))
        }
    }
    #endif
}

private final class FakeKeychainItemOps: KeychainItemOperations, @unchecked Sendable {
    private let lock = NSLock()
    var dpItems: [String: Data]
    var legacyItems: [String: Data]
    var dpMissingEntitlement: Bool
    var dpError: OSStatus?
    var legacyReadCount = 0

    init(
        dp: [String: Data] = [:],
        legacy: [String: Data] = [:],
        dpMissingEntitlement: Bool = false,
        dpError: OSStatus? = nil
    ) {
        self.dpItems = dp
        self.legacyItems = legacy
        self.dpMissingEntitlement = dpMissingEntitlement
        self.dpError = dpError
    }

    static func id(_ service: String, _ account: String) -> String { "\(service)|\(account)" }

    func copy(service: String, account: String, dataProtection: Bool) -> (OSStatus, Data?) {
        lock.lock(); defer { lock.unlock() }
        if dataProtection {
            if let dpError { return (dpError, nil) }
            if dpMissingEntitlement { return (errSecMissingEntitlement, nil) }
            if let data = dpItems[Self.id(service, account)] { return (errSecSuccess, data) }
            return (errSecItemNotFound, nil)
        }
        legacyReadCount += 1
        if let data = legacyItems[Self.id(service, account)] { return (errSecSuccess, data) }
        return (errSecItemNotFound, nil)
    }

    func update(service: String, account: String, data: Data, dataProtection: Bool) -> OSStatus {
        lock.lock(); defer { lock.unlock() }
        if dataProtection {
            if let dpError { return dpError }
            if dpMissingEntitlement { return errSecMissingEntitlement }
            guard dpItems[Self.id(service, account)] != nil else { return errSecItemNotFound }
            dpItems[Self.id(service, account)] = data
            return errSecSuccess
        }
        guard legacyItems[Self.id(service, account)] != nil else { return errSecItemNotFound }
        legacyItems[Self.id(service, account)] = data
        return errSecSuccess
    }

    func add(service: String, account: String, data: Data, dataProtection: Bool) -> OSStatus {
        lock.lock(); defer { lock.unlock() }
        if dataProtection {
            if let dpError { return dpError }
            if dpMissingEntitlement { return errSecMissingEntitlement }
            dpItems[Self.id(service, account)] = data
            return errSecSuccess
        }
        legacyItems[Self.id(service, account)] = data
        return errSecSuccess
    }
}
