import Foundation
import VesperCore

private struct MigrateDeviceTokenExchangeRequest: Sendable, Encodable {
    let login: String
    let password: String
    let device_name: String
    let platform: String
}

private struct MigrateDeviceTokenExchangeResponse: Sendable, Decodable {
    let device_id: String
    let device_name: String
    let platform: String
    let device_token: String
    let login: String
}

private struct MigrateRemoteAuthStatusResponse: Sendable, Decodable {
    let claimed: Bool
    let password_set: Bool
    let signed_in: Bool
    let login: String
}

private struct MigratePreflightBeginReq: Sendable, Encodable {
    let source_schema_version: Int64
    let key_fingerprint: String
    let replace: Bool
    let drop_secrets: Bool
    let expected_blobs: UInt64
    let expected_tables: Int
    let dry_run: Bool
}

private struct MigratePreflightBeginResp: Sendable, Decodable {
    let session_id: String
    let target_schema_version: Int64
    let key_configured: Bool
    let replace: Bool
    let handover_required: Bool?
}

private struct MigrateRuntimeMetadataFile: Sendable, Decodable {
    let databaseUrl: String?
}

private struct InstanceMigrateError: LocalizedError, Sendable {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
}

private final class MigratePipeAccumulator: @unchecked Sendable {
    private let lock = NSLock()
    private var buffer = Data()
    private var linePartial = ""
    private let onLine: @Sendable (String) -> Void

    init(onLine: @escaping @Sendable (String) -> Void) {
        self.onLine = onLine
    }

    func append(_ chunk: Data) {
        guard !chunk.isEmpty else { return }
        var emitted: [String] = []
        lock.lock()
        buffer.append(chunk)
        linePartial.append(String(decoding: chunk, as: UTF8.self))
        while let nl = linePartial.firstIndex(of: "\n") {
            let line = String(linePartial[..<nl]).trimmingCharacters(in: CharacterSet(charactersIn: "\r"))
            linePartial.removeSubrange(...nl)
            if !line.isEmpty { emitted.append(line) }
        }
        lock.unlock()
        for line in emitted { onLine(line) }
    }

    func finish() -> String {
        var trailing: String?
        let fullText: String
        lock.lock()
        let rem = linePartial.trimmingCharacters(in: .whitespacesAndNewlines)
        if !rem.isEmpty { trailing = rem }
        linePartial = ""
        fullText = String(decoding: buffer, as: UTF8.self)
        lock.unlock()
        if let trailing { onLine(trailing) }
        return fullText
    }
}

/// Non-UI instance migration controller owned by VesperHost and driven over IPC by GPUI
/// Settings → Backups → Restore & migrate.
@MainActor
final class InstanceMigrateBridge {
    static let shared = InstanceMigrateBridge()
    static let minHandoverPassphraseLength = 12
    static let handoverPassphraseEnv = "VESPER_MIGRATE_HANDOVER_PASSPHRASE"

    private var stage = "idle"
    private var headline = ""
    private var logLines: [String] = []
    private var errorMessage: String?
    private var switched = false
    private var restartRequired = false
    private var activeProcess: Process?
    private var resolvedToken: String?
    private var resolvedDeviceId: String?
    private var resolvedDeviceName: String?
    private var resolvedBaseURL: URL?
    private var profileName = ""
    private var replaceExisting = false
    private var preSyncBlobsFirst = true
    private var handoverPassphrase = ""
    private var emitHandler: (@MainActor ([String: Any]) -> Void) = { DesktopHost.emit($0) }

    private var isScratchRun: Bool {
        !(ProcessInfo.processInfo.environment["VESPER_USER_DATA_DIR"] ?? "").isEmpty
    }

    private func stateFileURL(dataDirectory: URL) -> URL {
        dataDirectory.appendingPathComponent("migrate-cutover-state.json")
    }

