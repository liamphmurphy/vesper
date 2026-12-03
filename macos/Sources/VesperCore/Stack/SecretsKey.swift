import CommonCrypto
import Foundation
import Security

// The secrets key (SECRETS_KEY for `vesper app`): 32 random bytes, base64. The Electron app kept it
// in `<dataDir>/secrets-key.enc`, encrypted with Chromium's safeStorage ("v10": AES-128-CBC). This
// app keeps it in its own Keychain item and migrates the old file once. Never log the key.

public enum SecretsKeyError: Error, Equatable, CustomStringConvertible {
    case keychain(OSStatus)
    case invalidFormat
    case decryptFailed
    case randomFailed
    case storedKeyInvalid

    public var description: String {
        switch self {
        case .keychain(let status): return "Keychain key unavailable (OSStatus \(status))."
        case .invalidFormat: return "SECRETS_KEY must be a 32-byte base64 string."
        case .decryptFailed: return "The old safeStorage secrets key couldn't be decrypted."
        case .randomFailed: return "Couldn't generate a secrets key."
        case .storedKeyInvalid: return "The secrets key stored in the Keychain is invalid; it was left untouched."
        }
    }
}

/// A generic-password Keychain. Tests inject a fake and never touch the real Keychain.
public protocol KeychainStore: Sendable {
    func read(service: String, account: String) throws -> Data?
    func write(service: String, account: String, data: Data) throws
}

/// Raw Keychain item operations abstracted so `SystemKeychain`'s Data Protection Keychain
/// migration and `errSecMissingEntitlement` fallback can be unit-tested without touching
/// the host Keychain.
protocol KeychainItemOperations: Sendable {
    func copy(service: String, account: String, dataProtection: Bool) -> (OSStatus, Data?)
    func update(service: String, account: String, data: Data, dataProtection: Bool) -> OSStatus
    func add(service: String, account: String, data: Data, dataProtection: Bool) -> OSStatus
}

struct SecurityFrameworkKeychainOperations: KeychainItemOperations {
    func copy(service: String, account: String, dataProtection: Bool) -> (OSStatus, Data?) {
        var query = baseQuery(service: service, account: account, dataProtection: dataProtection)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var item: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &item)
        return (status, status == errSecSuccess ? (item as? Data) : nil)
    }

    func update(service: String, account: String, data: Data, dataProtection: Bool) -> OSStatus {
        let match = baseQuery(service: service, account: account, dataProtection: dataProtection)
        return SecItemUpdate(match as CFDictionary, [kSecValueData as String: data] as CFDictionary)
    }

    func add(service: String, account: String, data: Data, dataProtection: Bool) -> OSStatus {
        var query = baseQuery(service: service, account: account, dataProtection: dataProtection)
        query[kSecValueData as String] = data
        query[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlock
        return SecItemAdd(query as CFDictionary, nil)
    }

    private func baseQuery(service: String, account: String, dataProtection: Bool) -> [String: Any] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        #if os(macOS)
        if dataProtection {
            query[kSecUseDataProtectionKeychain as String] = true
        }
        #endif
        return query
    }
}

/// macOS Keychain store that prefers the Data Protection Keychain (`kSecUseDataProtectionKeychain`)
/// when the running bundle carries a provisioning profile + keychain access group, transparently
/// migrating Vesper's own items from the legacy login Keychain on first read, and falling back to
/// the legacy login Keychain on `errSecMissingEntitlement` (ad-hoc / unprofiled builds).
public struct SystemKeychain: KeychainStore {
    private let ops: any KeychainItemOperations
    private let migratableService: String

    public init() {
        self.init(ops: SecurityFrameworkKeychainOperations(), migratableService: SecretsKeyStore.service)
    }

    init(ops: any KeychainItemOperations, migratableService: String = SecretsKeyStore.service) {
        self.ops = ops
        self.migratableService = migratableService
    }

