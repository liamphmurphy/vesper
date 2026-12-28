import Foundation
import Security
import VesperCore

protocol ProfileKeychainVault: Sendable {
    func read(service: String, account: String) throws -> Data?
    func write(service: String, account: String, data: Data) throws
    func delete(service: String, account: String)
}

struct SystemProfileKeychainVault: ProfileKeychainVault {
    func read(service: String, account: String) throws -> Data? {
        try SystemKeychain().read(service: service, account: account)
    }

    func write(service: String, account: String, data: Data) throws {
        try SystemKeychain().write(service: service, account: account, data: data)
    }

    func delete(service: String, account: String) {
        let dpQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecUseDataProtectionKeychain as String: true,
        ]
        _ = SecItemDelete(dpQuery as CFDictionary)

        let legacyQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        _ = SecItemDelete(legacyQuery as CFDictionary)
    }
}

/// Shared macOS server profile store and Keychain token bridge owned by VesperHost.
/// GPUI reads and renders profiles directly from `profiles.sqlite` and routes macOS
/// Keychain writes, endpoint activation checks, and contributed-runner changes here.
@MainActor
final class MacServerProfilesController {
    static let shared = MacServerProfilesController()

    static let keychainService = "com.vesper.desktop.server-profiles"
    static let legacyMigrateAccountPrefix = "server-profile-token:"

    private let keychain: any ProfileKeychainVault
    private let isScratchRunOverride: Bool?
    private var cachedStores: [String: VesperStore] = [:]
    private var scratchTokensByDir: [String: [String: String]] = [:]

    init(
        keychain: any ProfileKeychainVault = SystemProfileKeychainVault(),
        isScratchRunOverride: Bool? = nil
    ) {
        self.keychain = keychain
        self.isScratchRunOverride = isScratchRunOverride
    }

    private var isScratchRun: Bool {
        if let override = isScratchRunOverride { return override }
        return !(ProcessInfo.processInfo.environment["VESPER_USER_DATA_DIR"] ?? "").isEmpty
    }

    func store(dataDirectory: URL, fallbackEmbeddedURL: String? = nil) -> VesperStore {
        let cacheDir = dataDirectory.standardizedFileURL.appendingPathComponent("cache", isDirectory: true)
        try? FileManager.default.createDirectory(at: cacheDir, withIntermediateDirectories: true)
        let key = cacheDir.path
        if let existing = cachedStores[key] {
            existing.refreshState()
            seedEmbeddedProfileIfNeeded(in: existing, fallbackURL: fallbackEmbeddedURL)
            return existing
        }
        let created = VesperStore(storageDirectory: cacheDir, namespace: "local")
        seedEmbeddedProfileIfNeeded(in: created, fallbackURL: fallbackEmbeddedURL)
        cachedStores[key] = created
        return created
    }

    func seedEmbeddedProfileIfNeeded(in store: VesperStore, fallbackURL: String?) {
        let candidate = fallbackURL ?? "http://127.0.0.1:8080"
        let embeddedURL = crIsLoopbackUrl(rawUrl: candidate) ? candidate : "http://127.0.0.1:8080"
        if !store.profiles.contains(where: { $0.kind == .embeddedMac }) {
            let embedded = crProfileEmbeddedDefault(baseUrl: embeddedURL)
            let shouldActivate = store.activeProfile == nil
            _ = try? store.upsertProfile(embedded, setActive: shouldActivate)
        }
    }

    func saveBearerToken(_ token: String, for profileId: String, dataDirectory: URL) throws {
        guard !token.isEmpty else { return }
        if isScratchRun {
            var tokens = loadScratchTokens(dataDirectory: dataDirectory)
            tokens[profileId] = token
            persistScratchTokens(tokens, dataDirectory: dataDirectory)
            return
        }
        try keychain.write(
            service: Self.keychainService,
            account: profileId,
            data: Data(token.utf8)
        )
    }

    func loadBearerToken(for profileId: String, dataDirectory: URL) -> String? {
        if isScratchRun {
            return loadScratchTokens(dataDirectory: dataDirectory)[profileId]
        }
        if let data = try? keychain.read(service: Self.keychainService, account: profileId),
           let token = String(data: data, encoding: .utf8),
           !token.isEmpty
        {
            return token
        }
        let fallbackAccount = "\(Self.legacyMigrateAccountPrefix)\(profileId)"
        if let data = try? keychain.read(service: SecretsKeyStore.service, account: fallbackAccount),
           let token = String(data: data, encoding: .utf8),
           !token.isEmpty
        {
            return token
        }
        return nil
    }

    func deleteBearerToken(for profileId: String, dataDirectory: URL) {
        if isScratchRun {
            var tokens = loadScratchTokens(dataDirectory: dataDirectory)
            tokens.removeValue(forKey: profileId)
            persistScratchTokens(tokens, dataDirectory: dataDirectory)
            return
        }
        keychain.delete(service: Self.keychainService, account: profileId)
        keychain.delete(
            service: SecretsKeyStore.service,
            account: "\(Self.legacyMigrateAccountPrefix)\(profileId)"
        )
    }