    private func publish(dataDirectory: URL) {
        var payload: [String: Any] = [
            "stage": stage,
            "headline": headline,
            "logs": Array(logLines.suffix(80)),
            "hasCheckpoint": FileManager.default.fileExists(atPath: stateFileURL(dataDirectory: dataDirectory).path),
            "switched": switched,
            "restartRequired": restartRequired,
            "canSwitch": resolvedBaseURL != nil && !(resolvedToken ?? "").isEmpty,
        ]
        if let errorMessage, !errorMessage.isEmpty {
            payload["error"] = errorMessage
        }
        emitHandler(["migrateEvent": payload])
    }

    func handleIPC(
        _ request: [String: Any],
        dataDirectory: URL,
        services: Services?,
        emit: @escaping @MainActor ([String: Any]) -> Void = { DesktopHost.emit($0) }
    ) {
        emitHandler = emit
        let op = request["op"] as? String ?? ""
        switch op {
        case "status":
            publish(dataDirectory: dataDirectory)

        case "cancel":
            if let proc = activeProcess, proc.isRunning { proc.terminate() }
            activeProcess = nil
            if ["preflight", "phase_a", "phase_b"].contains(stage) {
                stage = "failed"
                errorMessage = "Migration cancelled. Your checkpoint stays saved."
                headline = "Migration cancelled."
            }
            publish(dataDirectory: dataDirectory)

        case "clearCheckpoint":
            try? FileManager.default.removeItem(at: stateFileURL(dataDirectory: dataDirectory))
            publish(dataDirectory: dataDirectory)

        case "switchProfile":
            Task { @MainActor in
                await switchToRemoteServerProfile(dataDirectory: dataDirectory)
            }

        case "rollback":
            Task { @MainActor in
                await rollbackToEmbeddedLocalMac(dataDirectory: dataDirectory)
            }

        case "start":
            if ["preflight", "phase_a", "phase_b"].contains(stage) {
                publish(dataDirectory: dataDirectory)
                return
            }
            let remoteRaw = (request["remoteUrl"] as? String ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            let authMode = request["authMode"] as? String ?? "password"
            let ownerLogin = request["ownerLogin"] as? String ?? ""
            let ownerPassword = request["ownerPassword"] as? String ?? ""
            let pastedToken = request["pastedToken"] as? String ?? ""
            let passphrase = request["handoverPassphrase"] as? String ?? ""
            profileName = request["profileName"] as? String ?? ""
            replaceExisting = request["replaceExisting"] as? Bool ?? false
            preSyncBlobsFirst = request["preSyncBlobsFirst"] as? Bool ?? true
            handoverPassphrase = passphrase

            Task { @MainActor in
                await startMigration(
                    remoteURLText: remoteRaw,
                    authMode: authMode,
                    ownerLogin: ownerLogin,
                    ownerPassword: ownerPassword,
                    pastedToken: pastedToken,
                    dataDirectory: dataDirectory
                )
            }

        default:
            errorMessage = "Unknown migrate action."
            publish(dataDirectory: dataDirectory)
        }
    }

    static func normalizedRemoteURL(_ raw: String) -> URL? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
              var comps = URLComponents(string: trimmed),
              let scheme = comps.scheme?.lowercased(),
              scheme == "https" || scheme == "http",
              let host = comps.host?.lowercased(),
              !host.isEmpty,
              comps.user == nil,
              comps.password == nil,
              comps.query == nil,
              comps.fragment == nil
        else {
            return nil
        }
        let isLoopback = host == "127.0.0.1" || host == "localhost" || host == "::1"
        if scheme == "http" && !isLoopback && !host.hasSuffix(".ts.net") { return nil }
        while comps.path.count > 1 && comps.path.hasSuffix("/") { comps.path.removeLast() }
        if comps.path == "/" { comps.path = "" }
        return comps.url
    }

