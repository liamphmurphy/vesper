import Foundation
import Testing
import VesperCore
@testable import VesperHost

private final class FakeProfileKeychainVault: KeychainStore, @unchecked Sendable {
    private let lock = NSLock()
    private var storage: [String: Data] = [:]

    private func key(_ service: String, _ account: String) -> String {
        "\(service)::\(account)"
    }

    func read(service: String, account: String) throws -> Data? {
        lock.withLock { storage[key(service, account)] }
    }

    func write(service: String, account: String, data: Data) throws {
        lock.withLock { storage[key(service, account)] = data }
    }

    func delete(service: String, account: String) {
        _ = lock.withLock { storage.removeValue(forKey: key(service, account)) }
    }

    func contains(service: String, account: String) -> Bool {
        lock.withLock { storage[key(service, account)] != nil }
    }
}

private final class FakeContributedRunnerProcess: ContributedRunnerProcessHandle, @unchecked Sendable {
    private let lock = NSLock()
    let processIdentifier: Int32
    private var running = true
    private(set) var terminateCount = 0
    private(set) var forceKillCount = 0
    private let onExit: @Sendable (Int32) -> Void
    /// How long the runner takes to exit after `SIGTERM`, as a real one does
    /// while it saves its VMs' logins; `nil` never exits on its own.
    private let exitDelayOnTerminate: Duration?

    init(pid: Int32, exitDelayOnTerminate: Duration? = .zero, onExit: @escaping @Sendable (Int32) -> Void) {
        self.processIdentifier = pid
        self.exitDelayOnTerminate = exitDelayOnTerminate
        self.onExit = onExit
    }

    var isRunning: Bool {
        lock.withLock { running }
    }

    func terminate() {
        lock.withLock { terminateCount += 1 }
        guard let delay = exitDelayOnTerminate else { return }
        if delay == .zero {
            crash(code: 0)
        } else {
            Task {
                try? await Task.sleep(for: delay)
                self.crash(code: 0)
            }
        }
    }

    func forceKill() {
        let shouldExit = lock.withLock { () -> Bool in
            forceKillCount += 1
            guard running else { return false }
            running = false
            return true
        }
        if shouldExit {
            onExit(9)
        }
    }

    /// The runner exiting on its own (an error), as opposed to being stopped.
    func crash(code: Int32) {
        let shouldExit = lock.withLock { () -> Bool in
            guard running else { return false }
            running = false
            return true
        }
        if shouldExit {
            onExit(code)
        }
    }
}

/// The node ids the fake remote server reports as connected.
private final class ConnectedRunnerNodes: @unchecked Sendable {
    private let lock = NSLock()
    private var ids: [String] = []

    func set(_ ids: [String]) { lock.withLock { self.ids = ids } }
    func all() -> [String] { lock.withLock { ids } }
}

/// The order of a supervisor's leftover-runner sweeps and launches.
private final class LockedCalls: @unchecked Sendable {
    enum Event: Equatable {
        case stopped(String, Set<Int32>)
        case launched(String)
    }

    private let lock = NSLock()
    private var recorded: [Event] = []

    func stopped(_ dir: URL, _ excluding: Set<Int32>) {
        lock.withLock { recorded.append(.stopped(dir.path, excluding)) }
    }

    func launched(_ dir: URL) { lock.withLock { recorded.append(.launched(dir.path)) } }
    func events() -> [Event] { lock.withLock { recorded } }
}

private final class RecordedHTTPRequests: @unchecked Sendable {
    struct Entry: Sendable {
        let method: String
        let path: String
        let authHeader: String?
        let cookieHeader: String?
        let body: Data?
    }

    private let lock = NSLock()
    private var entries: [Entry] = []

    func record(_ request: URLRequest) {
        let entry = Entry(
            method: request.httpMethod ?? "GET",
            path: request.url?.path ?? "",
            authHeader: request.value(forHTTPHeaderField: "Authorization"),
            cookieHeader: request.value(forHTTPHeaderField: "Cookie"),
            body: request.httpBody
        )
        lock.withLock { entries.append(entry) }
    }

    func all() -> [Entry] {
        lock.withLock { entries }
    }
}

private func makeTempDataDirectory() throws -> URL {
    let dir = FileManager.default.temporaryDirectory
        .appendingPathComponent("vesper-profile-tests-\(UUID().uuidString)", isDirectory: true)
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    return dir
}

