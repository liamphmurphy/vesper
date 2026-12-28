import Darwin
import Foundation
import Observation
import VesperCore

/// One runner node this Mac contributes to a remote server. A node is either
/// microVM-class or host-class (the server routes a chat's turns by its
/// execution), so the Mac enrolls one of each, as `vesper app` runs a microVM
/// node and a host node locally. Each chat's execution menu then works against
/// a remote server just as it does locally.
enum ContributedRunnerRole: String, CaseIterable, Sendable, Hashable {
    case microvm
    case host

    /// `RUNNER_BACKEND` for `vesper runner connect`.
    var backend: String { rawValue }

    /// How Settings names this runner.
    var label: String {
        switch self {
        case .microvm: "microVM"
        case .host: "Host"
        }
    }
}

/// Launch parameters constructed by `ContributedRunnerSupervisor` for `vesper runner connect`.
struct ContributedRunnerLaunchSpec: Sendable, Equatable {
    let role: ContributedRunnerRole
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

/// `GET /api/v1/runner-nodes`: whether the server holds each node's Node Link session.
private struct RemoteRunnerNodesResponse: Sendable, Decodable {
    struct Node: Sendable, Decodable {
        let id: String
        let node_id: String?
        let connected: Bool
    }

    let nodes: [Node]
}

private struct PersistedRunnerNodeMetadata: Sendable, Decodable {
    let node_id: String?
}

/// Supervises the outbound zero-DB runners (`vesper runner connect`, one per
/// `ContributedRunnerRole`) this Mac contributes to an active remote Vesper
/// control-plane profile, pausing them on battery when `profile.runnerAcOnly`
/// is enabled and resuming automatically when AC power returns.
@MainActor
@Observable
final class ContributedRunnerSupervisor {
    enum Status: Equatable, Sendable {
        case stopped
        case enrolling
        /// Launched; the server hasn't confirmed its connection yet.
        case starting(pid: Int32)
        /// Launched, and the server reports it connected.
        case running(pid: Int32)
        case pausedOnBattery
        case error(String)
    }

    typealias ProcessLauncher = @MainActor (
        _ spec: ContributedRunnerLaunchSpec,
        _ onExit: @escaping @Sendable (Int32) -> Void
    ) throws -> any ContributedRunnerProcessHandle

    /// Stops `vesper runner connect` processes on a role's state directory
    /// other than the given pids (this supervisor's own runners).
    typealias LeftoverRunnerStopper = @Sendable (
        _ stateDirectory: URL,
        _ excluding: Set<Int32>
    ) async -> Void

    private struct RunningConfiguration: Equatable {
        let profileId: String
        let serverURL: String
        let runnerAcOnly: Bool
        let onBattery: Bool
    }

    /// One role's child process and restart bookkeeping.
    private struct RoleState {
        var process: (any ContributedRunnerProcessHandle)?
        var config: RunningConfiguration?
        var generation = 0
        var stoppingIntentionally = false
        /// Exits in a row without a run long enough to count as healthy.
        var failures = 0
        var launchedAt: ContinuousClock.Instant?
        /// No automatic restart before this (backoff after repeated exits).
        var retryAfter: ContinuousClock.Instant?
        /// Where this launch's output starts in `runner.log`.
        var logOffset: UInt64 = 0
    }

    /// Overall state: each role's, folded (see `roleStatuses`).
    private(set) var status: Status = .stopped
    /// Each contributed runner's state.
    private(set) var roleStatuses: [ContributedRunnerRole: Status] = [:]
    private(set) var activeProfileId: String?
    /// The node ids the runners enrolled as, by role.
    private(set) var enrolledNodeIds: [ContributedRunnerRole: String] = [:]
    private(set) var onBattery: Bool

    var isProcessRunning: Bool {
        roles.values.contains { $0.process?.isRunning == true }
    }