    private func startMigration(
        remoteURLText: String,
        authMode: String,
        ownerLogin: String,
        ownerPassword: String,
        pastedToken: String,
        dataDirectory: URL
    ) async {
        errorMessage = nil
        switched = false
        restartRequired = false

        guard let baseURL = Self.normalizedRemoteURL(remoteURLText) else {
            stage = "failed"
            errorMessage = "Enter a valid https:// remote server URL (e.g. https://vesper.tailnet.ts.net)."
            publish(dataDirectory: dataDirectory)
            return
        }
        if handoverPassphrase.trimmingCharacters(in: .whitespacesAndNewlines).count < Self.minHandoverPassphraseLength {
            stage = "failed"
            errorMessage = "Handover passphrase must be at least \(Self.minHandoverPassphraseLength) characters."
            publish(dataDirectory: dataDirectory)
            return
        }
        guard let resources = BundledResources.locate().flatMap({ BundledResources.resolve(baseDir: $0) }) else {
            stage = "failed"
            errorMessage = "The bundled Vesper CLI binary isn't available in this build."
            publish(dataDirectory: dataDirectory)
            return
        }

        resolvedBaseURL = baseURL
        logLines.removeAll()
        stage = "preflight"
        headline = "Checking remote server health and owner credentials…"
        publish(dataDirectory: dataDirectory)

        do {
            let session = Self.makeEphemeralSession()
            appendLog("Preflight: probing \(baseURL.absoluteString)/api/v1/health…", dataDirectory: dataDirectory)
            try await verifyRemoteHealth(baseURL: baseURL, session: session)

            let token: String
            if authMode == "token" {
                let candidate = pastedToken.trimmingCharacters(in: .whitespacesAndNewlines)
                appendLog("Verifying owner vcd_ device token…", dataDirectory: dataDirectory)
                try await verifyBearerToken(baseURL: baseURL, token: candidate, session: session)
                token = candidate
                resolvedDeviceId = "migrated-\(UUID().uuidString.lowercased().prefix(8))"
                resolvedDeviceName = Host.current().localizedName ?? "Vesper Mac"
            } else {
                appendLog("Exchanging owner credentials for revocable vcd_ device token…", dataDirectory: dataDirectory)
                let exchanged = try await exchangeOwnerDeviceToken(
                    baseURL: baseURL,
                    login: ownerLogin,
                    password: ownerPassword,
                    session: session
                )
                token = exchanged.device_token
                resolvedDeviceId = exchanged.device_id
                resolvedDeviceName = exchanged.device_name
            }
            resolvedToken = token

            appendLog("Verifying target schema and workspace migration readiness…", dataDirectory: dataDirectory)
            let preflight = try await runRemoteBeginPreflight(baseURL: baseURL, token: token, session: session)
            appendLog("Target server ready (schema v\(preflight.target_schema_version), SECRETS_KEY configured: \(preflight.key_configured ? "yes" : "no")).", dataDirectory: dataDirectory)

            let env = buildSubprocessEnvironment(resources: resources, token: token, dataDirectory: dataDirectory)
            let statePath = stateFileURL(dataDirectory: dataDirectory).path

            if preSyncBlobsFirst {
                stage = "phase_a"
                headline = "Phase A: Pre-syncing content-addressed blobs online (local Vesper stays live)…"
                publish(dataDirectory: dataDirectory)
                var args = [
                    "migrate", "--to", baseURL.absoluteString,
                    "--state-file", statePath, "--blobs-only",
                    "--passphrase-env", Self.handoverPassphraseEnv,
                ]
                if replaceExisting { args.append("--replace") }
                try await runMigrateSubprocess(executable: resources.vesperBin, arguments: args, environment: env, dataDirectory: dataDirectory)
            }

            stage = "phase_b"
            headline = "Phase B: Exporting consistent Postgres catalog snapshot & committing cutover…"
            publish(dataDirectory: dataDirectory)
            var args = [
                "migrate", "--to", baseURL.absoluteString,
                "--state-file", statePath,
                "--passphrase-env", Self.handoverPassphraseEnv,
            ]
            if replaceExisting { args.append("--replace") }
            try await runMigrateSubprocess(executable: resources.vesperBin, arguments: args, environment: env, dataDirectory: dataDirectory)

            stage = "completed"
            headline = "Instance migrated and verified on \(baseURL.host ?? baseURL.absoluteString)."
            publish(dataDirectory: dataDirectory)
        } catch {
            let msg = (error as? InstanceMigrateError)?.message ?? error.localizedDescription
            stage = "failed"
            errorMessage = msg
            headline = "Migration paused — your checkpoint is saved and can be resumed."
            appendLog("Error: \(msg)", dataDirectory: dataDirectory)
        }
    }