@MainActor
@Suite("ServerProfileConnection")
struct ServerProfileConnectionTests {
    @Test("Connection resolves vcd_ and vcmp_ tokens to bearer auth and local tokens to cookie auth")
    func connectionAuthResolution() throws {
        let remoteURL = try #require(URL(string: "https://vesper.tailnet.ts.net"))
        let localURL = try #require(URL(string: "http://127.0.0.1:8080"))

        let deviceConn = Connection(
            baseURL: remoteURL,
            sessionToken: "vcd_owner_secret_token",
            profileId: "remote-studio"
        )
        #expect(deviceConn.auth == .bearer("vcd_owner_secret_token"))
        #expect(deviceConn.sessionToken == "vcd_owner_secret_token")
        #expect(deviceConn.profileId == "remote-studio")
        let bearerPluginAuth = Services.desktopPluginCredentials(for: deviceConn.auth)
        #expect(bearerPluginAuth.sessionCookie == nil)
        #expect(bearerPluginAuth.bearerToken == "vcd_owner_secret_token")

        let companionConn = Connection(
            baseURL: remoteURL,
            sessionToken: "vcmp_paired_token",
            profileId: "paired-studio"
        )
        #expect(companionConn.auth == .bearer("vcmp_paired_token"))

        let localConn = Connection(
            baseURL: localURL,
            sessionToken: "local_session_cookie_123",
            profileId: "local"
        )
        #expect(localConn.auth == .cookie("local_session_cookie_123"))
        let cookiePluginAuth = Services.desktopPluginCredentials(for: localConn.auth)
        #expect(cookiePluginAuth.sessionCookie == "local_session_cookie_123")
        #expect(cookiePluginAuth.bearerToken == nil)

        var authedReq = URLRequest(url: remoteURL.appendingPathComponent("/api/v1/health"))
        APIClient(baseURL: deviceConn.baseURL, auth: deviceConn.auth).authorize(&authedReq)
        #expect(authedReq.value(forHTTPHeaderField: "Authorization") == "Bearer vcd_owner_secret_token")
        #expect(authedReq.value(forHTTPHeaderField: "Cookie") == nil)

        var cookieReq = URLRequest(url: localURL.appendingPathComponent("/api/v1/health"))
        APIClient(baseURL: localConn.baseURL, auth: localConn.auth).authorize(&cookieReq)
        #expect(cookieReq.value(forHTTPHeaderField: "Cookie") == "\(StackSession.cookieName)=local_session_cookie_123")
        #expect(cookieReq.value(forHTTPHeaderField: "Authorization") == nil)
    }

    @Test("A migration token is used only when there is no primary profile credential")
    func keychainFallback() throws {
        let vault = FakeProfileKeychainVault()
        let id = "remote-test"
        #expect(DesktopHost.bearer(id, vault: vault) == nil)
        try vault.write(service: SecretsKeyStore.service, account: "server-profile-token:\(id)", data: Data("fallback".utf8))
        #expect(DesktopHost.bearer(id, vault: vault) == "fallback")
        try vault.write(service: "com.vesper.desktop.server-profiles", account: id, data: Data("primary".utf8))
        #expect(DesktopHost.bearer(id, vault: vault) == "primary")
    }

    /// A fake remote server for the contributed runner tests: mints numbered
    /// enrollment tokens, accepts `PATCH /runner-nodes/{id}`, and lists the
    /// `connected` nodes as holding a Node Link session.
    private func contributedRunnerClient(
        _ requests: RecordedHTTPRequests,
        connected: ConnectedRunnerNodes = ConnectedRunnerNodes()
    ) throws -> APIClient {
        let remoteURL = try #require(URL(string: "https://vesper.tailnet.ts.net"))
        let minted = RecordedHTTPRequests()
        let transport: HTTPTransport = { req in
            requests.record(req)
            let url = req.url ?? remoteURL
            let method = req.httpMethod ?? "GET"
            var bodyData = Data("{}".utf8)
            var status = 200
            if method == "POST" && url.path == "/api/v1/runner-nodes/enrollment-tokens" {
                minted.record(req)
                status = 201
                bodyData = Data(#"{"id":"tok","enrollment_token":"vre_one_time_enroll_secret_\#(minted.all().count)"}"#.utf8)
            } else if method == "GET" && url.path == "/api/v1/runner-nodes" {
                let nodes = connected.all().map { ["id": $0, "node_id": $0, "connected": true] as [String: Any] }
                bodyData = try JSONSerialization.data(withJSONObject: ["nodes": nodes])
            }
            let resp = HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: ["Content-Type": "application/json"])!
            return (bodyData, resp)
        }
        return APIClient(baseURL: remoteURL, auth: .bearer("vcd_remote_owner_token"), transport: transport)
    }