    @ObservationIgnored private let baseEnvironmentProvider: () -> [String: String]
    @ObservationIgnored private let hostNameProvider: () -> String
    @ObservationIgnored private let binaryLocator: () -> (vesperBin: URL, resources: BundledResources?)?
    @ObservationIgnored private let customLauncher: ProcessLauncher?
    @ObservationIgnored private let stopLeftoverRunners: LeftoverRunnerStopper
    @ObservationIgnored private let autoRestartDelay: Duration?
    @ObservationIgnored private let maxRestartDelay: Duration
    @ObservationIgnored private let healthyRunDuration: Duration
    @ObservationIgnored private let enabledRoles: [ContributedRunnerRole]
    @ObservationIgnored private let connectionPollInterval: Duration?
    @ObservationIgnored private let stopGracePeriod: Duration

    @ObservationIgnored private var desiredProfile: ServerProfile?
    @ObservationIgnored private var desiredClient: APIClient?
    @ObservationIgnored private var desiredDataDirectory: URL?
    @ObservationIgnored private var roles: [ContributedRunnerRole: RoleState] = [:]
    @ObservationIgnored private var pendingReconcileTask: Task<Void, Never>?
    @ObservationIgnored private var reconnectTask: Task<Void, Never>?
    @ObservationIgnored private var connectionTask: Task<Void, Never>?
    @ObservationIgnored private var connectionPollGeneration = 0