    private func switchToRemoteServerProfile(dataDirectory: URL) async {
        errorMessage = nil
        guard let baseURL = resolvedBaseURL, let token = resolvedToken, !token.isEmpty else {
            errorMessage = "Missing verified remote server credentials."
            publish(dataDirectory: dataDirectory)
            return
        }
        let hostLabel = baseURL.host ?? "Remote Vesper"
        let trimmedName = profileName.trimmingCharacters(in: .whitespacesAndNewlines)
        let displayName = trimmedName.isEmpty ? hostLabel : trimmedName
        let sanitizedHost = hostLabel.replacingOccurrences(of: #"[^a-zA-Z0-9._-]"#, with: "-", options: .regularExpression)
        let profileId = "remote-\(sanitizedHost)"
        let deviceId = resolvedDeviceId ?? "owner-\(sanitizedHost)"
        let deviceName = resolvedDeviceName ?? (Host.current().localizedName ?? "Vesper Mac")
        let tailscaleHosts = hostLabel.hasSuffix(".ts.net") ? [hostLabel] : []

        do {
            try MacServerProfilesController.shared.saveBearerToken(token, for: profileId, dataDirectory: dataDirectory)
            if !isScratchRun {
                let keychain = SystemKeychain()
                let tokenData = Data(token.utf8)
                try? keychain.write(service: SecretsKeyStore.service, account: "server-profile-token:\(profileId)", data: tokenData)
                try? keychain.write(service: SecretsKeyStore.service, account: "device-token:\(deviceId)", data: tokenData)
            }
            let store = MacServerProfilesController.shared.store(dataDirectory: dataDirectory)
            var remoteProfile = crProfileRemoteAuthenticated(
                id: profileId, name: displayName, url: baseURL.absoluteString,
                deviceId: deviceId, deviceName: deviceName, tailscaleHosts: tailscaleHosts,
                contributeLocalRunner: false, runnerAcOnly: true
            )
            remoteProfile.updatedAtMs = Int64((Date().timeIntervalSince1970 * 1000.0).rounded())
            try store.upsertProfile(remoteProfile, setActive: true)
            AppStateFile.update(dataDirectory: dataDirectory) { state in
                state["activeServerProfileId"] = profileId
                state["lastMigratedRemoteURL"] = baseURL.absoluteString
            }
            switched = true
            restartRequired = true
            headline = "Switched active profile to \(displayName). Restart Vesper to apply."
            publish(dataDirectory: dataDirectory)
        } catch {
            errorMessage = error.localizedDescription
            publish(dataDirectory: dataDirectory)
        }
    }

    private func rollbackToEmbeddedLocalMac(dataDirectory: URL) async {
        errorMessage = nil
        do {
            let store = MacServerProfilesController.shared.store(dataDirectory: dataDirectory)
            if let embedded = store.profiles.first(where: { $0.kind == .embeddedMac }) {
                _ = try store.selectProfile(id: embedded.id)
            }
            AppStateFile.update(dataDirectory: dataDirectory) { state in
                state["activeServerProfileId"] = "local"
            }
            switched = false
            restartRequired = true
            headline = "Switched back to Embedded Local Mac. Restart Vesper to apply."
            publish(dataDirectory: dataDirectory)
        } catch {
            errorMessage = error.localizedDescription
            publish(dataDirectory: dataDirectory)
        }
    }

    private static func makeEphemeralSession() -> URLSession {
        let cfg = URLSessionConfiguration.ephemeral
        cfg.httpShouldSetCookies = false
        cfg.httpCookieStorage = nil
        cfg.timeoutIntervalForRequest = 20
        return URLSession(configuration: cfg)
    }

    private func verifyRemoteHealth(baseURL: URL, session: URLSession) async throws {
        guard let url = URL(string: "\(baseURL.absoluteString)/api/v1/health") else {
            throw InstanceMigrateError("Invalid remote health URL.")
        }
        let (data, resp) = try await session.data(for: URLRequest(url: url, timeoutInterval: 15))
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            let code = (resp as? HTTPURLResponse)?.statusCode ?? 0
            throw InstanceMigrateError(Self.extractServerError(data: data, status: code, fallback: "Remote health check failed."))
        }
    }