    public func read(service: String, account: String) throws -> Data? {
        #if os(macOS)
        let (dpStatus, dpData) = ops.copy(service: service, account: account, dataProtection: true)
        switch dpStatus {
        case errSecSuccess:
            return dpData
        case errSecItemNotFound:
            // Not yet in Data Protection Keychain; check the legacy login Keychain (also used to
            // read Electron's `vesper-desktop Safe Storage` password during first-time migration).
            let (legacyStatus, legacyData) = ops.copy(service: service, account: account, dataProtection: false)
            if legacyStatus == errSecItemNotFound { return nil }
            guard legacyStatus == errSecSuccess else { throw SecretsKeyError.keychain(legacyStatus) }
            if let legacyData, service == migratableService {
                // Best-effort copy into Data Protection Keychain so subsequent launches never hit
                // the legacy login Keychain. Leave the legacy item intact as a safety net.
                _ = writeItem(service: service, account: account, data: legacyData, dataProtection: true)
            }
            return legacyData
        case errSecMissingEntitlement:
            // Unprofiled or ad-hoc build: fall back to the legacy login Keychain.
            let (legacyStatus, legacyData) = ops.copy(service: service, account: account, dataProtection: false)
            if legacyStatus == errSecItemNotFound { return nil }
            guard legacyStatus == errSecSuccess else { throw SecretsKeyError.keychain(legacyStatus) }
            return legacyData
        default:
            throw SecretsKeyError.keychain(dpStatus)
        }
        #else
        let (status, data) = ops.copy(service: service, account: account, dataProtection: true)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess else { throw SecretsKeyError.keychain(status) }
        return data
        #endif
    }

    public func write(service: String, account: String, data: Data) throws {
        #if os(macOS)
        let dpStatus = writeItem(service: service, account: account, data: data, dataProtection: true)
        if dpStatus == errSecSuccess { return }
        if dpStatus == errSecMissingEntitlement {
            let legacyStatus = writeItem(service: service, account: account, data: data, dataProtection: false)
            guard legacyStatus == errSecSuccess else { throw SecretsKeyError.keychain(legacyStatus) }
            return
        }
        throw SecretsKeyError.keychain(dpStatus)
        #else
        let status = writeItem(service: service, account: account, data: data, dataProtection: true)
        guard status == errSecSuccess else { throw SecretsKeyError.keychain(status) }
        #endif
    }

    private func writeItem(service: String, account: String, data: Data, dataProtection: Bool) -> OSStatus {
        let updateStatus = ops.update(service: service, account: account, data: data, dataProtection: dataProtection)
        if updateStatus == errSecSuccess { return errSecSuccess }
        guard updateStatus == errSecItemNotFound else { return updateStatus }
        return ops.add(service: service, account: account, data: data, dataProtection: dataProtection)
    }
}

/// Chromium os_crypt "v10" decryption (what Electron's safeStorage wrote on macOS).
public enum SafeStorageCrypto {
    static let salt = Array("saltysalt".utf8)
    static let iv = [UInt8](repeating: 0x20, count: 16)
    static let iterations: UInt32 = 1003

    /// PBKDF2-HMAC-SHA1(password, "saltysalt", 1003 iterations, 16 bytes).
    public static func deriveKey(password: Data) -> Data {
        var key = [UInt8](repeating: 0, count: kCCKeySizeAES128)
        let pw = password.map { Int8(bitPattern: $0) }
        _ = CCKeyDerivationPBKDF(
            CCPBKDFAlgorithm(kCCPBKDF2), pw, pw.count, salt, salt.count,
            CCPseudoRandomAlgorithm(kCCPRFHmacAlgSHA1), iterations, &key, key.count
        )
        return Data(key)
    }

    /// Strips the "v10" prefix and decrypts AES-128-CBC (IV of 16 spaces, PKCS7). Nil when it isn't v10 or doesn't decrypt.
    public static func decryptV10(_ encrypted: Data, password: Data) -> Data? {
        let prefix = Data("v10".utf8)
        guard encrypted.starts(with: prefix) else { return nil }
        let body = Array(encrypted.dropFirst(prefix.count))
        guard !body.isEmpty, body.count % kCCBlockSizeAES128 == 0 else { return nil }
        return crypt(operation: CCOperation(kCCDecrypt), input: body, key: Array(deriveKey(password: password)))
    }

    /// The inverse, for tests (and for completeness): "v10" + AES-128-CBC.
    public static func encryptV10(_ plain: Data, password: Data) -> Data? {
        guard let body = crypt(operation: CCOperation(kCCEncrypt), input: Array(plain), key: Array(deriveKey(password: password))) else { return nil }
        return Data("v10".utf8) + body
    }