    init(
        initialOnBattery: Bool? = nil,
        baseEnvironmentProvider: @escaping () -> [String: String] = { ProcessInfo.processInfo.environment },
        hostNameProvider: @escaping () -> String = {
            Host.current().localizedName
                ?? ProcessInfo.processInfo.hostName
        },
        binaryLocator: (() -> (vesperBin: URL, resources: BundledResources?)?)? = nil,
        launcher: ProcessLauncher? = nil,
        autoRestartDelay: Duration? = .seconds(5),
        maxRestartDelay: Duration = .seconds(300),
        healthyRunDuration: Duration = .seconds(60),
        roles: [ContributedRunnerRole] = ContributedRunnerRole.allCases,
        connectionPollInterval: Duration? = .seconds(5),
        leftoverRunnerStopper: LeftoverRunnerStopper? = nil,
        stopGracePeriod: Duration = ContributedRunnerSupervisor.defaultStopGracePeriod
    ) {
        self.stopGracePeriod = stopGracePeriod
        self.onBattery = initialOnBattery ?? PowerController.isOnBattery()
        self.baseEnvironmentProvider = baseEnvironmentProvider
        self.hostNameProvider = hostNameProvider
        self.customLauncher = launcher
        // Real processes only when launching real ones: a test's fake runners
        // have no processes to find.
        if let leftoverRunnerStopper {
            self.stopLeftoverRunners = leftoverRunnerStopper
        } else if launcher != nil {
            self.stopLeftoverRunners = { @Sendable _, _ in }
        } else {
            self.stopLeftoverRunners = { @Sendable stateDirectory, excluding in
                await Task<Void, Never>.detached {
                    _ = await LeftoverRunnerReaper.stopLeftoverRunners(
                        stateDirectory: stateDirectory,
                        excluding: excluding
                    )
                }.value
            }
        }
        self.autoRestartDelay = autoRestartDelay
        self.maxRestartDelay = maxRestartDelay
        self.healthyRunDuration = healthyRunDuration
        self.enabledRoles = roles
        self.connectionPollInterval = connectionPollInterval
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

    /// Where `role`'s runner keeps its node key, metadata, workspaces and log.
    static func stateDirectory(
        dataDirectory: URL,
        profileId: String,
        role: ContributedRunnerRole
    ) -> URL {
        stateDirectory(dataDirectory: dataDirectory, profileId: profileId)
            .appendingPathComponent(role.rawValue, isDirectory: true)
    }

    /// The node id `role`'s runner enrolls as: stable per Mac, distinct per
    /// role (the CLI's default, `node-$HOSTNAME`, is the same for both, and
    /// for every Mac whose app has no `HOSTNAME`).
    static func nodeId(hostName: String, role: ContributedRunnerRole) -> String {
        let slug = hostName.lowercased()
            .replacingOccurrences(of: #"[^a-z0-9]+"#, with: "-", options: .regularExpression)
            .trimmingCharacters(in: CharacterSet(charactersIn: "-"))
        return "mac-\(slug.isEmpty ? "runner" : slug)-\(role.rawValue)"
    }

    /// The name the server shows for `role`'s runner. The host runner is the
    /// Mac itself ("Switched to host · <name>").
    static func nodeName(hostName: String, role: ContributedRunnerRole) -> String {
        switch role {
        case .host: hostName
        case .microvm: "\(hostName) (microVM)"
        }
    }

    /// The last error `vesper runner` logged after `offset` in `logURL` (its
    /// JSON log lines carry `"level":"ERROR"` and the error in `err`).
    nonisolated static func lastRunnerError(logURL: URL, offset: UInt64 = 0) -> String? {
        guard let handle = try? FileHandle(forReadingFrom: logURL) else { return nil }
        defer { try? handle.close() }
        let end = (try? handle.seekToEnd()) ?? 0
        let start = max(offset, end > 16_384 ? end - 16_384 : 0)
        guard end > start else { return nil }
        try? handle.seek(toOffset: start)
        guard let data = try? handle.readToEnd(), let text = String(data: data, encoding: .utf8) else {
            return nil
        }
        for line in text.split(separator: "\n").reversed() {
            guard let json = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
                  (json["level"] as? String)?.uppercased() == "ERROR"
            else { continue }
            let message = (json["err"] as? String) ?? (json["error"] as? String) ?? (json["msg"] as? String)
            guard let message = message?.trimmingCharacters(in: .whitespacesAndNewlines), !message.isEmpty
            else { continue }
            return message.count > 400 ? String(message.prefix(400)) + "…" : message
        }
        return nil
    }

    /// Reconciles the contributed runner child processes against the active profile,
    /// remote `APIClient`, `dataDirectory`, and current AC/battery state. A person's
    /// change retries failed runners now rather than after their backoff.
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
        resetBackoff()
        await enqueueReconcile()
    }

    /// Updates AC/battery state (called when `PowerController` observes an `IOPS` transition)
    /// and reconciles the supervised runners immediately.
    func handleBatteryStateChanged(onBattery: Bool) async {
        guard self.onBattery != onBattery || status == .pausedOnBattery || isProcessRunning else {
            self.onBattery = onBattery
            return
        }
        self.onBattery = onBattery
        guard desiredDataDirectory != nil else { return }
        reconnectTask?.cancel()
        reconnectTask = nil
        resetBackoff()
        await enqueueReconcile()
    }

    /// Reconciles runner process supervision AND syncs `ac_only` onto the remote node records
    /// via `PATCH /api/v1/runner-nodes/{id}` for the runners that have enrolled.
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

    /// Stops every contributed runner child process and clears desired supervision state.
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

    private func resetBackoff() {
        for role in enabledRoles {
            roles[role, default: RoleState()].failures = 0
            roles[role, default: RoleState()].retryAfter = nil
        }
    }

    private func setAll(_ status: Status) {
        for role in enabledRoles {
            roleStatuses[role] = status
        }
        self.status = status
    }

    /// Folds the roles' states into `status`: an error wins (naming its
    /// runner), then enrolling, then running (with the first runner's pid).
    private func refreshStatus() {
        let states = enabledRoles.map { ($0, roleStatuses[$0] ?? .stopped) }
        let errors = states.compactMap { role, state -> String? in
            if case .error(let message) = state { return "\(role.label) runner: \(message)" }
            return nil
        }
        if !errors.isEmpty {
            status = .error(errors.joined(separator: " "))
        } else if states.contains(where: { $0.1 == .pausedOnBattery }) {
            status = .pausedOnBattery
        } else if states.contains(where: { $0.1 == .enrolling }) {
            status = .enrolling
        } else if let pid = states.lazy.compactMap({ _, state -> Int32? in
            if case .starting(let pid) = state { return pid }
            return nil
        }).first {
            status = .starting(pid: pid)
        } else if let pid = states.lazy.compactMap({ _, state -> Int32? in
            if case .running(let pid) = state { return pid }
            return nil
        }).first {
            status = .running(pid: pid)
        } else {
            status = .stopped
        }
    }

    private func performReconcileOnce() async {
        guard let profile = desiredProfile,
              let client = desiredClient,
              let dataDir = desiredDataDirectory,
              profile.kind == .remoteServer,
              profile.contributeLocalRunner
        else {
            await stopAllProcesses()
            activeProfileId = nil
            enrolledNodeIds = [:]
            setAll(.stopped)
            return
        }

        if let currentProfileId = activeProfileId, currentProfileId != profile.id {
            await stopAllProcesses()
            enrolledNodeIds = [:]
        }
        activeProfileId = profile.id

        // Pause immediately when AC-only mode is enabled and the Mac switches to battery power.
        if profile.runnerAcOnly && onBattery {
            if isProcessRunning {
                vlog("contributed runner: pausing runners for \(profile.id) on battery power")
            }
            await stopAllProcesses()
            setAll(.pausedOnBattery)
            return
        }

        let normalizedServerURL = Self.normalizedServerURLString(client.baseURL)
        let targetConfig = RunningConfiguration(
            profileId: profile.id,
            serverURL: normalizedServerURL,
            runnerAcOnly: profile.runnerAcOnly,
            onBattery: onBattery
        )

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
            await stopAllProcesses()
            setAll(.error("Bundled vesper binary wasn't found."))
            return
        }

        let rawHost = hostNameProvider().trimmingCharacters(in: .whitespacesAndNewlines)
        let hostName = rawHost.isEmpty ? "Vesper-Mac" : rawHost

        for role in enabledRoles {
            await reconcileRole(
                role,
                profile: profile,
                client: client,
                dataDirectory: dataDir,
                targetConfig: targetConfig,
                executableURL: executableURL,
                resources: bundledResources,
                hostName: hostName
            )
            refreshStatus()
        }
        refreshStatus()
        startConnectionPolling()
    }