    @Test("ContributedRunnerSupervisor runs a microVM and a host runner, scrubs secrets, passes RUNNER_ENROLL_TOKEN only via env, pauses on battery, resumes on AC, and patches ac_only")
    func contributedRunnerBatteryLifecycleAndEnvScrubbing() async throws {
        let dataDir = try makeTempDataDirectory()
        defer { try? FileManager.default.removeItem(at: dataDir) }

        let requests = RecordedHTTPRequests()
        let connected = ConnectedRunnerNodes()
        let remoteClient = try contributedRunnerClient(requests, connected: connected)

        var launchedSpecs: [ContributedRunnerLaunchSpec] = []
        var spawnedHandles: [FakeContributedRunnerProcess] = []
        var nextPid: Int32 = 4100

        let supervisor = ContributedRunnerSupervisor(
            initialOnBattery: false,
            baseEnvironmentProvider: {
                [
                    "PATH": "/usr/bin:/bin",
                    "DATABASE_URL": "postgres://vesper:secret@127.0.0.1:5432/vesper",
                    "SECRETS_KEY": "super-secret-master-key-must-not-leak",
                    "RUNNER_NODE_TOKEN": "vrn_must_not_leak",
                ]
            },
            hostNameProvider: { "Studio’s Mac" },
            binaryLocator: {
                (URL(fileURLWithPath: "/tmp/fixture/Vesper.app/Contents/Resources/bin/vesper"), nil)
            },
            launcher: { spec, onExit in
                nextPid += 1
                let handle = FakeContributedRunnerProcess(pid: nextPid, onExit: onExit)
                launchedSpecs.append(spec)
                spawnedHandles.append(handle)
                return handle
            },
            autoRestartDelay: nil,
            connectionPollInterval: nil
        )

        var profile = crProfileRemoteAuthenticated(
            id: "remote-studio",
            name: "Studio Server",
            url: "https://vesper.tailnet.ts.net",
            deviceId: "dev-studio",
            deviceName: "Studio-Mac",
            tailscaleHosts: ["vesper.tailnet.ts.net"],
            contributeLocalRunner: true,
            runnerAcOnly: true
        )

        // 1. First reconcile on AC power without node keys: one token per runner, both launched.
        await supervisor.reconcile(
            profile: profile,
            client: remoteClient,
            dataDirectory: dataDir,
            onBattery: false
        )
        // Launched, but not shown as connected until the server says so.
        #expect(supervisor.status == .starting(pid: 4101))
        #expect(supervisor.roleStatuses[.microvm] == .starting(pid: 4101))
        #expect(supervisor.roleStatuses[.host] == .starting(pid: 4102))
        #expect(launchedSpecs.map(\.role) == [.microvm, .host])

        for (spec, role) in zip(launchedSpecs, ContributedRunnerRole.allCases) {
            let stateDir = ContributedRunnerSupervisor.stateDirectory(
                dataDirectory: dataDir,
                profileId: profile.id,
                role: role
            )
            #expect(spec.stateDirectoryURL == stateDir)
            #expect(spec.arguments == [
                "runner", "connect",
                "--server-url", "https://vesper.tailnet.ts.net",
                "--data-dir", stateDir.path,
                "--node-id", "mac-studio-s-mac-\(role.rawValue)",
                "--name", role == .host ? "Studio’s Mac" : "Studio’s Mac (microVM)",
                "--ac-only",
            ])
            #expect(spec.environment["RUNNER_BACKEND"] == role.rawValue)
            // Enrollment token is strictly in environment, NEVER in CLI argv!
            #expect(!spec.arguments.contains(where: { $0.contains("vre_") }))
            #expect(spec.environment["RUNNER_ENROLL_TOKEN"]?.hasPrefix("vre_one_time_enroll_secret_") == true)
            #expect(spec.environment["RUNNER_POWER_STATE"] == "ac")
            #expect(spec.environment["DATABASE_URL"] == nil)
            #expect(spec.environment["SECRETS_KEY"] == nil)
            #expect(spec.environment["RUNNER_NODE_TOKEN"] == nil)
        }
        #expect(launchedSpecs[0].environment["RUNNER_ENROLL_TOKEN"] != launchedSpecs[1].environment["RUNNER_ENROLL_TOKEN"])

        // Simulate both `vesper runner connect` processes having enrolled.
        for role in ContributedRunnerRole.allCases {
            let stateDir = ContributedRunnerSupervisor.stateDirectory(dataDirectory: dataDir, profileId: profile.id, role: role)
            try Data("vrn_persisted_node_credential".utf8).write(to: stateDir.appendingPathComponent("node.key"))
            try Data(#"{"node_id":"mac-studio-s-mac-\#(role.rawValue)"}"#.utf8)
                .write(to: stateDir.appendingPathComponent("node.json"))
        }

        // Each runner reads as connected once the server holds its session.
        await supervisor.refreshConnections()
        #expect(supervisor.status == .starting(pid: 4101))
        connected.set(["mac-studio-s-mac-microvm"])
        await supervisor.refreshConnections()
        #expect(supervisor.roleStatuses[.microvm] == .running(pid: 4101))
        #expect(supervisor.roleStatuses[.host] == .starting(pid: 4102))
        #expect(supervisor.status == .starting(pid: 4102))
        connected.set(["mac-studio-s-mac-microvm", "mac-studio-s-mac-host"])
        await supervisor.refreshConnections()
        #expect(supervisor.status == .running(pid: 4101))
        #expect(supervisor.roleStatuses[.host] == .running(pid: 4102))
        // A runner that loses its session reads as starting again.
        connected.set(["mac-studio-s-mac-host"])
        await supervisor.refreshConnections()
        #expect(supervisor.roleStatuses[.microvm] == .starting(pid: 4101))
        connected.set([])

        // 2. Switch to battery power while runnerAcOnly == true -> SIGTERM to both, .pausedOnBattery.
        await supervisor.handleBatteryStateChanged(onBattery: true)
        #expect(supervisor.status == .pausedOnBattery)
        #expect(spawnedHandles[0].terminateCount == 1)
        #expect(spawnedHandles[1].terminateCount == 1)
        #expect(!supervisor.isProcessRunning)

        // 3. Return to AC power -> both resume without minting new enrollment tokens.
        await supervisor.handleBatteryStateChanged(onBattery: false)
        #expect(supervisor.status == .starting(pid: 4103))
        #expect(launchedSpecs.count == 4)
        for resumed in launchedSpecs[2...] {
            #expect(resumed.environment["RUNNER_ENROLL_TOKEN"] == nil)
            #expect(resumed.environment["RUNNER_POWER_STATE"] == "ac")
        }

        let enrollMintCalls = requests.all().filter {
            $0.method == "POST" && $0.path == "/api/v1/runner-nodes/enrollment-tokens"
        }
        #expect(enrollMintCalls.count == 2)
        #expect(enrollMintCalls.allSatisfy { $0.authHeader == "Bearer vcd_remote_owner_token" })

        // 4. Updating acOnly policy to false patches both runner nodes and restarts without --ac-only.
        profile.runnerAcOnly = false
        await supervisor.updateContributionSettings(
            profile: profile,
            client: remoteClient,
            dataDirectory: dataDir,
            onBattery: false
        )
        #expect(supervisor.status == .starting(pid: 4105))
        #expect(launchedSpecs.count == 6)
        #expect(!launchedSpecs[4].arguments.contains("--ac-only"))
        #expect(!launchedSpecs[5].arguments.contains("--ac-only"))
        #expect(supervisor.enrolledNodeIds == [.microvm: "mac-studio-s-mac-microvm", .host: "mac-studio-s-mac-host"])

        let patchPaths = requests.all().filter { $0.method == "PATCH" }.map(\.path)
        #expect(patchPaths == [
            "/api/v1/runner-nodes/mac-studio-s-mac-microvm",
            "/api/v1/runner-nodes/mac-studio-s-mac-host",
        ])
        for patch in requests.all().filter({ $0.method == "PATCH" }) {
            let body = try #require(patch.body)
            let json = try #require(try JSONSerialization.jsonObject(with: body) as? [String: Any])
            #expect((json["ac_only"] as? Bool) == false)
        }

        // 5. Stopping supervisor terminates both running child processes cleanly.
        await supervisor.stop()
        #expect(supervisor.status == .stopped)
        #expect(!supervisor.isProcessRunning)
        #expect(spawnedHandles[4].terminateCount == 1)
        #expect(spawnedHandles[5].terminateCount == 1)
    }

    @Test("Stopping signals every runner, waits out the grace period while they save their VMs' logins, then kills the rest")
    func stoppingWaitsTheGracePeriodThenKills() async throws {
        // A runner reads back and sends its VMs' plan logins on SIGTERM (up
        // to 5s); killed before that, a spent refresh token signs it out.
        #expect(ContributedRunnerSupervisor.defaultStopGracePeriod >= .seconds(10))

        for (exitDelay, killed) in [(Duration?.some(.milliseconds(300)), false), (nil, true)] {
            let dataDir = try makeTempDataDirectory()
            defer { try? FileManager.default.removeItem(at: dataDir) }
            let remoteClient = try contributedRunnerClient(RecordedHTTPRequests(), connected: ConnectedRunnerNodes())
            var spawned: [FakeContributedRunnerProcess] = []
            var nextPid: Int32 = 4300
            let grace: Duration = .milliseconds(800)
            let supervisor = ContributedRunnerSupervisor(
                initialOnBattery: false,
                baseEnvironmentProvider: { ["PATH": "/usr/bin:/bin"] },
                hostNameProvider: { "Studio’s Mac" },
                binaryLocator: {
                    (URL(fileURLWithPath: "/tmp/fixture/Vesper.app/Contents/Resources/bin/vesper"), nil)
                },
                launcher: { _, onExit in
                    nextPid += 1
                    let handle = FakeContributedRunnerProcess(pid: nextPid, exitDelayOnTerminate: exitDelay, onExit: onExit)
                    spawned.append(handle)
                    return handle
                },
                autoRestartDelay: nil,
                connectionPollInterval: nil,
                stopGracePeriod: grace
            )
            let profile = crProfileRemoteAuthenticated(
                id: "remote-studio",
                name: "Studio Server",
                url: "https://vesper.tailnet.ts.net",
                deviceId: "dev-studio",
                deviceName: "Studio-Mac",
                tailscaleHosts: ["vesper.tailnet.ts.net"],
                contributeLocalRunner: true,
                runnerAcOnly: false
            )
            await supervisor.reconcile(profile: profile, client: remoteClient, dataDirectory: dataDir, onBattery: false)
            #expect(spawned.count == 2)

            let started = ContinuousClock.now
            await supervisor.stop()
            let took = ContinuousClock.now - started

            #expect(!supervisor.isProcessRunning)
            for handle in spawned {
                #expect(handle.terminateCount == 1)
                #expect(handle.forceKillCount == (killed ? 1 : 0))
            }
            if killed {
                // Both were signalled at once and shared one grace period.
                #expect(took >= grace)
                #expect(took < grace * 2)
            } else {
                #expect(took < grace)
            }
        }
    }

    @Test("A contributed runner that exits shows its logged error, backs off, and doesn't re-mint tokens in a loop")
    func contributedRunnerExitShowsLoggedErrorAndBacksOff() async throws {
        let dataDir = try makeTempDataDirectory()
        defer { try? FileManager.default.removeItem(at: dataDir) }

        let requests = RecordedHTTPRequests()
        let remoteClient = try contributedRunnerClient(requests)
        var spawned: [ContributedRunnerRole: [FakeContributedRunnerProcess]] = [:]
        var nextPid: Int32 = 5100

        let supervisor = ContributedRunnerSupervisor(
            initialOnBattery: false,
            baseEnvironmentProvider: { [:] },
            hostNameProvider: { "Studio-Mac" },
            binaryLocator: { (URL(fileURLWithPath: "/tmp/fixture/vesper"), nil) },
            launcher: { spec, onExit in
                nextPid += 1
                let handle = FakeContributedRunnerProcess(pid: nextPid, onExit: onExit)
                spawned[spec.role, default: []].append(handle)
                return handle
            },
            autoRestartDelay: .seconds(60),
            connectionPollInterval: nil
        )
        let profile = crProfileRemoteAuthenticated(
            id: "remote-studio",
            name: "Studio Server",
            url: "https://vesper.tailnet.ts.net",
            deviceId: "dev-studio",
            deviceName: "Studio-Mac",
            tailscaleHosts: [],
            contributeLocalRunner: true,
            runnerAcOnly: false
        )
        await supervisor.reconcile(profile: profile, client: remoteClient, dataDirectory: dataDir, onBattery: false)
        #expect(spawned[.microvm]?.count == 1)
        #expect(spawned[.host]?.count == 1)

        // The microVM runner logs why it stopped, then exits 1.
        let logURL = ContributedRunnerSupervisor.stateDirectory(dataDirectory: dataDir, profileId: profile.id, role: .microvm)
            .appendingPathComponent("runner.log")
        try Data(#"""
        {"time":"t","level":"INFO","msg":"starting"}
        {"time":"t","level":"ERROR","msg":"exit","err":"start the microVM backend: microvm kernel (vmlinux) not found"}
        not json

        """#.utf8).write(to: logURL)
        spawned[.microvm]?[0].crash(code: 1)
        await Task.yield()
        for _ in 0..<50 where supervisor.roleStatuses[.microvm] == .starting(pid: 5101) {
            try await Task.sleep(for: .milliseconds(10))
        }

        #expect(supervisor.roleStatuses[.microvm] == .error("start the microVM backend: microvm kernel (vmlinux) not found"))
        #expect(supervisor.roleStatuses[.host] == .starting(pid: 5102))
        #expect(supervisor.status == .error("microVM runner: start the microVM backend: microvm kernel (vmlinux) not found"))

        // Nothing restarts it (or mints a token) before its backoff is up.
        try await Task.sleep(for: .milliseconds(200))
        #expect(spawned[.microvm]?.count == 1)
        #expect(requests.all().filter { $0.method == "POST" }.count == 2)

        // A power change (like a settings change) retries it right away; the
        // healthy host runner keeps running.
        await supervisor.handleBatteryStateChanged(onBattery: false)
        #expect(requests.all().filter { $0.method == "POST" }.count == 3)
        #expect(spawned[.microvm]?.count == 2)
        #expect(spawned[.host]?.count == 1)

        // Errors an earlier launch logged aren't attributed to the next one.
        let logSize = UInt64(try Data(contentsOf: logURL).count)
        #expect(ContributedRunnerSupervisor.lastRunnerError(logURL: logURL, offset: logSize) == nil)
        #expect(ContributedRunnerSupervisor.lastRunnerError(logURL: logURL)?.contains("vmlinux") == true)

        await supervisor.stop()
    }

    @Test("Each contributed runner launch first stops leftover runners on its state directory, sparing this supervisor's own")
    func contributedRunnerLaunchStopsLeftoverRunnersFirst() async throws {
        let dataDir = try makeTempDataDirectory()
        defer { try? FileManager.default.removeItem(at: dataDir) }

        let requests = RecordedHTTPRequests()
        let remoteClient = try contributedRunnerClient(requests)
        var spawned: [ContributedRunnerRole: [FakeContributedRunnerProcess]] = [:]
        var nextPid: Int32 = 5200
        // (state directory, pids spared, runners launched before the call)
        let calls = LockedCalls()

        let supervisor = ContributedRunnerSupervisor(
            initialOnBattery: false,
            baseEnvironmentProvider: { [:] },
            hostNameProvider: { "Studio-Mac" },
            binaryLocator: { (URL(fileURLWithPath: "/tmp/fixture/vesper"), nil) },
            launcher: { spec, onExit in
                nextPid += 1
                let handle = FakeContributedRunnerProcess(pid: nextPid, onExit: onExit)
                spawned[spec.role, default: []].append(handle)
                calls.launched(spec.stateDirectoryURL)
                return handle
            },
            autoRestartDelay: .seconds(60),
            connectionPollInterval: nil,
            leftoverRunnerStopper: { stateDirectory, excluding in
                calls.stopped(stateDirectory, excluding)
            }
        )
        let profile = crProfileRemoteAuthenticated(
            id: "remote-studio",
            name: "Studio Server",
            url: "https://vesper.tailnet.ts.net",
            deviceId: "dev-studio",
            deviceName: "Studio-Mac",
            tailscaleHosts: [],
            contributeLocalRunner: true,
            runnerAcOnly: false
        )
        await supervisor.reconcile(profile: profile, client: remoteClient, dataDirectory: dataDir, onBattery: false)
        let microvmDir = ContributedRunnerSupervisor.stateDirectory(dataDirectory: dataDir, profileId: profile.id, role: .microvm)
        let hostDir = ContributedRunnerSupervisor.stateDirectory(dataDirectory: dataDir, profileId: profile.id, role: .host)

        // Each role's directory is cleared right before its runner launches,
        // and the runner already launched for the other role is spared.
        let microvmPid = try #require(spawned[.microvm]?.first?.processIdentifier)
        #expect(calls.events() == [
            .stopped(microvmDir.path, []),
            .launched(microvmDir.path),
            .stopped(hostDir.path, [microvmPid]),
            .launched(hostDir.path),
        ])

        // A running runner is left alone: nothing is cleared without a launch.
        await supervisor.handleBatteryStateChanged(onBattery: false)
        #expect(calls.events().count == 4)

        await supervisor.stop()
    }

    @Test("Contributed runner node ids are stable per Mac and distinct per role")
    func contributedRunnerNodeIds() {
        #expect(ContributedRunnerSupervisor.nodeId(hostName: "Liam’s MacBook Pro", role: .microvm) == "mac-liam-s-macbook-pro-microvm")
        #expect(ContributedRunnerSupervisor.nodeId(hostName: "Liam’s MacBook Pro", role: .host) == "mac-liam-s-macbook-pro-host")
        #expect(ContributedRunnerSupervisor.nodeId(hostName: "  ", role: .host) == "mac-runner-host")
        #expect(ContributedRunnerSupervisor.nodeName(hostName: "Studio", role: .host) == "Studio")
        #expect(ContributedRunnerSupervisor.nodeName(hostName: "Studio", role: .microvm) == "Studio (microVM)")
    }

    @Test("MacServerProfilesController IPC saves, toggles runner, selects embedded, and removes profiles")
    func serverProfilesIPCLifecycle() throws {
        let dataDir = try makeTempDataDirectory()
        defer { try? FileManager.default.removeItem(at: dataDir) }

        let controller = MacServerProfilesController(isScratchRunOverride: true)
        var events: [[String: Any]] = []
        let emit: @MainActor ([String: Any]) -> Void = { events.append($0) }

        controller.handleIPC(
            [
                "op": "save",
                "setActive": true,
                "token": "vcd_ipc_secret_token",
                "profile": [
                    "id": "remote-ipc",
                    "name": "IPC Studio",
                    "kind": "remote_server",
                    "auth_mode": "bearer",
                    "url": "https://ipc.tailnet.ts.net",
                    "tailscale_hosts": ["100.64.0.10"],
                    "contribute_local_runner": false,
                    "runner_ac_only": true,
                ],
            ],
            dataDirectory: dataDir,
            services: nil,
            emit: emit
        )
        let savedEvent = try #require(events.last?["profileEvent"] as? [String: Any])
        #expect(savedEvent["ok"] as? Bool == true)
        #expect(savedEvent["restartRequired"] as? Bool == true)
        #expect(controller.loadBearerToken(for: "remote-ipc", dataDirectory: dataDir) == "vcd_ipc_secret_token")

        controller.handleIPC(
            ["op": "runner", "id": "remote-ipc", "contribute": true, "acOnly": false],
            dataDirectory: dataDir,
            services: nil,
            emit: emit
        )
        let store = controller.store(dataDirectory: dataDir)
        let updated = try #require(store.profiles.first(where: { $0.id == "remote-ipc" }))
        #expect(updated.contributeLocalRunner == true)
        #expect(updated.runnerAcOnly == false)

        controller.handleIPC(
            ["op": "activate", "id": "embedded-local"],
            dataDirectory: dataDir,
            services: nil,
            emit: emit
        )
        #expect(store.activeProfile?.id == "embedded-local")

        controller.handleIPC(
            ["op": "remove", "id": "remote-ipc"],
            dataDirectory: dataDir,
            services: nil,
            emit: emit
        )
        #expect(store.profiles.contains(where: { $0.id == "remote-ipc" }) == false)
        #expect(controller.loadBearerToken(for: "remote-ipc", dataDirectory: dataDir) == nil)
    }
}