    private static func crypt(operation: CCOperation, input: [UInt8], key: [UInt8]) -> Data? {
        var out = [UInt8](repeating: 0, count: input.count + kCCBlockSizeAES128)
        var moved = 0
        let status = CCCrypt(
            operation, CCAlgorithm(kCCAlgorithmAES), CCOptions(kCCOptionPKCS7Padding),
            key, key.count, iv, input, input.count, &out, out.count, &moved
        )
        guard status == kCCSuccess else { return nil }
        return Data(out.prefix(moved))
    }
}

public struct SecretsKeyStore: Sendable {
    public static let service = "com.vesper.mac"
    /// The account prefix; the full account names the data directory, so a key made for one
    /// directory (a test run, VESPER_USER_DATA_DIR) is never used for, and never pre-empts the
    /// migration of, another.
    public static let accountPrefix = "secrets-key:"

    /// `secrets-key:<absolute data directory path>`.
    public static func account(for dataDirectory: URL) -> String {
        accountPrefix + dataDirectory.standardizedFileURL.resolvingSymlinksInPath().path
    }

    var account: String { Self.account(for: dataDirectory) }
    /// The Keychain item Chromium's safeStorage keeps its password in, for the Electron app.
    public static let legacyService = "vesper-desktop Safe Storage"
    public static let legacyAccount = "vesper-desktop Key"

    let keychain: KeychainStore
    let dataDirectory: URL

    public init(dataDirectory: URL, keychain: KeychainStore = SystemKeychain()) {
        self.dataDirectory = dataDirectory
        self.keychain = keychain
    }

    /// Throws unless `key` is base64 text that decodes to 32 bytes. Returns it trimmed.
    public static func validate(_ key: String) throws -> String {
        let trimmed = key.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.range(of: #"^[A-Za-z0-9+/=]+\z"#, options: .regularExpression) != nil,
              trimmed.utf16.count % 4 == 0, let decoded = Data(base64Encoded: trimmed), decoded.count == 32
        else { throw SecretsKeyError.invalidFormat }
        return trimmed
    }

    /// The key: our Keychain item, else the Electron file migrated into it, else a new random one.
    public func load() throws -> String {
        if let data = try keychain.read(service: Self.service, account: account) {
            // The item exists: never replace it by migrating or generating (that would orphan the
            // encrypted secrets). secrets-key.enc is deliberately left in place: the Electron app
            // still reads it as its fallback.
            guard let text = String(data: data, encoding: .utf8), let valid = try? Self.validate(text) else {
                throw SecretsKeyError.storedKeyInvalid
            }
            return valid
        }
        if let migrated = try migrateLegacyFile() {
            try keychain.write(service: Self.service, account: account, data: Data(migrated.utf8))
            return migrated
        }
        let fresh = try Self.generate()
        try keychain.write(service: Self.service, account: account, data: Data(fresh.utf8))
        return fresh
    }

    /// Replaces the stored key (after an import brings its own).
    public func save(_ key: String) throws -> String {
        let valid = try Self.validate(key)
        try keychain.write(service: Self.service, account: account, data: Data(valid.utf8))
        return valid
    }

    public static func generate() throws -> String {
        var bytes = [UInt8](repeating: 0, count: 32)
        guard SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes) == errSecSuccess else { throw SecretsKeyError.randomFailed }
        return Data(bytes).base64EncodedString()
    }

    var legacyFileURL: URL { dataDirectory.appendingPathComponent("secrets-key.enc") }

    /// Decrypts `<dataDir>/secrets-key.enc`, or nil when it doesn't exist. Throws if it exists but
    /// can't be decrypted: generating a new key then would orphan every encrypted secret.
    func migrateLegacyFile() throws -> String? {
        guard let encrypted = try? Data(contentsOf: legacyFileURL) else { return nil }
        guard let password = try keychain.read(service: Self.legacyService, account: Self.legacyAccount),
              let plain = SafeStorageCrypto.decryptV10(encrypted, password: password),
              let text = String(data: plain, encoding: .utf8)
        else { throw SecretsKeyError.decryptFailed }
        return try Self.validate(text)
    }
}