    /// Asks the server which of this Mac's runners hold a Node Link session,
    /// and shows a launched runner as connected only once it does (and as
    /// starting again if it loses it). Runners in any other state are left
    /// alone, as is everything when the server can't be asked.
    func refreshConnections() async {
        guard let client = desiredClient,
              let dataDirectory = desiredDataDirectory,
              let profileId = activeProfileId
        else { return }
        let launched = enabledRoles.compactMap { role -> (ContributedRunnerRole, Int32)? in
            guard let process = roles[role]?.process, process.isRunning else { return nil }
            return (role, process.processIdentifier)
        }
        guard !launched.isEmpty,
              let data = try? await client.request("GET", "/api/v1/runner-nodes", timeout: 10),
              let list = try? JSONDecoder().decode(RemoteRunnerNodesResponse.self, from: data)
        else { return }
        let connected = Set(list.nodes.filter(\.connected).flatMap { [$0.id, $0.node_id ?? $0.id] })
        for (role, pid) in launched {
            // Still the same process, and not paused or failed in the meantime.
            guard roles[role]?.process?.processIdentifier == pid,
                  roleStatuses[role] == .starting(pid: pid) || roleStatuses[role] == .running(pid: pid)
            else { continue }
            loadPersistedNodeIdIfAvailable(
                role,
                in: Self.stateDirectory(dataDirectory: dataDirectory, profileId: profileId, role: role)
            )
            guard let nodeId = enrolledNodeIds[role] else { continue }
            roleStatuses[role] = connected.contains(nodeId) ? .running(pid: pid) : .starting(pid: pid)
        }
        refreshStatus()
    }

