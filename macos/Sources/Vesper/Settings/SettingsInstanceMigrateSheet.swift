import AppKit
import Foundation
import Observation
import SwiftUI
import VesperCore

// MARK: - Top-level Sendable Wire DTOs & Pipe Collector (Swift 6 Strict Concurrency)

private struct DeviceTokenExchangeRequest: Sendable, Encodable {
    let login: String
    let password: String
    let device_name: String
    let platform: String
}

private struct DeviceTokenExchangeResponse: Sendable, Decodable {
    let device_id: String
    let device_name: String
    let platform: String
    let device_token: String
    let login: String
}

private struct RemoteAuthStatusResponse: Sendable, Decodable {
    let claimed: Bool
    let password_set: Bool
    let signed_in: Bool
    let login: String
}

private struct MigratePreflightBeginRequest: Sendable, Encodable {
    let source_schema_version: Int64
    let key_fingerprint: String
    let replace: Bool
    let drop_secrets: Bool
    let expected_blobs: UInt64
    let expected_tables: Int
    let dry_run: Bool
}

private struct MigratePreflightBeginResponse: Sendable, Decodable {
    let session_id: String
    let target_schema_version: Int64
    let key_configured: Bool
    let replace: Bool
    let handover_required: Bool?
}

private struct LocalRuntimeMetadataFile: Sendable, Decodable {
    let databaseUrl: String?
}

private struct MigrateWizardError: LocalizedError, Sendable {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
}

private final class StreamingPipeAccumulator: @unchecked Sendable {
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
        let text = String(decoding: chunk, as: UTF8.self)
        linePartial.append(text)
        while let nl = linePartial.firstIndex(of: "\n") {
            let line = String(linePartial[..<nl]).trimmingCharacters(in: CharacterSet(charactersIn: "\r"))
            linePartial.removeSubrange(...nl)
            if !line.isEmpty {
                emitted.append(line)
            }
        }
        lock.unlock()
        for line in emitted {
            onLine(line)
        }
    }

    func finish() -> String {
        var trailing: String?
        let fullText: String
        lock.lock()
        let rem = linePartial.trimmingCharacters(in: .whitespacesAndNewlines)
        if !rem.isEmpty {
            trailing = rem
        }
        linePartial = ""
        fullText = String(decoding: buffer, as: UTF8.self)
        lock.unlock()
        if let trailing {
            onLine(trailing)
        }
        return fullText
    }
}

// MARK: - Settings Section Entry Point (Settings -> Backups)

struct SettingsInstanceMigrateSection: View {
    let aux: AuxWindows
    @State private var showingWizard = false

    var body: some View {
        Section {
            LabeledContent {
                Button("Move Instance to Remote Server…") {
                    showingWizard = true
                }
                .disabled(aux.app == nil)
            } label: {
                Text("Move this Mac's workspace to a remote server")
                Text("Streams your Postgres catalog, git bundles, wiki, images and sealed secrets resumably with content-SHA-256 deduplication to a Linux, NixOS or Tailscale Vesper server. Your local data folder stays untouched on this Mac for instant rollback.")
            }
        } header: {
            Text("Move to a remote Vesper server")
        }
        .sheet(isPresented: $showingWizard) {
            InstanceMigrateWizardSheet(aux: aux) {
                showingWizard = false
            }
        }
    }
}

// MARK: - Wizard ViewModel

@MainActor
@Observable
final class InstanceMigrateWizardModel {
    enum Step: Equatable {
        case configure
        case running
    }

    enum AuthInputMode: String, CaseIterable, Identifiable {
        case ownerPassword = "password"
        case ownerToken = "token"

        var id: String { rawValue }
    }

    enum RunStage: Equatable {
        case idle
        case preflight
        case phaseABlobs
        case phaseBCatalog
        case completed
        case failed(String)
    }

    var step: Step = .configure
    var remoteURLText = ""
    var profileName = ""
    var authMode: AuthInputMode = .ownerPassword
    var ownerLogin = ""
    var ownerPassword = ""
    var pastedToken = ""
    var replaceExisting = false
    var preSyncBlobsFirst = true