    static func parseProfile(_ raw: [String: Any]) -> ServerProfile? {
        guard let id = raw["id"] as? String, !id.isEmpty,
              let name = raw["name"] as? String else { return nil }
        let kind: CrProfileKind = switch raw["kind"] as? String {
        case "embedded_mac": .embeddedMac
        case "paired_companion": .pairedCompanion
        default: .remoteServer
        }
        let authMode: CrProfileAuthMode = switch raw["auth_mode"] as? String {
        case "no_auth": .noAuth
        case "cookie": .cookie
        default: .bearer
        }
        return ServerProfile(
            id: id,
            name: name,
            kind: kind,
            authMode: authMode,
            url: raw["url"] as? String ?? "",
            lanHosts: raw["lan_hosts"] as? [String] ?? [],
            tailscaleHosts: raw["tailscale_hosts"] as? [String] ?? [],
            port: UInt16(clamping: raw["port"] as? Int ?? 0),
            bonjourService: raw["bonjour_service"] as? String,
            tlsPinSha256: raw["tls_pin_sha256"] as? String,
            deviceId: raw["device_id"] as? String,
            deviceName: raw["device_name"] as? String,
            contributeLocalRunner: raw["contribute_local_runner"] as? Bool ?? false,
            runnerAcOnly: raw["runner_ac_only"] as? Bool ?? true,
            updatedAtMs: Int64(raw["updated_at_ms"] as? Int64 ?? Int64((Date().timeIntervalSince1970 * 1000.0).rounded()))
        )
    }