    private func exchangeOwnerDeviceToken(
        baseURL: URL,
        login: String,
        password: String,
        session: URLSession
    ) async throws -> MigrateDeviceTokenExchangeResponse {
        guard let url = URL(string: "\(baseURL.absoluteString)/api/v1/auth/device-token") else {
            throw InstanceMigrateError("Invalid remote auth endpoint URL.")
        }
        let payload = MigrateDeviceTokenExchangeRequest(
            login: login.trimmingCharacters(in: .whitespacesAndNewlines),
            password: password,
            device_name: Host.current().localizedName ?? "Vesper Mac",
            platform: "desktop-owner"
        )
        var req = URLRequest(url: url, timeoutInterval: 20)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        req.httpBody = try JSONEncoder().encode(payload)
        let (data, resp) = try await session.data(for: req)
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            let code = (resp as? HTTPURLResponse)?.statusCode ?? 0
            throw InstanceMigrateError(Self.extractServerError(data: data, status: code, fallback: "Owner username or password was rejected by the remote server."))
        }
        return try JSONDecoder().decode(MigrateDeviceTokenExchangeResponse.self, from: data)
    }

    private func verifyBearerToken(baseURL: URL, token: String, session: URLSession) async throws {
        guard let url = URL(string: "\(baseURL.absoluteString)/api/v1/auth/status") else {
            throw InstanceMigrateError("Invalid remote auth status URL.")
        }
        var req = URLRequest(url: url, timeoutInterval: 15)
        req.httpMethod = "GET"
        req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        let (data, resp) = try await session.data(for: req)
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            let code = (resp as? HTTPURLResponse)?.statusCode ?? 0
            throw InstanceMigrateError(Self.extractServerError(data: data, status: code, fallback: "Could not verify owner token on remote server."))
        }
        let status = try? JSONDecoder().decode(MigrateRemoteAuthStatusResponse.self, from: data)
        if status?.signed_in != true {
            throw InstanceMigrateError("The provided vcd_ token is invalid, revoked, or lacks owner scope.")
        }
    }

    private func runRemoteBeginPreflight(
        baseURL: URL,
        token: String,
        session: URLSession
    ) async throws -> MigratePreflightBeginResp {
        guard let url = URL(string: "\(baseURL.absoluteString)/api/v1/instance/migrate/begin") else {
            throw InstanceMigrateError("Invalid remote migrate preflight URL.")
        }
        let payload = MigratePreflightBeginReq(
            source_schema_version: 0, key_fingerprint: "", replace: replaceExisting,
            drop_secrets: false, expected_blobs: 0, expected_tables: 0, dry_run: true
        )
        var req = URLRequest(url: url, timeoutInterval: 20)
        req.httpMethod = "POST"
        req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.httpBody = try JSONEncoder().encode(payload)
        let (data, resp) = try await session.data(for: req)
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            let code = (resp as? HTTPURLResponse)?.statusCode ?? 0
            throw InstanceMigrateError(Self.extractServerError(data: data, status: code, fallback: "Migration preflight check failed."))
        }
        return try JSONDecoder().decode(MigratePreflightBeginResp.self, from: data)
    }

    private func buildSubprocessEnvironment(
        resources: BundledResources,
        token: String,
        dataDirectory: URL
    ) -> [String: String] {
        var env = ProcessInfo.processInfo.environment
        env["VESPER_MIGRATE_TOKEN"] = token
        env[Self.handoverPassphraseEnv] = handoverPassphrase.trimmingCharacters(in: .whitespacesAndNewlines)
        env["VESPER_APP_DATA_DIR"] = dataDirectory.path
        env["BLOB_DIR"] = dataDirectory.appendingPathComponent("blobs").path
        env["VESPER_POSTGRES_BIN_DIR"] = resources.postgresBinDir.path
        if isScratchRun {
            if let scratchKey = env["VESPER_SCRATCH_SECRETS_KEY"], !scratchKey.isEmpty {
                env["SECRETS_KEY"] = scratchKey
            }
        } else if let key = try? SecretsKeyStore(dataDirectory: dataDirectory).load(), !key.isEmpty {
            env["SECRETS_KEY"] = key
        }
        let runtimePath = dataDirectory.appendingPathComponent("runtime.json")
        if let raw = try? Data(contentsOf: runtimePath),
           let runtime = try? JSONDecoder().decode(MigrateRuntimeMetadataFile.self, from: raw),
           let dbURL = runtime.databaseUrl?.trimmingCharacters(in: .whitespacesAndNewlines),
           !dbURL.isEmpty {
            env["DATABASE_URL"] = dbURL
        }
        return env
    }

    private func runMigrateSubprocess(
        executable: URL,
        arguments: [String],
        environment: [String: String],
        dataDirectory: URL
    ) async throws {
        let process = Process()
        process.executableURL = executable
        process.arguments = arguments
        process.environment = environment
        let stdoutPipe = Pipe()
        let stderrPipe = Pipe()
        process.standardOutput = stdoutPipe
        process.standardError = stderrPipe
        let forwardLine: @Sendable (String) -> Void = { [weak self] line in
            Task { @MainActor [weak self] in
                guard let self else { return }
                self.appendLog(line, dataDirectory: dataDirectory)
                if line.hasPrefix("Phase A:") {
                    self.stage = "phase_a"
                    self.headline = line
                } else if line.hasPrefix("Phase B:") || line.hasPrefix("Committing staged catalog") {
                    self.stage = "phase_b"
                    self.headline = line
                }
            }
        }
        let outAcc = MigratePipeAccumulator(onLine: forwardLine)
        let errAcc = MigratePipeAccumulator(onLine: forwardLine)
        stdoutPipe.fileHandleForReading.readabilityHandler = { outAcc.append($0.availableData) }
        stderrPipe.fileHandleForReading.readabilityHandler = { errAcc.append($0.availableData) }

        activeProcess = process
        defer { activeProcess = nil }

        let exitCode: Int32 = try await withCheckedThrowingContinuation { cont in
            process.terminationHandler = { proc in
                stdoutPipe.fileHandleForReading.readabilityHandler = nil
                stderrPipe.fileHandleForReading.readabilityHandler = nil
                outAcc.append(stdoutPipe.fileHandleForReading.readDataToEndOfFile())
                errAcc.append(stderrPipe.fileHandleForReading.readDataToEndOfFile())
                cont.resume(returning: proc.terminationStatus)
            }
            do {
                try process.run()
            } catch {
                stdoutPipe.fileHandleForReading.readabilityHandler = nil
                stderrPipe.fileHandleForReading.readabilityHandler = nil
                cont.resume(throwing: InstanceMigrateError("Couldn't launch vesper migrate: \(error.localizedDescription)"))
            }
        }
        let fullOut = outAcc.finish()
        let fullErr = errAcc.finish()
        guard exitCode == 0 else {
            let extracted = shSetBackupImportExtractCliError(
                stdout: fullOut, stderr: fullErr,
                fallback: "vesper migrate exited with status \(exitCode)."
            )
            throw InstanceMigrateError(extracted)
        }
    }

    private func appendLog(_ line: String, dataDirectory: URL) {
        logLines.append(line)
        if logLines.count > 250 { logLines.removeFirst(logLines.count - 250) }
        publish(dataDirectory: dataDirectory)
    }

    private static func extractServerError(data: Data, status: Int, fallback: String) -> String {
        if let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
            if let msg = obj["message"] as? String, !msg.isEmpty { return msg }
            if let errObj = obj["error"] as? [String: Any],
               let msg = errObj["message"] as? String, !msg.isEmpty { return msg }
            if let errStr = obj["error"] as? String, !errStr.isEmpty { return errStr }
        }
        return status > 0 ? "\(fallback) (HTTP \(status))" : fallback
    }
}