    /// Matches `MIN_PASSPHRASE_CHARS` in `vesper-dev`'s secrets envelope.
    static let minHandoverPassphraseLength = 12
    /// Env var the CLI reads the passphrase from (`--passphrase-env`); never argv.
    static let handoverPassphraseEnv = "VESPER_MIGRATE_HANDOVER_PASSPHRASE"

    var handoverPassphrase = ""
    var handoverPassphraseConfirm = ""
    var formError: String?

    var stage: RunStage = .idle
    var statusHeadline = ""
    var logLines: [String] = []
    var remoteSchemaVersion: Int64?
    var remoteKeyConfigured: Bool?
    var switchedToProfile = false
    var isSwitchingProfile = false
    var switchError: String?

    @ObservationIgnored var profilesController: MacServerProfilesController = .shared
    @ObservationIgnored private weak var aux: AuxWindows?
    @ObservationIgnored private var activeProcess: Process?
    @ObservationIgnored private var resolvedToken: String?
    @ObservationIgnored private var resolvedDeviceId: String?
    @ObservationIgnored private var resolvedDeviceName: String?
    @ObservationIgnored private var resolvedBaseURL: URL?

    init(aux: AuxWindows) {
        self.aux = aux
    }

    var dataDirectory: URL {
        aux?.app?.dataDirectory ?? StackController.defaultDataDirectory()
    }

    var stateFileURL: URL {
        dataDirectory.appendingPathComponent("migrate-cutover-state.json")
    }

    var hasSavedCheckpoint: Bool {
        FileManager.default.fileExists(atPath: stateFileURL.path)
    }

    var isWorking: Bool {
        switch stage {
        case .preflight, .phaseABlobs, .phaseBCatalog:
            return true
        case .idle, .completed, .failed:
            return false
        }
    }

    /// Why the handover passphrase can't be used yet, or nil when it can.
    var handoverPassphraseProblem: String? {
        let trimmed = handoverPassphrase.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.count < Self.minHandoverPassphraseLength {
            return "Use at least \(Self.minHandoverPassphraseLength) characters."
        }
        if handoverPassphrase != handoverPassphraseConfirm {
            return "The passphrases don't match."
        }
        return nil
    }

    var canStartCutover: Bool {
        guard normalizedRemoteURL() != nil, handoverPassphraseProblem == nil else { return false }
        switch authMode {
        case .ownerPassword:
            return !ownerLogin.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                && !ownerPassword.isEmpty
        case .ownerToken:
            let tok = pastedToken.trimmingCharacters(in: .whitespacesAndNewlines)
            return tok.hasPrefix("vcd_") && tok.count > 8
        }
    }

    func normalizedRemoteURL() -> URL? {
        let trimmed = remoteURLText.trimmingCharacters(in: .whitespacesAndNewlines)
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
        if scheme == "http" && !isLoopback && !host.hasSuffix(".ts.net") {
            return nil
        }
        while comps.path.count > 1 && comps.path.hasSuffix("/") {
            comps.path.removeLast()
        }
        if comps.path == "/" {
            comps.path = ""
        }
        return comps.url
    }

    func cancelRunningProcess() {
        if let proc = activeProcess, proc.isRunning {
            proc.terminate()
        }
        activeProcess = nil
    }