    func handleIPC(
        _ request: [String: Any],
        dataDirectory: URL,
        services: Services?,
        emit: @escaping @MainActor ([String: Any]) -> Void = { DesktopHost.emit($0) }
    ) {
        let op = request["op"] as? String ?? ""
        let store = store(dataDirectory: dataDirectory, fallbackEmbeddedURL: services?.connection?.baseURL.absoluteString)

        switch op {
        case "save":
            guard let rawProfile = request["profile"] as? [String: Any],
                  let profile = Self.parseProfile(rawProfile) else {
                emit(["profileEvent": ["op": op, "ok": false, "error": "Invalid server profile payload."]])
                return
            }
            let token = request["token"] as? String ?? ""
            let setActive = request["setActive"] as? Bool ?? true
            do {
                try crValidateProfile(profile: profile)
                if !token.isEmpty {
                    try saveBearerToken(token, for: profile.id, dataDirectory: dataDirectory)
                }
                _ = try store.upsertProfile(profile, setActive: setActive)
                var restartRequired = setActive
                if setActive,
                   let services,
                   services.connection == nil,
                   profile.kind != .embeddedMac,
                   !token.isEmpty,
                   let url = DesktopHost.endpoint(profile)
                {
                    services.connect(url: url, auth: .bearer(token), profile: profile)
                    restartRequired = false
                }
                emit([
                    "profileEvent": [
                        "op": op,
                        "ok": true,
                        "id": profile.id,
                        "restartRequired": restartRequired,
                        "message": "Connected profile “\(profile.name)”.",
                    ]
                ])
            } catch {
                emit(["profileEvent": ["op": op, "ok": false, "error": error.localizedDescription]])
            }

        case "runner":
            guard let id = request["id"] as? String,
                  var profile = store.profiles.first(where: { $0.id == id }) else {
                emit(["profileEvent": ["op": op, "ok": false, "error": "Server profile not found."]])
                return
            }
            let contribute = request["contribute"] as? Bool ?? profile.contributeLocalRunner
            let acOnly = request["acOnly"] as? Bool ?? profile.runnerAcOnly
            profile.contributeLocalRunner = contribute
            profile.runnerAcOnly = acOnly
            profile.updatedAtMs = Int64((Date().timeIntervalSince1970 * 1000.0).rounded())
            do {
                try crValidateProfile(profile: profile)
                let isCurrent = store.activeProfile?.id == profile.id
                _ = try store.upsertProfile(profile, setActive: isCurrent)
                let updated = profile
                let message = contribute
                    ? "Local runner contribution enabled\(acOnly ? " (AC power only)" : "")."
                    : "Local runner contribution paused for \(updated.name)."
                if isCurrent, let services {
                    services.updateActiveRemoteProfileMetadata(updated)
                    Task { @MainActor in
                        await services.updateContributedRunnerSettings(profile: updated)
                        DesktopPreferences.publish(services.preferences, services: services)
                        emit(["profileEvent": ["op": op, "ok": true, "id": updated.id, "message": message]])
                    }
                } else {
                    emit(["profileEvent": ["op": op, "ok": true, "id": updated.id, "message": message]])
                }
            } catch {
                emit(["profileEvent": ["op": op, "ok": false, "error": error.localizedDescription]])
            }

        case "remove":
            guard let id = request["id"] as? String,
                  let profile = store.profiles.first(where: { $0.id == id }) else {
                emit(["profileEvent": ["op": op, "ok": false, "error": "Server profile not found."]])
                return
            }
            guard profile.kind != .embeddedMac else {
                emit(["profileEvent": ["op": op, "ok": false, "error": "The Embedded Local Mac profile cannot be removed."]])
                return
            }
            let wasActive = store.activeProfile?.id == profile.id
                || services?.activeRemoteProfile?.id == profile.id
                || services?.connection?.profileId == profile.id
            do {
                _ = try store.removeProfile(id: profile.id)
                deleteBearerToken(for: profile.id, dataDirectory: dataDirectory)
                if wasActive, let embedded = store.profiles.first(where: { $0.kind == .embeddedMac }) {
                    _ = try? store.selectProfile(id: embedded.id)
                }
                let message = wasActive
                    ? "Removed profile “\(profile.name)” and switched back to Embedded Local Mac."
                    : "Removed profile “\(profile.name)”."
                emit([
                    "profileEvent": [
                        "op": op,
                        "ok": true,
                        "id": profile.id,
                        "restartRequired": wasActive,
                        "message": message,
                    ]
                ])
            } catch {
                emit(["profileEvent": ["op": op, "ok": false, "error": error.localizedDescription]])
            }

        case "activate":
            guard let id = request["id"] as? String,
                  let profile = store.profiles.first(where: { $0.id == id }) else {
                emit(["profileEvent": ["op": op, "ok": false, "error": "Server profile not found."]])
                return
            }
            let previousProfileId = store.activeProfile?.id ?? services?.connection?.profileId
            if profile.kind == .embeddedMac {
                do {
                    _ = try store.selectProfile(id: profile.id)
                    emit([
                        "profileEvent": [
                            "op": op,
                            "ok": true,
                            "id": profile.id,
                            "restartRequired": true,
                            "message": "Switched active profile to Embedded Local Mac.",
                        ]
                    ])
                } catch {
                    emit(["profileEvent": ["op": op, "ok": false, "error": error.localizedDescription]])
                }
                return
            }

            guard let token = loadBearerToken(for: profile.id, dataDirectory: dataDirectory), !token.isEmpty else {
                emit([
                    "profileEvent": [
                        "op": op,
                        "ok": false,
                        "id": profile.id,
                        "error": "Saved device token is missing from Keychain. Re-add this server profile.",
                    ]
                ])
                return
            }

            Task { @MainActor in
                let candidates = crCandidateEndpointsForProfile(profile: profile, bonjourLanHosts: [])
                var winningURL: String?
                for candidate in candidates {
                    guard let candidateURL = URL(string: candidate.url) else { continue }
                    let client = makeRemoteAPIClient(baseURL: candidateURL, token: token, tlsPin: profile.tlsPinSha256)
                    if (try? await client.request("GET", "/api/v1/health", timeout: 6)) != nil {
                        winningURL = candidate.url
                        break
                    }
                }
                guard let winningURL else {
                    if let prev = previousProfileId, store.activeProfile?.id != prev {
                        _ = try? store.selectProfile(id: prev)
                    }
                    emit([
                        "profileEvent": [
                            "op": op,
                            "ok": false,
                            "id": profile.id,
                            "error": "Couldn't reach \(profile.name) on any configured endpoint; kept current server active.",
                        ]
                    ])
                    return
                }
                do {
                    let selected = try store.selectProfile(id: profile.id)
                    emit([
                        "profileEvent": [
                            "op": op,
                            "ok": true,
                            "id": selected.id,
                            "endpoint": winningURL,
                            "restartRequired": true,
                            "message": "Connected to \(selected.name) via \(winningURL).",
                        ]
                    ])
                } catch {
                    emit(["profileEvent": ["op": op, "ok": false, "id": profile.id, "error": error.localizedDescription]])
                }
            }

        default:
            emit(["profileEvent": ["op": op, "ok": false, "error": "Unknown server profile action."]])
        }
    }

    private func scratchFileURL(dataDirectory: URL) -> URL {
        dataDirectory.standardizedFileURL
            .appendingPathComponent("cache", isDirectory: true)
            .appendingPathComponent("profile-tokens-scratch.json", isDirectory: false)
    }

    private func loadScratchTokens(dataDirectory: URL) -> [String: String] {
        let key = dataDirectory.standardizedFileURL.path
        if let cached = scratchTokensByDir[key] {
            return cached
        }
        let url = scratchFileURL(dataDirectory: dataDirectory)
        if let data = try? Data(contentsOf: url),
           let decoded = try? JSONDecoder().decode([String: String].self, from: data)
        {
            scratchTokensByDir[key] = decoded
            return decoded
        }
        return [:]
    }

    private func persistScratchTokens(_ tokens: [String: String], dataDirectory: URL) {
        let key = dataDirectory.standardizedFileURL.path
        scratchTokensByDir[key] = tokens
        let url = scratchFileURL(dataDirectory: dataDirectory)
        try? FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        if let data = try? JSONEncoder().encode(tokens) {
            try? data.write(to: url, options: .atomic)
            try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
        }
    }
}

func makeRemoteAPIClient(baseURL: URL, token: String, tlsPin: String?) -> APIClient {
    makeRemoteAPIClient(baseURL: baseURL, auth: Connection.resolveAuth(for: token), tlsPin: tlsPin)
}
