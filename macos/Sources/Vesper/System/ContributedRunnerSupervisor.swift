import Darwin
import Foundation
import Observation
import VesperCore

/// Launch parameters constructed by `ContributedRunnerSupervisor` for `vesper runner connect`.
struct ContributedRunnerLaunchSpec: Sendable, Equatable {
    let executableURL: URL
    let arguments: [String]
    let environment: [String: String]
    let currentDirectoryURL: URL
    let stateDirectoryURL: URL
}

/// Abstract handle over a spawned `vesper runner connect` child process so unit tests can
/// deterministically verify `SIGTERM` pause-on-battery and resume-on-AC without spawning VMs.
protocol ContributedRunnerProcessHandle: AnyObject, Sendable {
    var processIdentifier: Int32 { get }
    var isRunning: Bool { get }
    func terminate()
    func forceKill()
}

private final class SystemContributedRunnerProcess: ContributedRunnerProcessHandle, @unchecked Sendable {
    private let process: Process

    init(process: Process) {
        self.process = process
    }

    var processIdentifier: Int32 { process.processIdentifier }
    var isRunning: Bool { process.isRunning }

    func terminate() {
        guard process.isRunning else { return }
        process.terminate()
    }

    func forceKill() {
        guard process.isRunning else { return }
        kill(process.processIdentifier, SIGKILL)
    }
}

private struct MintEnrollmentTokenRequest: Sendable, Encodable {
    let label: String
    let ttl_secs: UInt64
}

private struct MintEnrollmentTokenResponse: Sendable, Decodable {
    let id: String?
    let enrollment_token: String
}

private struct PatchRunnerNodeAcOnlyRequest: Sendable, Encodable {
    let ac_only: Bool
}

private struct PersistedRunnerNodeMetadata: Sendable, Decodable {
    let node_id: String?
}

private struct RemoteRunnerNodesListResponse: Sendable, Decodable {
    let nodes: [RemoteRunnerNodeSummary]
}

private struct RemoteRunnerNodeSummary: Sendable, Decodable {
    let id: String
    let node_id: String?
    let name: String
    let hostname: String
}

/// Supervises an optional outbound zero-DB local microVM runner (`vesper runner connect`)
/// contributed by this Mac to an active remote Vesper control-plane profile, pausing on battery
/// when `profile.runnerAcOnly` is enabled and resuming automatically when AC power returns.
@MainActor
@Observable
final class ContributedRunnerSupervisor {
    enum Status: Equatable, Sendable {
        case stopped
        case enrolling
        case running(pid: Int32)
        case pausedOnBattery
        case error(String)
    }

    typealias ProcessLauncher = @MainActor (
        _ spec: ContributedRunnerLaunchSpec,
        _ onExit: @escaping @Sendable (Int32) -> Void
    ) throws -> any ContributedRunnerProcessHandle

    private struct RunningConfiguration: Equatable {
        let profileId: String
        let serverURL: String
        let runnerAcOnly: Bool
        let onBattery: Bool
    }

    private(set) var status: Status = .stopped
    private(set) var activeProfileId: String?
    private(set) var enrolledNodeId: String?
    private(set) var onBattery: Bool

    var isProcessRunning: Bool {
        activeProcess?.isRunning == true
    }

    @ObservationIgnored private let baseEnvironmentProvider: () -> [String: String]
    @ObservationIgnored private let hostNameProvider: () -> String
    @ObservationIgnored private let binaryLocator: () -> (vesperBin: URL, resources: BundledResources?)?
    @ObservationIgnored private let customLauncher: ProcessLauncher?
    @ObservationIgnored private let autoRestartDelay: Duration?

    @ObservationIgnored private var desiredProfile: ServerProfile?
    @ObservationIgnored private var desiredClient: APIClient?
    @ObservationIgnored private var desiredDataDirectory: URL?
    @ObservationIgnored private var activeProcess: (any ContributedRunnerProcessHandle)?
    @ObservationIgnored private var runningConfig: RunningConfiguration?
    @ObservationIgnored private var processGeneration: Int = 0
    @ObservationIgnored private var stoppingIntentionally = false
    @ObservationIgnored private var pendingReconcileTask: Task<Void, Never>?
    @ObservationIgnored private var reconnectTask: Task<Void, Never>?