    func startMigration() async {
        formError = nil
        switchError = nil
        switchedToProfile = false

        guard let baseURL = normalizedRemoteURL() else {
            formError = "Enter a valid https:// remote server URL (e.g. https://vesper.tailnet.ts.net)."
            return
        }
        guard let resources = BundledResources.locate().flatMap({ BundledResources.resolve(baseDir: $0) }) else {
            formError = "The bundled Vesper CLI binary isn't available in this build."
            return
        }

        resolvedBaseURL = baseURL
        step = .running
        logLines.removeAll()
        stage = .preflight
        statusHeadline = "Checking remote server health and owner credentials…"

        do {
            let session = Self.makeEphemeralSession()

            // 1. Remote `/api/v1/health` preflight.
            appendLog("Preflight: probing \(baseURL.absoluteString)/api/v1/health…")
            try await verifyRemoteHealth(baseURL: baseURL, session: session)

            // 2. Authenticate (exchange owner password -> `vcd_` token, or verify pasted `vcd_` token).
            let token: String
            switch authMode {
            case .ownerPassword:
                appendLog("Exchanging owner credentials for revocable vcd_ device token…")
                let exchanged = try await exchangeOwnerDeviceToken(baseURL: baseURL, session: session)
                token = exchanged.device_token
                resolvedDeviceId = exchanged.device_id
                resolvedDeviceName = exchanged.device_name
            case .ownerToken:
                let candidate = pastedToken.trimmingCharacters(in: .whitespacesAndNewlines)
                appendLog("Verifying owner vcd_ device token…")
                try await verifyBearerToken(baseURL: baseURL, token: candidate, session: session)
                token = candidate
                resolvedDeviceId = "migrated-\(UUID().uuidString.lowercased().prefix(8))"
                resolvedDeviceName = Host.current().localizedName ?? "Vesper Mac"
            }
            resolvedToken = token

            // 3. Dry-run `/api/v1/instance/migrate/begin` preflight check.
            appendLog("Verifying target schema and workspace migration readiness…")
            let preflight = try await runRemoteBeginPreflight(baseURL: baseURL, token: token, session: session)
            remoteSchemaVersion = preflight.target_schema_version
            remoteKeyConfigured = preflight.key_configured
            appendLog("Target server ready (schema v\(preflight.target_schema_version), SECRETS_KEY configured: \(preflight.key_configured ? "yes" : "no")).")

            // 4. Spawn local `vesper migrate --to <url>` with `VESPER_MIGRATE_TOKEN` in environment (never CLI argv!).
            let env = buildSubprocessEnvironment(resources: resources, token: token)

            if preSyncBlobsFirst {
                stage = .phaseABlobs
                statusHeadline = "Phase A: Pre-syncing content-addressed blobs online (local Vesper stays live)…"
                var phaseAArgs = [
                    "migrate",
                    "--to", baseURL.absoluteString,
                    "--state-file", stateFileURL.path,
                    "--blobs-only",
                    "--passphrase-env", Self.handoverPassphraseEnv,
                ]
                if replaceExisting {
                    phaseAArgs.append("--replace")
                }
                try await runMigrateSubprocess(executable: resources.vesperBin, arguments: phaseAArgs, environment: env)
            }

            stage = .phaseBCatalog
            statusHeadline = "Phase B: Exporting consistent Postgres catalog snapshot & committing cutover…"
            var phaseBArgs = [
                "migrate",
                "--to", baseURL.absoluteString,
                "--state-file", stateFileURL.path,
                "--passphrase-env", Self.handoverPassphraseEnv,
            ]
            if replaceExisting {
                phaseBArgs.append("--replace")
            }
            try await runMigrateSubprocess(executable: resources.vesperBin, arguments: phaseBArgs, environment: env)

            stage = .completed
            statusHeadline = "Instance migrated and verified on \(baseURL.host ?? baseURL.absoluteString)."
        } catch {
            let msg = (error as? MigrateWizardError)?.message ?? error.localizedDescription
            stage = .failed(msg)
            statusHeadline = "Migration paused — your checkpoint is saved and can be resumed."
            appendLog("Error: \(msg)")
        }
    }

    func configureVerifiedTargetForTesting(
        baseURL: URL,
        token: String,
        deviceId: String? = nil,
        deviceName: String? = nil
    ) {
        resolvedBaseURL = baseURL
        resolvedToken = token
        resolvedDeviceId = deviceId
        resolvedDeviceName = deviceName
    }

