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

    init(pid: Int32, onExit: @escaping @Sendable (Int32) -> Void) {
        self.processIdentifier = pid
        self.onExit = onExit
    }

    var isRunning: Bool {
        lock.withLock { running }
    }

    func terminate() {
        let shouldExit = lock.withLock { () -> Bool in
            terminateCount += 1
            guard running else { return false }
            running = false
            return true
        }
        if shouldExit {
            onExit(0)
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

    @Test("ContributedRunnerSupervisor scrubs secrets, passes RUNNER_ENROLL_TOKEN only via env, pauses on battery, resumes on AC, and patches ac_only")
    func contributedRunnerBatteryLifecycleAndEnvScrubbing() async throws {
        let dataDir = try makeTempDataDirectory()
        defer { try? FileManager.default.removeItem(at: dataDir) }

        let requests = RecordedHTTPRequests()
        let remoteURL = try #require(URL(string: "https://vesper.tailnet.ts.net"))
        let transport: HTTPTransport = { req in
            requests.record(req)
            let url = req.url ?? remoteURL
            let path = url.path
            let method = req.httpMethod ?? "GET"
            let bodyData: Data
            let status: Int
            if method == "POST" && path == "/api/v1/runner-nodes/enrollment-tokens" {
                status = 201
                bodyData = Data(#"{"id":"tok-1","label":"Mac","enrollment_token":"vre_one_time_enroll_secret","expires_at":"2026-12-12T16:00:00Z"}"#.utf8)
            } else if method == "GET" && path == "/api/v1/runner-nodes" {
                status = 200
                bodyData = Data(#"{"nodes":[{"id":"node-Studio-Mac","node_id":"node-Studio-Mac","name":"Studio-Mac","hostname":"Studio-Mac"}]}"#.utf8)
            } else if method == "PATCH" && path == "/api/v1/runner-nodes/node-Studio-Mac" {
                status = 200
                bodyData = Data(#"{"id":"node-Studio-Mac","ac_only":false}"#.utf8)
            } else {
                status = 200
                bodyData = Data("{}".utf8)
            }
            let resp = HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: ["Content-Type": "application/json"])!
            return (bodyData, resp)
        }
        let remoteClient = APIClient(
            baseURL: remoteURL,
            auth: .bearer("vcd_remote_owner_token"),
            transport: transport
        )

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
                ]
            },
            hostNameProvider: { "Studio-Mac" },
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
            autoRestartDelay: nil
        )

        var profile = crProfileRemoteAuthenticated(
            id: "remote-studio",
            name: "Studio Server",
            url: remoteURL.absoluteString,
            deviceId: "dev-studio",
            deviceName: "Studio-Mac",
            tailscaleHosts: ["vesper.tailnet.ts.net"],
            contributeLocalRunner: true,
            runnerAcOnly: true
        )

        // 1. First reconcile on AC power without node.key: mints vre_ token & launches child cleanly.
        await supervisor.reconcile(
            profile: profile,
            client: remoteClient,
            dataDirectory: dataDir,
            onBattery: false
        )
        #expect(supervisor.status == .running(pid: 4101))
        #expect(launchedSpecs.count == 1)

        let firstSpec = try #require(launchedSpecs.first)
        let expectedStateDir = ContributedRunnerSupervisor.stateDirectory(
            dataDirectory: dataDir,
            profileId: profile.id
        )
        #expect(firstSpec.arguments == [
            "runner", "connect",
            "--server-url", "https://vesper.tailnet.ts.net",
            "--data-dir", expectedStateDir.path,
            "--name", "Studio-Mac",
            "--ac-only",
        ])
        // Enrollment token is strictly in environment, NEVER in CLI argv!
        #expect(!firstSpec.arguments.contains(where: { $0.contains("vre_") }))
        #expect(firstSpec.environment["RUNNER_ENROLL_TOKEN"] == "vre_one_time_enroll_secret")
        #expect(firstSpec.environment["RUNNER_POWER_STATE"] == "ac")
        #expect(firstSpec.environment["DATABASE_URL"] == nil)
        #expect(firstSpec.environment["SECRETS_KEY"] == nil)

        // Simulate `vesper runner connect` having persisted `<stateDir>/node.key` after enrollment.
        try Data("vrn_persisted_node_credential".utf8).write(
            to: expectedStateDir.appendingPathComponent("node.key")
        )

        // 2. Switch to battery power while runnerAcOnly == true -> sends SIGTERM & sets .pausedOnBattery.
        await supervisor.handleBatteryStateChanged(onBattery: true)
        #expect(supervisor.status == .pausedOnBattery)
        #expect(spawnedHandles[0].terminateCount == 1)
        #expect(!supervisor.isProcessRunning)

        // 3. Return to AC power -> resumes automatically without minting a new enrollment token!
        await supervisor.handleBatteryStateChanged(onBattery: false)
        #expect(supervisor.status == .running(pid: 4102))
        #expect(launchedSpecs.count == 2)
        let resumedSpec = launchedSpecs[1]
        #expect(resumedSpec.environment["RUNNER_ENROLL_TOKEN"] == nil)
        #expect(resumedSpec.environment["RUNNER_POWER_STATE"] == "ac")
        #expect(resumedSpec.environment["DATABASE_URL"] == nil)
        #expect(resumedSpec.environment["SECRETS_KEY"] == nil)

        let enrollMintCalls = requests.all().filter {
            $0.method == "POST" && $0.path == "/api/v1/runner-nodes/enrollment-tokens"
        }
        #expect(enrollMintCalls.count == 1)
        #expect(enrollMintCalls[0].authHeader == "Bearer vcd_remote_owner_token")

        // 4. Updating acOnly policy to false patches remote runner node and restarts without --ac-only.
        profile.runnerAcOnly = false
        await supervisor.updateContributionSettings(
            profile: profile,
            client: remoteClient,
            dataDirectory: dataDir,
            onBattery: false
        )
        #expect(supervisor.status == .running(pid: 4103))
        #expect(launchedSpecs.count == 3)
        #expect(!launchedSpecs[2].arguments.contains("--ac-only"))

        let patchCalls = requests.all().filter {
            $0.method == "PATCH" && $0.path == "/api/v1/runner-nodes/node-Studio-Mac"
        }
        #expect(patchCalls.count == 1)
        if let patchBody = patchCalls.first?.body,
           let json = try? JSONSerialization.jsonObject(with: patchBody) as? [String: Any]
        {
            #expect((json["ac_only"] as? Bool) == false)
        } else {
            Issue.record("Expected JSON body on PATCH /api/v1/runner-nodes/node-Studio-Mac")
        }

        // 5. Stopping supervisor terminates running child process cleanly.
        await supervisor.stop()
        #expect(supervisor.status == .stopped)
        #expect(!supervisor.isProcessRunning)
        #expect(spawnedHandles[2].terminateCount == 1)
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