    /// Polls `refreshConnections()` while a runner is launched: every
    /// `connectionPollInterval` while one is still starting, less often once
    /// all are connected.
    private func startConnectionPolling() {
        guard let interval = connectionPollInterval, connectionTask == nil, isProcessRunning else { return }
        connectionPollGeneration += 1
        let generation = connectionPollGeneration
        connectionTask = Task { @MainActor [weak self] in
            while !Task.isCancelled {
                guard let self, self.isProcessRunning, self.desiredClient != nil else { break }
                await self.refreshConnections()
                let starting = self.roleStatuses.values.contains {
                    if case .starting = $0 { return true }
                    return false
                }
                try? await Task.sleep(for: starting ? interval : interval * 6)
            }
            if self?.connectionPollGeneration == generation {
                self?.connectionTask = nil
            }
        }
    }

    private func reconcileRole(
        _ role: ContributedRunnerRole,
        profile: ServerProfile,
        client: APIClient,
        dataDirectory: URL,
        targetConfig: RunningConfiguration,
        executableURL: URL,
        resources: BundledResources?,
        hostName: String
    ) async {
        var state = roles[role, default: RoleState()]
        if let existing = state.process, existing.isRunning {
            if state.config == targetConfig {
                let pid = existing.processIdentifier
                if roleStatuses[role] != .running(pid: pid) {
                    roleStatuses[role] = .starting(pid: pid)
                }
                return
            }
            // Configuration or power state changed while running; restart with updated flags/env.
            await stopProcess(role)
            state = roles[role, default: RoleState()]
        } else {
            state.process = nil
            state.config = nil
        }
        if let retryAfter = state.retryAfter, ContinuousClock.now < retryAfter {
            roles[role] = state
            return // Still backing off; the reconnect timer retries.
        }

        let stateDir = Self.stateDirectory(dataDirectory: dataDirectory, profileId: profile.id, role: role)
        do {
            try FileManager.default.createDirectory(
                at: stateDir,
                withIntermediateDirectories: true,
                attributes: [.posixPermissions: 0o700]
            )
        } catch {
            roles[role] = state
            roleStatuses[role] = .error("Couldn't create runner state directory: \(error.localizedDescription)")
            return
        }

        // A runner an earlier VesperHost left on this directory (killed, or
        // the app replaced without quitting) would fight the new one for its
        // VM disks and node session; the new one refuses to start beside it.
        let ownPids = Set(roles.values.compactMap { $0.process?.processIdentifier })
        await stopLeftoverRunners(stateDir, ownPids)

        loadPersistedNodeIdIfAvailable(role, in: stateDir)

        let nodeKeyURL = stateDir.appendingPathComponent("node.key", isDirectory: false)
        var enrollmentToken: String?
        if !FileManager.default.fileExists(atPath: nodeKeyURL.path) {
            roleStatuses[role] = .enrolling
            refreshStatus()
            do {
                enrollmentToken = try await mintEnrollmentToken(client: client, hostName: hostName, role: role)
            } catch {
                let message = (error as? APIError)?.userMessage ?? error.localizedDescription
                roles[role] = state
                roleStatuses[role] = .error("Couldn't mint runner enrollment token: \(message)")
                scheduleRestart(role)
                return
            }
        }

        let spec = buildLaunchSpec(
            role: role,
            executableURL: executableURL,
            resources: resources,
            serverURL: targetConfig.serverURL,
            stateDirectory: stateDir,
            hostName: hostName,
            runnerAcOnly: profile.runnerAcOnly,
            onBattery: onBattery,
            enrollmentToken: enrollmentToken
        )

        state.generation += 1
        let gen = state.generation
        state.stoppingIntentionally = false
        let logURL = stateDir.appendingPathComponent("runner.log", isDirectory: false)
        state.logOffset = (try? FileManager.default.attributesOfItem(atPath: logURL.path)[.size] as? UInt64) ?? 0

        do {
            let launcher = customLauncher ?? Self.launchSystemProcess
            let handle = try launcher(spec) { [weak self] exitCode in
                Task { @MainActor [weak self] in
                    self?.handleProcessExited(role: role, generation: gen, exitCode: exitCode, stateDir: stateDir)
                }
            }
            state.process = handle
            state.config = targetConfig
            state.launchedAt = ContinuousClock.now
            roles[role] = state
            roleStatuses[role] = .starting(pid: handle.processIdentifier)
            loadPersistedNodeIdIfAvailable(role, in: stateDir)
        } catch {
            state.process = nil
            state.config = nil
            roles[role] = state
            roleStatuses[role] = .error("Couldn't launch local runner: \(error.localizedDescription)")
            scheduleRestart(role)
        }
    }