    func switchToRemoteServerProfile() async {
        switchError = nil
        guard let baseURL = resolvedBaseURL,
              let token = resolvedToken,
              !token.isEmpty
        else {
            switchError = "Missing verified remote server credentials."
            return
        }

        isSwitchingProfile = true
        defer { isSwitchingProfile = false }

        let hostLabel = baseURL.host ?? "Remote Vesper"
        let trimmedName = profileName.trimmingCharacters(in: .whitespacesAndNewlines)
        let displayName = trimmedName.isEmpty ? hostLabel : trimmedName
        let sanitizedHost = hostLabel.replacingOccurrences(
            of: #"[^a-zA-Z0-9._-]"#,
            with: "-",
            options: .regularExpression
        )
        let profileId = "remote-\(sanitizedHost)"
        let deviceId = resolvedDeviceId ?? "owner-\(sanitizedHost)"
        let deviceName = resolvedDeviceName ?? (Host.current().localizedName ?? "Vesper Mac")
        let tailscaleHosts = hostLabel.hasSuffix(".ts.net") ? [hostLabel] : []

        do {
            try profilesController.saveBearerToken(token, for: profileId, dataDirectory: dataDirectory)
            if !AuxWindows.isScratchRun {
                let keychain = SystemKeychain()
                let tokenData = Data(token.utf8)
                try? keychain.write(
                    service: SecretsKeyStore.service,
                    account: "server-profile-token:\(profileId)",
                    data: tokenData
                )
                try? keychain.write(
                    service: SecretsKeyStore.service,
                    account: "device-token:\(deviceId)",
                    data: tokenData
                )
            }

            let profileStore = profilesController.store(dataDirectory: dataDirectory)
            var remoteProfile = crProfileRemoteAuthenticated(
                id: profileId,
                name: displayName,
                url: baseURL.absoluteString,
                deviceId: deviceId,
                deviceName: deviceName,
                tailscaleHosts: tailscaleHosts,
                contributeLocalRunner: false,
                runnerAcOnly: true
            )
            remoteProfile.updatedAtMs = Int64((Date().timeIntervalSince1970 * 1000.0).rounded())
            try profileStore.upsertProfile(remoteProfile, setActive: true)

            AppStateFile.update(dataDirectory: dataDirectory) { state in
                state["activeServerProfileId"] = profileId
                state["lastMigratedRemoteURL"] = baseURL.absoluteString
            }

            if let app = aux?.app {
                await app.activateRemoteProfile(remoteProfile, endpointURL: baseURL, token: token)
            } else {
                let remoteClient = APIClient(baseURL: baseURL, auth: .bearer(token))
                aux?.store?.setClient(remoteClient, namespace: profileId)
            }
            switchedToProfile = true
        } catch {
            switchError = error.localizedDescription
        }
    }

    func rollbackToEmbeddedLocalMac() async {
        switchError = nil
        isSwitchingProfile = true
        defer { isSwitchingProfile = false }

        do {
            let profileStore = profilesController.store(dataDirectory: dataDirectory)
            if let embedded = profileStore.profiles.first(where: { $0.kind == .embeddedMac }) {
                _ = try profileStore.selectProfile(id: embedded.id)
            }

            AppStateFile.update(dataDirectory: dataDirectory) { state in
                state["activeServerProfileId"] = "local"
            }

            if let app = aux?.app {
                await app.activateEmbeddedProfile()
            }
            switchedToProfile = false
        } catch {
            switchError = error.localizedDescription
        }
    }

    // MARK: - Networking & Subprocess Helpers

    private static func makeEphemeralSession() -> URLSession {
        let cfg = URLSessionConfiguration.ephemeral
        cfg.httpShouldSetCookies = false
        cfg.httpCookieStorage = nil
        cfg.timeoutIntervalForRequest = 20
        return URLSession(configuration: cfg)
    }

    private func verifyRemoteHealth(baseURL: URL, session: URLSession) async throws {
        guard let url = URL(string: "\(baseURL.absoluteString)/api/v1/health") else {
            throw MigrateWizardError("Invalid remote health URL.")
        }
        var req = URLRequest(url: url, timeoutInterval: 15)
        req.httpMethod = "GET"
        let (data, resp) = try await session.data(for: req)
        guard let http = resp as? HTTPURLResponse else {
            throw MigrateWizardError("Remote server didn't return an HTTP response.")
        }
        guard (200..<300).contains(http.statusCode) else {
            throw MigrateWizardError(Self.extractServerError(data: data, status: http.statusCode, fallback: "Remote health check failed."))
        }
    }