    init(
        initialOnBattery: Bool? = nil,
        baseEnvironmentProvider: @escaping () -> [String: String] = { ProcessInfo.processInfo.environment },
        hostNameProvider: @escaping () -> String = {
            Host.current().localizedName
                ?? ProcessInfo.processInfo.hostName
        },
        binaryLocator: (() -> (vesperBin: URL, resources: BundledResources?)?)? = nil,
        launcher: ProcessLauncher? = nil,
        autoRestartDelay: Duration? = .seconds(5)
    ) {
        self.onBattery = initialOnBattery ?? PowerController.isOnBattery()
        self.baseEnvironmentProvider = baseEnvironmentProvider
        self.hostNameProvider = hostNameProvider
        self.customLauncher = launcher
        self.autoRestartDelay = autoRestartDelay
        if let binaryLocator {
            self.binaryLocator = binaryLocator
        } else {
            self.binaryLocator = { [baseEnvironmentProvider] in
                Self.defaultLocateVesperBinary(environment: baseEnvironmentProvider())
            }
        }
    }

    static func defaultLocateVesperBinary(
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> (vesperBin: URL, resources: BundledResources?)? {
        guard let baseDir = BundledResources.locate(environment: environment) else {
            return nil
        }
        if let resolved = BundledResources.resolve(baseDir: baseDir) {
            return (resolved.vesperBin, resolved)
        }
        let candidate = baseDir.appendingPathComponent("bin/vesper")
        if FileManager.default.isExecutableFile(atPath: candidate.path) {
            return (candidate, nil)
        }
        return nil
    }

    static func sanitizeProfileId(_ raw: String) -> String {
        let replaced = raw.replacingOccurrences(
            of: #"[^A-Za-z0-9._-]"#,
            with: "-",
            options: .regularExpression
        )
        let trimmed = replaced.trimmingCharacters(in: CharacterSet(charactersIn: ".-"))
        return trimmed.isEmpty ? "default" : trimmed
    }

    static func stateDirectory(dataDirectory: URL, profileId: String) -> URL {
        dataDirectory
            .appendingPathComponent("contributed-runners", isDirectory: true)
            .appendingPathComponent(sanitizeProfileId(profileId), isDirectory: true)
    }

    /// Reconciles the local contributed runner child process against the active profile,
    /// remote `APIClient`, `dataDirectory`, and current AC/battery state.
    func reconcile(
        profile: ServerProfile?,
        client: APIClient?,
        dataDirectory: URL,
        onBattery: Bool? = nil
    ) async {
        reconnectTask?.cancel()
        reconnectTask = nil
        self.desiredProfile = profile
        self.desiredClient = client
        self.desiredDataDirectory = dataDirectory
        if let onBattery {
            self.onBattery = onBattery
        }
        await enqueueReconcile()
    }

    /// Updates AC/battery state (called when `PowerController` observes an `IOPS` transition)
    /// and reconciles the supervised runner immediately.
    func handleBatteryStateChanged(onBattery: Bool) async {
        guard self.onBattery != onBattery || status == .pausedOnBattery || activeProcess != nil else {
            self.onBattery = onBattery
            return
        }
        self.onBattery = onBattery
        guard desiredDataDirectory != nil else { return }
        reconnectTask?.cancel()
        reconnectTask = nil
        await enqueueReconcile()
    }

    /// Reconciles runner process supervision AND syncs `ac_only` onto the remote node record
    /// via `PATCH /api/v1/runner-nodes/{id}` if the node has already enrolled.
    func updateContributionSettings(
        profile: ServerProfile,
        client: APIClient?,
        dataDirectory: URL,
        onBattery: Bool? = nil
    ) async {
        await reconcile(
            profile: profile,
            client: client,
            dataDirectory: dataDirectory,
            onBattery: onBattery
        )
        if profile.kind == .remoteServer, let client {
            await syncRemoteAcOnlyPolicy(
                profileId: profile.id,
                acOnly: profile.runnerAcOnly,
                client: client,
                dataDirectory: dataDirectory
            )
        }
    }

    /// Stops any running contributed runner child process and clears desired supervision state.
    func stop() async {
        reconnectTask?.cancel()
        reconnectTask = nil
        desiredProfile = nil
        desiredClient = nil
        await enqueueReconcile()
    }

    // MARK: - Serialized Reconcile Queue

    private func enqueueReconcile() async {
        let previous = pendingReconcileTask
        let task = Task { @MainActor [weak self] in
            await previous?.value
            await self?.performReconcileOnce()
        }
        pendingReconcileTask = task
        await task.value
    }

    private func performReconcileOnce() async {
        guard let profile = desiredProfile,
              let client = desiredClient,
              let dataDir = desiredDataDirectory,
              profile.kind == .remoteServer,
              profile.contributeLocalRunner
        else {
            await stopRunningProcess()
            activeProfileId = nil
            enrolledNodeId = nil
            status = .stopped
            return
        }

        if let currentProfileId = activeProfileId, currentProfileId != profile.id {
            await stopRunningProcess()
            enrolledNodeId = nil
        }
        activeProfileId = profile.id

        // Pause immediately when AC-only mode is enabled and the Mac switches to battery power.
        if profile.runnerAcOnly && onBattery {
            if activeProcess != nil {
                vlog("contributed runner: pausing runner for \(profile.id) on battery power")
                await stopRunningProcess()
            }
            status = .pausedOnBattery
            return
        }

        let normalizedServerURL = Self.normalizedServerURLString(client.baseURL)
        let targetConfig = RunningConfiguration(
            profileId: profile.id,
            serverURL: normalizedServerURL,
            runnerAcOnly: profile.runnerAcOnly,
            onBattery: onBattery
        )

        if let existing = activeProcess, existing.isRunning {
            if runningConfig == targetConfig {
                status = .running(pid: existing.processIdentifier)
                return
            }
            // Configuration or power state changed while running; restart with updated flags/env.
            await stopRunningProcess()
        } else {
            activeProcess = nil
            runningConfig = nil
        }

        let located = binaryLocator()
        let executableURL: URL
        let bundledResources: BundledResources?
        if let located {
            executableURL = located.vesperBin
            bundledResources = located.resources
        } else if customLauncher != nil {
            executableURL = URL(fileURLWithPath: "/usr/local/bin/vesper")
            bundledResources = nil
        } else {
            status = .error("Bundled vesper binary wasn't found.")
            return
        }

        let stateDir = Self.stateDirectory(dataDirectory: dataDir, profileId: profile.id)
        do {
            try FileManager.default.createDirectory(
                at: stateDir,
                withIntermediateDirectories: true,
                attributes: [.posixPermissions: 0o700]
            )
        } catch {
            status = .error("Couldn't create runner state directory: \(error.localizedDescription)")
            return
        }

        loadPersistedNodeIdIfAvailable(in: stateDir)

        let rawHost = hostNameProvider().trimmingCharacters(in: .whitespacesAndNewlines)
        let hostName = rawHost.isEmpty ? "Vesper-Mac" : rawHost
        let nodeKeyURL = stateDir.appendingPathComponent("node.key", isDirectory: false)
        let hasNodeKey = FileManager.default.fileExists(atPath: nodeKeyURL.path)

        var enrollmentToken: String?
        if !hasNodeKey {
            status = .enrolling
            do {
                enrollmentToken = try await mintEnrollmentToken(client: client, hostName: hostName)
            } catch {
                let message = (error as? APIError)?.userMessage ?? error.localizedDescription
                status = .error("Couldn't mint runner enrollment token: \(message)")
                return
            }
        }

        let spec = buildLaunchSpec(
            executableURL: executableURL,
            resources: bundledResources,
            serverURL: normalizedServerURL,
            stateDirectory: stateDir,
            hostName: hostName,
            runnerAcOnly: profile.runnerAcOnly,
            onBattery: onBattery,
            enrollmentToken: enrollmentToken
        )

        processGeneration += 1
        let gen = processGeneration
        stoppingIntentionally = false

        do {
            let launcher = customLauncher ?? Self.launchSystemProcess
            let handle = try launcher(spec) { [weak self] exitCode in
                Task { @MainActor [weak self] in
                    self?.handleProcessExited(generation: gen, exitCode: exitCode, stateDir: stateDir)
                }
            }
            activeProcess = handle
            runningConfig = targetConfig
            status = .running(pid: handle.processIdentifier)
            loadPersistedNodeIdIfAvailable(in: stateDir)
        } catch {
            activeProcess = nil
            runningConfig = nil
            status = .error("Couldn't launch local runner: \(error.localizedDescription)")
        }
    }

    // MARK: - Subprocess Launch & Teardown

    private func buildLaunchSpec(
        executableURL: URL,
        resources: BundledResources?,
        serverURL: String,
        stateDirectory: URL,
        hostName: String,
        runnerAcOnly: Bool,
        onBattery: Bool,
        enrollmentToken: String?
    ) -> ContributedRunnerLaunchSpec {
        var arguments = [
            "runner",
            "connect",
            "--server-url", serverURL,
            "--data-dir", stateDirectory.path,
            "--name", hostName,
        ]
        if runnerAcOnly {
            arguments.append("--ac-only")
        }

        var env = baseEnvironmentProvider()
        // Zero-DB / Zero-Secret execution plane invariant: strip control-plane secrets & DB URLs!
        env.removeValue(forKey: "DATABASE_URL")
        env.removeValue(forKey: "SECRETS_KEY")
        env.removeValue(forKey: "VESPER_MIGRATE_TOKEN")
        env.removeValue(forKey: "RUNNER_ENROLL_TOKEN")

        // Security invariant: enrollment token travels via child environment ONLY, never CLI argv!
        if let enrollmentToken, !enrollmentToken.isEmpty {
            env["RUNNER_ENROLL_TOKEN"] = enrollmentToken
        }
        env["RUNNER_POWER_STATE"] = onBattery ? "battery" : "ac"
        // Offer this Mac's Ollama/MLX models to the workspace mesh (`inference:*`).
        env["VESPER_RUNNER_ADVERTISE_INFERENCE"] = "1"

        if let resources {
            if let kernel = resources.kernelPath {
                env["VESPER_KERNEL_PATH"] = kernel.path
            }
            if let fonts = resources.fontsDir {
                env["VESPER_FONTS_DIR"] = fonts.path
            }
            if let vz = resources.vzBin,
               env["VESPER_VZ_BIN"]?.trimmingCharacters(in: .whitespaces).isEmpty ?? true
            {
                env["VESPER_VZ_BIN"] = vz.path
            }
        }

        return ContributedRunnerLaunchSpec(
            executableURL: executableURL,
            arguments: arguments,
            environment: env,
            currentDirectoryURL: stateDirectory,
            stateDirectoryURL: stateDirectory
        )
    }

    private static func launchSystemProcess(
        spec: ContributedRunnerLaunchSpec,
        onExit: @escaping @Sendable (Int32) -> Void
    ) throws -> any ContributedRunnerProcessHandle {
        let logURL = spec.stateDirectoryURL.appendingPathComponent("runner.log", isDirectory: false)
        let fm = FileManager.default
        if !fm.fileExists(atPath: logURL.path) {
            _ = fm.createFile(
                atPath: logURL.path,
                contents: nil,
                attributes: [.posixPermissions: 0o600]
            )
        }
        let logHandle = try? FileHandle(forWritingTo: logURL)
        _ = try? logHandle?.seekToEnd()

        let proc = Process()
        proc.executableURL = spec.executableURL
        proc.arguments = spec.arguments
        proc.environment = spec.environment
        proc.currentDirectoryURL = spec.currentDirectoryURL
        proc.standardInput = FileHandle.nullDevice
        proc.standardOutput = logHandle ?? FileHandle.nullDevice
        proc.standardError = logHandle ?? FileHandle.nullDevice
        proc.terminationHandler = { finished in
            try? logHandle?.close()
            onExit(finished.terminationStatus)
        }
        try proc.run()
        return SystemContributedRunnerProcess(process: proc)
    }

    private func stopRunningProcess() async {
        guard let handle = activeProcess else {
            runningConfig = nil
            return
        }
        stoppingIntentionally = true
        activeProcess = nil
        runningConfig = nil
        if handle.isRunning {
            handle.terminate()
            for _ in 0..<60 where handle.isRunning {
                try? await Task.sleep(for: .milliseconds(50))
            }
            if handle.isRunning {
                handle.forceKill()
            }
        }
    }

    private func handleProcessExited(generation: Int, exitCode: Int32, stateDir: URL) {
        guard generation == processGeneration else { return }
        loadPersistedNodeIdIfAvailable(in: stateDir)
        activeProcess = nil
        runningConfig = nil
        guard !stoppingIntentionally else { return }

        guard let profile = desiredProfile,
              profile.kind == .remoteServer,
              profile.contributeLocalRunner,
              desiredClient != nil
        else {
            status = .stopped
            return
        }

        if profile.runnerAcOnly && onBattery {
            status = .pausedOnBattery
            return
        }

        status = .error("Contributed runner exited (status \(exitCode)).")
        guard let delay = autoRestartDelay else { return }
        reconnectTask?.cancel()
        reconnectTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: delay)
            guard !Task.isCancelled else { return }
            await self?.enqueueReconcile()
        }
    }

    // MARK: - Remote Runner Node REST Helpers

    private func mintEnrollmentToken(client: APIClient, hostName: String) async throws -> String {
        let payload = MintEnrollmentTokenRequest(
            label: "Mac Contributed Runner (\(hostName))",
            ttl_secs: 300
        )
        let body = try JSONEncoder().encode(payload)
        let data = try await client.request(
            "POST",
            "/api/v1/runner-nodes/enrollment-tokens",
            body: body,
            timeout: 15
        )
        let decoded = try JSONDecoder().decode(MintEnrollmentTokenResponse.self, from: data)
        let token = decoded.enrollment_token.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !token.isEmpty else {
            throw APIError.decoding("Server returned an empty runner enrollment token.")
        }
        return token
    }

    func syncRemoteAcOnlyPolicy(
        profileId: String,
        acOnly: Bool,
        client: APIClient,
        dataDirectory: URL
    ) async {
        let stateDir = Self.stateDirectory(dataDirectory: dataDirectory, profileId: profileId)
        loadPersistedNodeIdIfAvailable(in: stateDir)

        var targetNodeId = enrolledNodeId
        if targetNodeId == nil {
            targetNodeId = await lookupEnrolledNodeId(client: client)
            if let targetNodeId {
                enrolledNodeId = targetNodeId
            }
        }

        guard let nodeId = targetNodeId?.trimmingCharacters(in: .whitespacesAndNewlines),
              !nodeId.isEmpty
        else {
            return
        }

        var allowed = CharacterSet.urlPathAllowed
        allowed.remove(charactersIn: "/")
        guard let encodedId = nodeId.addingPercentEncoding(withAllowedCharacters: allowed),
              let body = try? JSONEncoder().encode(PatchRunnerNodeAcOnlyRequest(ac_only: acOnly))
        else {
            return
        }
        _ = try? await client.request(
            "PATCH",
            "/api/v1/runner-nodes/\(encodedId)",
            body: body,
            timeout: 10
        )
    }

    private func loadPersistedNodeIdIfAvailable(in stateDir: URL) {
        let metaURL = stateDir.appendingPathComponent("node.json", isDirectory: false)
        guard let data = try? Data(contentsOf: metaURL),
              let decoded = try? JSONDecoder().decode(PersistedRunnerNodeMetadata.self, from: data),
              let nodeId = decoded.node_id?.trimmingCharacters(in: .whitespacesAndNewlines),
              !nodeId.isEmpty
        else {
            return
        }
        enrolledNodeId = nodeId
    }

    private func lookupEnrolledNodeId(client: APIClient) async -> String? {
        guard let data = try? await client.request("GET", "/api/v1/runner-nodes", timeout: 10),
              let decoded = try? JSONDecoder().decode(RemoteRunnerNodesListResponse.self, from: data)
        else {
            return nil
        }
        let rawHost = hostNameProvider().trimmingCharacters(in: .whitespacesAndNewlines)
        let hostName = rawHost.isEmpty ? "Vesper-Mac" : rawHost
        let expectedDefaultId = "node-\(hostName)"
        if let matched = decoded.nodes.first(where: {
            $0.name == hostName || $0.hostname == hostName || $0.id == expectedDefaultId || $0.node_id == expectedDefaultId
        }) {
            return matched.id
        }
        return nil
    }

    private static func normalizedServerURLString(_ url: URL) -> String {
        var raw = url.absoluteString
        while raw.count > 1 && raw.hasSuffix("/") {
            raw.removeLast()
        }
        return raw
    }
}