    // MARK: - Subprocess Launch & Teardown

    private func buildLaunchSpec(
        role: ContributedRunnerRole,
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
            "--node-id", Self.nodeId(hostName: hostName, role: role),
            "--name", Self.nodeName(hostName: hostName, role: role),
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
        env.removeValue(forKey: "RUNNER_NODE_TOKEN")

        // Security invariant: enrollment token travels via child environment ONLY, never CLI argv!
        if let enrollmentToken, !enrollmentToken.isEmpty {
            env["RUNNER_ENROLL_TOKEN"] = enrollmentToken
        }
        env["RUNNER_BACKEND"] = role.backend
        env["RUNNER_POWER_STATE"] = onBattery ? "battery" : "ac"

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
            role: role,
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

    /// How long a runner gets after `SIGTERM` before `SIGKILL`. On `SIGTERM`
    /// a runner reads back its VMs' plan logins and sends them to the server
    /// before it stops the VMs (up to 5s, `vesper-node`'s
    /// `SHUTDOWN_LOGIN_COLLECT_BUDGET`). A refresh token is single-use, so a
    /// runner killed before then leaves the server a spent one and the
    /// harness is signed out after the restart. The same grace
    /// `LeftoverRunnerReaper` gives a leftover runner.
    static let defaultStopGracePeriod: Duration = .seconds(10)

    private func stopAllProcesses() async {
        connectionTask?.cancel()
        connectionTask = nil
        // Signal every runner first, so they share one grace period.
        let stopping = enabledRoles.compactMap { beginStopping($0) }
        await finishStopping(stopping)
    }

    private func stopProcess(_ role: ContributedRunnerRole) async {
        await finishStopping(beginStopping(role).map { [$0] } ?? [])
    }

    /// Forgets `role`'s runner and sends it `SIGTERM`; the handle to wait on.
    private func beginStopping(_ role: ContributedRunnerRole) -> ContributedRunnerProcessHandle? {
        guard var state = roles[role] else { return nil }
        guard let handle = state.process else {
            state.config = nil
            roles[role] = state
            return nil
        }
        state.stoppingIntentionally = true
        state.process = nil
        state.config = nil
        roles[role] = state
        guard handle.isRunning else { return nil }
        handle.terminate()
        return handle
    }

    /// Waits up to the grace period for `handles` to exit, then kills the rest.
    private func finishStopping(_ handles: [ContributedRunnerProcessHandle]) async {
        guard !handles.isEmpty else { return }
        let deadline = ContinuousClock.now + stopGracePeriod
        while handles.contains(where: \.isRunning), ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(50))
        }
        for handle in handles where handle.isRunning {
            handle.forceKill()
        }
    }