    private func exchangeOwnerDeviceToken(baseURL: URL, session: URLSession) async throws -> DeviceTokenExchangeResponse {
        guard let url = URL(string: "\(baseURL.absoluteString)/api/v1/auth/device-token") else {
            throw MigrateWizardError("Invalid remote auth endpoint URL.")
        }
        let deviceName = Host.current().localizedName ?? "Vesper Mac"
        let payload = DeviceTokenExchangeRequest(
            login: ownerLogin.trimmingCharacters(in: .whitespacesAndNewlines),
            password: ownerPassword,
            device_name: deviceName,
            platform: "desktop-owner"
        )
        var req = URLRequest(url: url, timeoutInterval: 20)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        req.httpBody = try JSONEncoder().encode(payload)

        let (data, resp) = try await session.data(for: req)
        guard let http = resp as? HTTPURLResponse else {
            throw MigrateWizardError("Remote server didn't answer device-token sign-in.")
        }
        guard (200..<300).contains(http.statusCode) else {
            throw MigrateWizardError(Self.extractServerError(data: data, status: http.statusCode, fallback: "Owner username or password was rejected by the remote server."))
        }
        do {
            return try JSONDecoder().decode(DeviceTokenExchangeResponse.self, from: data)
        } catch {
            throw MigrateWizardError("Remote server returned an unexpected device-token response.")
        }
    }

    private func verifyBearerToken(baseURL: URL, token: String, session: URLSession) async throws {
        guard let url = URL(string: "\(baseURL.absoluteString)/api/v1/auth/status") else {
            throw MigrateWizardError("Invalid remote auth status URL.")
        }
        var req = URLRequest(url: url, timeoutInterval: 15)
        req.httpMethod = "GET"
        req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        req.setValue("application/json", forHTTPHeaderField: "Accept")

        let (data, resp) = try await session.data(for: req)
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            let code = (resp as? HTTPURLResponse)?.statusCode ?? 0
            throw MigrateWizardError(Self.extractServerError(data: data, status: code, fallback: "Could not verify owner token on remote server."))
        }
        let status = try? JSONDecoder().decode(RemoteAuthStatusResponse.self, from: data)
        if status?.signed_in != true {
            throw MigrateWizardError("The provided vcd_ token is invalid, revoked, or lacks owner scope on the remote server.")
        }
    }

    private func runRemoteBeginPreflight(
        baseURL: URL,
        token: String,
        session: URLSession
    ) async throws -> MigratePreflightBeginResponse {
        guard let url = URL(string: "\(baseURL.absoluteString)/api/v1/instance/migrate/begin") else {
            throw MigrateWizardError("Invalid remote migrate preflight URL.")
        }
        let payload = MigratePreflightBeginRequest(
            source_schema_version: 0,
            key_fingerprint: "",
            replace: replaceExisting,
            drop_secrets: false,
            expected_blobs: 0,
            expected_tables: 0,
            dry_run: true
        )
        var req = URLRequest(url: url, timeoutInterval: 20)
        req.httpMethod = "POST"
        req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        req.httpBody = try JSONEncoder().encode(payload)

        let (data, resp) = try await session.data(for: req)
        guard let http = resp as? HTTPURLResponse else {
            throw MigrateWizardError("Remote server didn't answer migration preflight.")
        }
        guard (200..<300).contains(http.statusCode) else {
            throw MigrateWizardError(Self.extractServerError(data: data, status: http.statusCode, fallback: "Migration preflight check failed."))
        }
        return try JSONDecoder().decode(MigratePreflightBeginResponse.self, from: data)
    }

    private func buildSubprocessEnvironment(resources: BundledResources, token: String) -> [String: String] {
        var env = ProcessInfo.processInfo.environment
        // Security invariant: owner token travels via environment variable ONLY, never CLI argv!
        env["VESPER_MIGRATE_TOKEN"] = token
        // The passphrase seals SECRETS_KEY in an envelope for the target; same rule: env only.
        env[Self.handoverPassphraseEnv] = handoverPassphrase.trimmingCharacters(in: .whitespacesAndNewlines)
        env["VESPER_APP_DATA_DIR"] = dataDirectory.path
        env["BLOB_DIR"] = dataDirectory.appendingPathComponent("blobs").path
        env["VESPER_POSTGRES_BIN_DIR"] = resources.postgresBinDir.path

        if AuxWindows.isScratchRun {
            if let scratchKey = env["VESPER_SCRATCH_SECRETS_KEY"], !scratchKey.isEmpty {
                env["SECRETS_KEY"] = scratchKey
            }
        } else if let key = try? SecretsKeyStore(dataDirectory: dataDirectory).load(), !key.isEmpty {
            env["SECRETS_KEY"] = key
        }

        let runtimePath = dataDirectory.appendingPathComponent("runtime.json")
        if let raw = try? Data(contentsOf: runtimePath),
           let runtime = try? JSONDecoder().decode(LocalRuntimeMetadataFile.self, from: raw),
           let dbURL = runtime.databaseUrl?.trimmingCharacters(in: .whitespacesAndNewlines),
           !dbURL.isEmpty {
            env["DATABASE_URL"] = dbURL
        }
        return env
    }

    private func runMigrateSubprocess(
        executable: URL,
        arguments: [String],
        environment: [String: String]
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
                self?.handleSubprocessLine(line)
            }
        }
        let outAcc = StreamingPipeAccumulator(onLine: forwardLine)
        let errAcc = StreamingPipeAccumulator(onLine: forwardLine)

        stdoutPipe.fileHandleForReading.readabilityHandler = { handle in
            outAcc.append(handle.availableData)
        }
        stderrPipe.fileHandleForReading.readabilityHandler = { handle in
            errAcc.append(handle.availableData)
        }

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
                cont.resume(throwing: MigrateWizardError("Couldn't launch vesper migrate: \(error.localizedDescription)"))
            }
        }

        let fullOut = outAcc.finish()
        let fullErr = errAcc.finish()
        guard exitCode == 0 else {
            let extracted = shSetBackupImportExtractCliError(
                stdout: fullOut,
                stderr: fullErr,
                fallback: "vesper migrate exited with status \(exitCode)."
            )
            throw MigrateWizardError(extracted)
        }
    }

    private func handleSubprocessLine(_ line: String) {
        appendLog(line)
        if line.hasPrefix("Phase A:") {
            stage = .phaseABlobs
            statusHeadline = line
        } else if line.hasPrefix("Phase B:") || line.hasPrefix("Committing staged catalog") {
            stage = .phaseBCatalog
            statusHeadline = line
        }
    }

    private func appendLog(_ line: String) {
        logLines.append(line)
        if logLines.count > 250 {
            logLines.removeFirst(logLines.count - 250)
        }
    }

    private static func extractServerError(data: Data, status: Int, fallback: String) -> String {
        if let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
            if let msg = obj["message"] as? String, !msg.isEmpty {
                return msg
            }
            if let errObj = obj["error"] as? [String: Any],
               let msg = errObj["message"] as? String,
               !msg.isEmpty {
                return msg
            }
        }
        let raw = String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
        if !raw.isEmpty {
            return String(raw.prefix(240))
        }
        return status > 0 ? "\(fallback) (HTTP \(status))" : fallback
    }
}

// MARK: - Wizard Sheet View

private struct InstanceMigrateWizardSheet: View {
    let aux: AuxWindows
    let onDismiss: () -> Void
    @State private var model: InstanceMigrateWizardModel