    private func handleProcessExited(role: ContributedRunnerRole, generation: Int, exitCode: Int32, stateDir: URL) {
        guard var state = roles[role], generation == state.generation else { return }
        loadPersistedNodeIdIfAvailable(role, in: stateDir)
        state.process = nil
        state.config = nil
        roles[role] = state
        guard !state.stoppingIntentionally else { return }

        guard let profile = desiredProfile,
              profile.kind == .remoteServer,
              profile.contributeLocalRunner,
              desiredClient != nil
        else {
            roleStatuses[role] = .stopped
            refreshStatus()
            return
        }

        if profile.runnerAcOnly && onBattery {
            roleStatuses[role] = .pausedOnBattery
            refreshStatus()
            return
        }

        if let launchedAt = state.launchedAt, ContinuousClock.now - launchedAt >= healthyRunDuration {
            roles[role]?.failures = 0
        }
        let logURL = stateDir.appendingPathComponent("runner.log", isDirectory: false)
        let detail = Self.lastRunnerError(logURL: logURL, offset: state.logOffset)
            ?? "exited with status \(exitCode)"
        roleStatuses[role] = .error(detail)
        refreshStatus()
        scheduleRestart(role)
    }

    /// Restarts `role` after its backoff: the base delay doubling with each
    /// exit in a row, up to `maxRestartDelay`. A runner that can't start (no
    /// microVM support, a refused enrollment) so doesn't spin, and doesn't
    /// mint an enrollment token every few seconds.
    private func scheduleRestart(_ role: ContributedRunnerRole) {
        guard let base = autoRestartDelay else { return }
        var state = roles[role, default: RoleState()]
        let delay = min(base * (1 << min(state.failures, 16)), maxRestartDelay)
        state.failures += 1
        state.retryAfter = ContinuousClock.now + delay
        roles[role] = state

        let soonest = enabledRoles.compactMap { roles[$0]?.retryAfter }.min() ?? (ContinuousClock.now + delay)
        reconnectTask?.cancel()
        reconnectTask = Task { @MainActor [weak self] in
            try? await Task.sleep(until: soonest, clock: .continuous)
            guard !Task.isCancelled else { return }
            await self?.enqueueReconcile()
        }
    }

    // MARK: - Remote Runner Node REST Helpers

    private func mintEnrollmentToken(
        client: APIClient,
        hostName: String,
        role: ContributedRunnerRole
    ) async throws -> String {
        let payload = MintEnrollmentTokenRequest(
            label: "Mac Contributed Runner (\(hostName), \(role.label))",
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

    /// Sets `ac_only` on every runner node this Mac enrolled for `profileId`.
    func syncRemoteAcOnlyPolicy(
        profileId: String,
        acOnly: Bool,
        client: APIClient,
        dataDirectory: URL
    ) async {
        guard let body = try? JSONEncoder().encode(PatchRunnerNodeAcOnlyRequest(ac_only: acOnly)) else {
            return
        }
        var allowed = CharacterSet.urlPathAllowed
        allowed.remove(charactersIn: "/")
        for role in enabledRoles {
            let stateDir = Self.stateDirectory(dataDirectory: dataDirectory, profileId: profileId, role: role)
            loadPersistedNodeIdIfAvailable(role, in: stateDir)
            guard let nodeId = enrolledNodeIds[role]?.trimmingCharacters(in: .whitespacesAndNewlines),
                  !nodeId.isEmpty,
                  let encodedId = nodeId.addingPercentEncoding(withAllowedCharacters: allowed)
            else { continue }
            _ = try? await client.request(
                "PATCH",
                "/api/v1/runner-nodes/\(encodedId)",
                body: body,
                timeout: 10
            )
        }
    }

    private func loadPersistedNodeIdIfAvailable(_ role: ContributedRunnerRole, in stateDir: URL) {
        let metaURL = stateDir.appendingPathComponent("node.json", isDirectory: false)
        guard let data = try? Data(contentsOf: metaURL),
              let decoded = try? JSONDecoder().decode(PersistedRunnerNodeMetadata.self, from: data),
              let nodeId = decoded.node_id?.trimmingCharacters(in: .whitespacesAndNewlines),
              !nodeId.isEmpty
        else {
            return
        }
        enrolledNodeIds[role] = nodeId
    }

    private static func normalizedServerURLString(_ url: URL) -> String {
        var raw = url.absoluteString
        while raw.count > 1 && raw.hasSuffix("/") {
            raw.removeLast()
        }
        return raw
    }
}