    init(aux: AuxWindows, onDismiss: @escaping () -> Void) {
        self.aux = aux
        self.onDismiss = onDismiss
        _model = State(initialValue: InstanceMigrateWizardModel(aux: aux))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            header
            Divider()
            switch model.step {
            case .configure:
                step1ConfigureView
            case .running:
                step2ProgressView
            }
        }
        .padding(24)
        .frame(width: 580)
    }

    private var header: some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: "arrow.trianglehead.branch")
                .font(.title2)
                .foregroundStyle(Color.accentColor)
            VStack(alignment: .leading, spacing: 3) {
                Text("Move Instance to Remote Server")
                    .font(.title3.weight(.semibold))
                Text(model.step == .configure
                    ? "Step 1 of 2 · Connect to your remote Vesper control plane"
                    : "Step 2 of 2 · Resumable content-addressed cutover")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
            Spacer()
        }
    }

    private var step1ConfigureView: some View {
        VStack(alignment: .leading, spacing: 14) {
            Form {
                Section {
                    TextField("Remote Server URL", text: $model.remoteURLText, prompt: Text("https://vesper.tailnet.ts.net"))
                        .textFieldStyle(.roundedBorder)
                    TextField("Server Profile Name", text: $model.profileName, prompt: Text("Home NixOS Server (optional)"))
                        .textFieldStyle(.roundedBorder)
                }

                Section {
                    Picker("Authenticate with", selection: $model.authMode) {
                        Text("Owner Password").tag(InstanceMigrateWizardModel.AuthInputMode.ownerPassword)
                        Text("Paste Owner vcd_ Token").tag(InstanceMigrateWizardModel.AuthInputMode.ownerToken)
                    }
                    .pickerStyle(.segmented)

                    switch model.authMode {
                    case .ownerPassword:
                        TextField("Owner Username", text: $model.ownerLogin, prompt: Text("liam"))
                            .textFieldStyle(.roundedBorder)
                        SecureField("Owner Password", text: $model.ownerPassword)
                            .textFieldStyle(.roundedBorder)
                        Text("Exchanges your owner login for a revocable vcd_ device token via /api/v1/auth/device-token.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    case .ownerToken:
                        SecureField("Owner Device Token (vcd_…)", text: $model.pastedToken)
                            .textFieldStyle(.roundedBorder)
                        Text("Passed exclusively via VESPER_MIGRATE_TOKEN environment variable — never on CLI arguments.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }

                Section {
                    SecureField("Secrets Passphrase", text: $model.handoverPassphrase)
                        .textFieldStyle(.roundedBorder)
                    SecureField("Confirm Passphrase", text: $model.handoverPassphraseConfirm)
                        .textFieldStyle(.roundedBorder)
                    if let problem = model.handoverPassphraseProblem,
                       !model.handoverPassphrase.isEmpty || !model.handoverPassphraseConfirm.isEmpty {
                        Text(problem)
                            .font(.caption)
                            .foregroundStyle(.red)
                    }
                    Text("Seals this Mac's SECRETS_KEY in an encrypted envelope for the remote server. Set the same passphrase as VESPER_MIGRATE_PASSPHRASE on the remote server; the key is never copied or shown.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                } header: {
                    Text("Secrets handover")
                }

                Section {
                    Toggle(isOn: $model.preSyncBlobsFirst) {
                        Text("Pre-sync blobs online first")
                        Text("Runs Phase A content-addressed blob upload while keeping your local Vesper live, then performs a fast final catalog snapshot & commit.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    Toggle(isOn: $model.replaceExisting) {
                        Text("Replace existing remote workspace data")
                        Text("Overwrites tables if the remote server already holds migrated or active workspace rows.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }
            .formStyle(.grouped)
            .frame(maxHeight: 370)

            HStack(spacing: 10) {
                if model.hasSavedCheckpoint {
                    SettingsBadge(label: "Resumable checkpoint found", tone: .human)
                }
            }

            if let err = model.formError {
                SettingsBanner(tone: .blocked, title: "Check settings", message: err)
            }

            HStack {
                Button("Cancel") {
                    onDismiss()
                }
                .keyboardShortcut(.cancelAction)
                Spacer()
                Button(model.hasSavedCheckpoint ? "Resume Cutover…" : "Start Cutover…") {
                    Task { await model.startMigration() }
                }
                .keyboardShortcut(.defaultAction)
                .disabled(!model.canStartCutover)
            }
        }
    }

    private var step2ProgressView: some View {
        VStack(alignment: .leading, spacing: 14) {
            phaseChecklist

            GroupBox {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 4) {
                        ForEach(Array(model.logLines.enumerated()), id: \.offset) { _, line in
                            Text(line)
                                .font(.system(.caption, design: .monospaced))
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .textSelection(.enabled)
                        }
                    }
                    .padding(6)
                }
                .frame(height: 170)
            } label: {
                Text("Live Cutover Log")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.secondary)
            }

            switch model.stage {
            case .completed:
                SettingsBanner(
                    tone: .done,
                    title: "Remote cutover committed",
                    message: "Your local data directory (\(model.dataDirectory.path)) stays untouched on disk on this Mac for instant rollback at any time."
                ) {
                    if model.switchedToProfile {
                        HStack(spacing: 8) {
                            SettingsBadge(label: "Active Profile", tone: .done)
                            Button("Roll Back to Embedded Local Mac") {
                                Task { await model.rollbackToEmbeddedLocalMac() }
                            }
                            .disabled(model.isSwitchingProfile)
                        }
                    } else {
                        Button("Switch to Remote Server Profile") {
                            Task { await model.switchToRemoteServerProfile() }
                        }
                        .disabled(model.isSwitchingProfile)
                    }
                }
                if let switchErr = model.switchError {
                    Text(switchErr).font(.callout).foregroundStyle(.red)
                }

            case .failed(let message):
                SettingsBanner(
                    tone: .human,
                    title: "Transfer interrupted",
                    message: message
                )

            case .idle, .preflight, .phaseABlobs, .phaseBCatalog:
                Text("Local data at \(model.dataDirectory.path) remains untouched throughout the migration.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            HStack {
                if model.isWorking {
                    Button("Stop Transfer") {
                        model.cancelRunningProcess()
                    }
                } else if case .failed = model.stage {
                    Button("Back") {
                        model.step = .configure
                    }
                }
                Spacer()
                if case .failed = model.stage {
                    Button("Resume from Checkpoint") {
                        Task { await model.startMigration() }
                    }
                    .keyboardShortcut(.defaultAction)
                } else if case .completed = model.stage {
                    Button("Done") {
                        onDismiss()
                    }
                    .keyboardShortcut(.defaultAction)
                }
            }
        }
    }

    private var phaseChecklist: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                if model.isWorking {
                    ProgressView().controlSize(.small)
                }
                Text(model.statusHeadline)
                    .font(.callout.weight(.medium))
            }
            HStack(spacing: 10) {
                stagePill("1. Preflight", active: model.stage == .preflight, done: stageRank(model.stage) > 1)
                stagePill("2. Phase A CAS Blobs", active: model.stage == .phaseABlobs, done: stageRank(model.stage) > 2)
                stagePill("3. Phase B Catalog & Commit", active: model.stage == .phaseBCatalog, done: stageRank(model.stage) > 3)
            }
        }
    }

    private func stageRank(_ s: InstanceMigrateWizardModel.RunStage) -> Int {
        switch s {
        case .idle: return 0
        case .preflight: return 1
        case .phaseABlobs: return 2
        case .phaseBCatalog: return 3
        case .completed: return 4
        case .failed: return 0
        }
    }

    private func stagePill(_ label: String, active: Bool, done: Bool) -> some View {
        HStack(spacing: 5) {
            Image(systemName: done ? "checkmark.circle.fill" : (active ? "record.circle" : "circle"))
                .foregroundStyle(done ? .green : (active ? Color.accentColor : .secondary))
            Text(label)
                .font(.caption.weight(active ? .semibold : .regular))
                .foregroundStyle(done || active ? .primary : .secondary)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
        .background(Color(nsColor: .controlBackgroundColor), in: Capsule())
    }
}
