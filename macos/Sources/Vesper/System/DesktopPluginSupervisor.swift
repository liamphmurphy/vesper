import Foundation
import OSLog
import VesperCore

/// Supervises local desktop-hosted MCP plugin processes and bridges them to the
/// Vesper server over `/api/v1/desktop-plugins/ws`.
///
/// All child `Process` lifecycle and pipe I/O is isolated inside
/// `ManagedPluginProcessRunner` so `@MainActor` UI state never blocks on pipes.
@MainActor
@Observable
final class DesktopPluginSupervisor {
    private(set) var isConnected: Bool = false
    private(set) var hostName: String
    private(set) var deviceId: String
    private(set) var pluginStates: [String: DesktopPluginState] = [:]
    private(set) var lastError: String?

    @ObservationIgnored private let logger = Logger(
        subsystem: "com.vesper.macos",
        category: "DesktopPluginSupervisor"
    )
    @ObservationIgnored private let runner: ManagedPluginProcessRunner
    @ObservationIgnored private let appVersion: String

    @ObservationIgnored private var baseURL: URL?
    @ObservationIgnored private var sessionCookie: String?
    @ObservationIgnored private var bearerToken: String?
    @ObservationIgnored private var worktreePathsProvider: (@Sendable () -> [String: String])?
    @ObservationIgnored private var worktreePaths: [String: String] = [:]
    @ObservationIgnored private var isStarted: Bool = false
    @ObservationIgnored private var heartbeatIntervalSec: Int = 20

    @ObservationIgnored private var connectionLoopTask: Task<Void, Never>?
    @ObservationIgnored private var heartbeatTask: Task<Void, Never>?
    @ObservationIgnored private var reaperTask: Task<Void, Never>?
    @ObservationIgnored private var activeSession: URLSession?
    @ObservationIgnored private var activeSocket: URLSessionWebSocketTask?

    private static let deviceIdDefaultsKey = "vesper.desktopPlugin.deviceId"

    init(
        deviceId: String? = nil,
        hostName: String? = nil,
        pluginsRootDir: URL? = nil,
        appVersion: String? = nil
    ) {
        if let deviceId, !deviceId.isEmpty {
            self.deviceId = deviceId
        } else if let stored = UserDefaults.standard.string(forKey: Self.deviceIdDefaultsKey),
                  !stored.isEmpty
        {
            self.deviceId = stored
        } else {
            let generated = UUID().uuidString.lowercased()
            UserDefaults.standard.set(generated, forKey: Self.deviceIdDefaultsKey)
            self.deviceId = generated
        }

        self.hostName = hostName
            ?? Host.current().localizedName
            ?? ProcessInfo.processInfo.hostName

        let resolvedRoot: URL
        if let pluginsRootDir {
            resolvedRoot = pluginsRootDir
        } else {
            let appSupport = FileManager.default.urls(
                for: .applicationSupportDirectory,
                in: .userDomainMask
            ).first ?? FileManager.default.homeDirectoryForCurrentUser
                .appendingPathComponent("Library/Application Support", isDirectory: true)
            resolvedRoot = appSupport
                .appendingPathComponent("Vesper", isDirectory: true)
                .appendingPathComponent("plugins", isDirectory: true)
        }
        self.runner = ManagedPluginProcessRunner(pluginsRootDir: resolvedRoot)
        self.appVersion = appVersion
            ?? (Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String)
            ?? "dev"
    }

    func start(
        baseURL: URL,
        sessionCookie: String?,
        bearerToken: String?,
        worktreePathsProvider: @escaping @Sendable () -> [String: String]
    ) {
        stop()
        self.baseURL = baseURL
        self.sessionCookie = sessionCookie
        self.bearerToken = bearerToken
        self.worktreePathsProvider = worktreePathsProvider
        self.worktreePaths = worktreePathsProvider()
        self.isStarted = true
        self.lastError = nil

        connectionLoopTask = Task { @MainActor [weak self] in
            await self?.runConnectionLoop()
        }
        reaperTask = Task { @MainActor [weak self] in
            await self?.runIdleReaperLoop()
        }
    }

    func stop() {
        isStarted = false
        isConnected = false

        connectionLoopTask?.cancel()
        connectionLoopTask = nil
        heartbeatTask?.cancel()
        heartbeatTask = nil
        reaperTask?.cancel()
        reaperTask = nil

        activeSocket?.cancel(with: .normalClosure, reason: nil)
        activeSocket = nil
        activeSession?.invalidateAndCancel()
        activeSession = nil

        let runner = self.runner
        Task {
            await runner.stopAll()
        }
        pluginStates.removeAll()
    }

    func updateWorktreePaths(_ paths: [String: String]) {
        worktreePaths = paths
        if isConnected, let socket = activeSocket {
            Task { @MainActor [weak self] in
                await self?.sendHeartbeat(on: socket)
            }
        }
    }

    // MARK: - WebSocket Loop

    private func runConnectionLoop() async {
        var attempt = 0
        while isStarted && !Task.isCancelled {
            guard let baseURL,
                  let wsURL = DesktopPluginLogic.webSocketURL(baseURL: baseURL)
            else {
                lastError = "Invalid Vesper API base URL for desktop plugins."
                return
            }

            let connectedThisAttempt = await connectAndReceive(wsURL: wsURL, baseURL: baseURL)
            guard isStarted && !Task.isCancelled else { break }

            if connectedThisAttempt {
                attempt = 0
            }
            let delay = DesktopPluginLogic.reconnectBackoffSeconds(attempt: attempt)
            attempt += 1
            try? await Task.sleep(for: .seconds(delay))
        }
    }

    private func connectAndReceive(wsURL: URL, baseURL: URL) async -> Bool {
        var request = URLRequest(url: wsURL)
        if let bearerToken, !bearerToken.isEmpty {
            request.setValue("Bearer \(bearerToken)", forHTTPHeaderField: "Authorization")
        }
        if let sessionCookie, !sessionCookie.isEmpty {
            let cookieHeader = sessionCookie.contains("=")
                ? sessionCookie
                : "vesper_session=\(sessionCookie)"
            request.setValue(cookieHeader, forHTTPHeaderField: "Cookie")
        }
        if let origin = DevTerminalLogic.origin(of: baseURL) {
            request.setValue(origin, forHTTPHeaderField: "Origin")
        }

        var didOpen = false
        let delegate = PluginSocketDelegate(
            onOpen: { [weak self] task in
                Task { @MainActor in
                    await self?.handleSocketOpened(task)
                }
            },
            onClose: { [weak self] task in
                Task { @MainActor in
                    self?.handleSocketClosed(task)
                }
            }
        )

        let config = URLSessionConfiguration.ephemeral
        config.httpShouldSetCookies = false
        config.httpCookieStorage = nil
        let session = URLSession(configuration: config, delegate: delegate, delegateQueue: nil)
        let socket = session.webSocketTask(with: request)
        socket.maximumMessageSize = 16 << 20 // 16 MiB for bundle deploys

        activeSession = session
        activeSocket = socket
        socket.resume()

        while isStarted && !Task.isCancelled {
            let message: URLSessionWebSocketTask.Message
            do {
                message = try await socket.receive()
            } catch {
                if isStarted && !Task.isCancelled {
                    lastError = error.localizedDescription
                    logger.warning("Desktop plugin WebSocket receive error: \(error.localizedDescription, privacy: .public)")
                }
                break
            }

            didOpen = true
            let data: Data
            switch message {
            case .string(let text):
                data = Data(text.utf8)
            case .data(let raw):
                data = raw
            @unknown default:
                continue
            }

            handleServerData(data, socket: socket)
        }

        heartbeatTask?.cancel()
        heartbeatTask = nil
        if activeSocket === socket {
            activeSocket = nil
            isConnected = false
        }
        socket.cancel(with: .goingAway, reason: nil)
        session.finishTasksAndInvalidate()
        if activeSession === session {
            activeSession = nil
        }
        return didOpen
    }

    private func handleSocketOpened(_ socket: URLSessionWebSocketTask) async {
        guard socket === activeSocket, isStarted else { return }
        isConnected = true
        lastError = nil
        await sendHello(on: socket)
        startHeartbeatLoop(on: socket)
    }

    private func handleSocketClosed(_ socket: URLSessionWebSocketTask) {
        guard socket === activeSocket else { return }
        heartbeatTask?.cancel()
        heartbeatTask = nil
        isConnected = false
    }

    private func sendHello(on socket: URLSessionWebSocketTask) async {
        if let provider = worktreePathsProvider {
            worktreePaths = provider()
        }
        let states = await runner.allStates()
        pluginStates = Dictionary(uniqueKeysWithValues: states.map { ($0.connectorId, $0) })
        let frame = DesktopClientFrame.hello(
            deviceId: deviceId,
            hostName: hostName,
            platform: "macos",
            version: appVersion,
            plugins: states,
            worktreePaths: worktreePaths
        )
        await sendClientFrame(frame, on: socket)
    }

    private func startHeartbeatLoop(on socket: URLSessionWebSocketTask) {
        heartbeatTask?.cancel()
        heartbeatTask = Task { @MainActor [weak self] in
            while let self, self.isStarted, !Task.isCancelled, self.activeSocket === socket {
                let interval = max(5, self.heartbeatIntervalSec)
                try? await Task.sleep(for: .seconds(interval))
                guard !Task.isCancelled, self.isStarted, self.activeSocket === socket else { break }
                await self.sendHeartbeat(on: socket)
            }
        }
    }

    private func sendHeartbeat(on socket: URLSessionWebSocketTask) async {
        if let provider = worktreePathsProvider {
            worktreePaths = provider()
        }
        let states = await runner.allStates()
        pluginStates = Dictionary(uniqueKeysWithValues: states.map { ($0.connectorId, $0) })
        let frame = DesktopClientFrame.heartbeat(
            deviceId: deviceId,
            plugins: states,
            worktreePaths: worktreePaths
        )
        await sendClientFrame(frame, on: socket)
    }

    private func sendClientFrame(_ frame: DesktopClientFrame, on socket: URLSessionWebSocketTask) async {
        do {
            let encoded = try JSONEncoder().encode(frame)
            guard let text = String(data: encoded, encoding: .utf8) else { return }
            try await socket.send(.string(text))
        } catch {
            if isStarted {
                lastError = error.localizedDescription
            }
        }
    }

    private func handleServerData(_ data: Data, socket: URLSessionWebSocketTask) {
        do {
            let frame = try JSONDecoder().decode(DesktopServerFrame.self, from: data)
            switch frame {
            case let .welcome(_, _, heartbeatInterval):
                isConnected = true
                lastError = nil
                if let heartbeatInterval, heartbeatInterval >= 5 {
                    heartbeatIntervalSec = heartbeatInterval
                }
            case let .rpcRequest(requestId, method, payload):
                Task { @MainActor [weak self] in
                    await self?.dispatchRpcRequest(
                        requestId: requestId,
                        method: method,
                        payload: payload,
                        socket: socket
                    )
                }
            }
        } catch {
            logger.error("Failed to decode DesktopServerFrame: \(error.localizedDescription, privacy: .public)")
        }
    }

    // MARK: - RPC Dispatch

    private func dispatchRpcRequest(
        requestId: String,
        method: String,
        payload: JSONValue,
        socket: URLSessionWebSocketTask
    ) async {
        if let provider = worktreePathsProvider {
            worktreePaths = provider()
        }
        let currentWorktreePaths = worktreePaths
        let runner = self.runner

        let response: DesktopClientFrame
        do {
            let result = try await runner.handleRpc(
                method: method,
                payload: payload,
                worktreePaths: currentWorktreePaths
            )
            response = .rpcResponse(requestId: requestId, ok: true, result: result, error: nil)
        } catch {
            response = .rpcResponse(
                requestId: requestId,
                ok: false,
                result: nil,
                error: error.localizedDescription
            )
        }

        let states = await runner.allStates()
        pluginStates = Dictionary(uniqueKeysWithValues: states.map { ($0.connectorId, $0) })
        await sendClientFrame(response, on: socket)
    }

    // MARK: - Idle Reaper

    private func runIdleReaperLoop() async {
        while isStarted && !Task.isCancelled {
            try? await Task.sleep(for: .seconds(30))
            guard isStarted && !Task.isCancelled else { break }
            let reaped = await runner.reapIdleProcesses()
            if !reaped.isEmpty {
                let states = await runner.allStates()
                pluginStates = Dictionary(uniqueKeysWithValues: states.map { ($0.connectorId, $0) })
            }
        }
    }
}

// MARK: - WebSocket Delegate

private final class PluginSocketDelegate: NSObject, URLSessionWebSocketDelegate, Sendable {
    let onOpen: @Sendable (URLSessionWebSocketTask) -> Void
    let onClose: @Sendable (URLSessionWebSocketTask) -> Void

    init(
        onOpen: @escaping @Sendable (URLSessionWebSocketTask) -> Void,
        onClose: @escaping @Sendable (URLSessionWebSocketTask) -> Void
    ) {
        self.onOpen = onOpen
        self.onClose = onClose
    }

    func urlSession(
        _ session: URLSession,
        webSocketTask: URLSessionWebSocketTask,
        didOpenWithProtocol protocol: String?
    ) {
        onOpen(webSocketTask)
    }

    func urlSession(
        _ session: URLSession,
        webSocketTask: URLSessionWebSocketTask,
        didCloseWith closeCode: URLSessionWebSocketTask.CloseCode,
        reason: Data?
    ) {
        onClose(webSocketTask)
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: (any Error)?) {
        if let socket = task as? URLSessionWebSocketTask {
            onClose(socket)
        }
    }
}

// MARK: - Process Runner Actor

/// Isolates all child `Process` spawning, stdio JSON-RPC 2.0 framing, stderr
/// log buffering, idle reaping, and bundle filesystem writes off `@MainActor`.
actor ManagedPluginProcessRunner {
    private static let defaultIdleTimeoutSec = 300
    private static let maxLogLinesPerPlugin = 500
    private static let mcpInitializeTimeoutSec: Double = 30
    private static let mcpCallTimeoutSec: Double = 60

    private struct LaunchConfig: Sendable {
        let connectorId: String
        let slug: String
        let sourceType: String
        let spec: DesktopPluginLaunchSpec
        let bundleDir: URL?
    }

    private final class ManagedProcess {
        let connectorId: String
        let slug: String
        let process: Process
        let stdinPipe: Pipe
        let stdoutPipe: Pipe
        let stderrPipe: Pipe
        var stdoutBuffer = Data()
        var stderrBuffer = Data()
        var nextRequestId: Int = 1
        var pendingRequests: [Int: CheckedContinuation<JSONValue, any Error>] = [:]
        var lastUsedAt: Date
        let idleTimeoutSec: Int
        let startedAt: String

        init(
            connectorId: String,
            slug: String,
            process: Process,
            stdinPipe: Pipe,
            stdoutPipe: Pipe,
            stderrPipe: Pipe,
            idleTimeoutSec: Int
        ) {
            self.connectorId = connectorId
            self.slug = slug
            self.process = process
            self.stdinPipe = stdinPipe
            self.stdoutPipe = stdoutPipe
            self.stderrPipe = stderrPipe
            self.lastUsedAt = Date()
            self.idleTimeoutSec = max(10, idleTimeoutSec)
            self.startedAt = Date().ISO8601Format()
        }
    }

    private let pluginsRootDir: URL
    private var processes: [String: ManagedProcess] = [:]
    private var configs: [String: LaunchConfig] = [:]
    private var states: [String: DesktopPluginState] = [:]
    private var logs: [String: [DesktopLogLine]] = [:]

    init(pluginsRootDir: URL) {
        self.pluginsRootDir = pluginsRootDir
    }

    func allStates() -> [DesktopPluginState] {
        states.values.sorted { $0.connectorId < $1.connectorId }
    }

    func stopAll() {
        let ids = Array(processes.keys)
        for id in ids {
            terminateProcess(connectorId: id, reason: "Supervisor stopped")
        }
    }

    func reapIdleProcesses(now: Date = Date()) -> [String] {
        var reaped: [String] = []
        for (connectorId, proc) in processes {
            if now.timeIntervalSince(proc.lastUsedAt) >= Double(proc.idleTimeoutSec) {
                reaped.append(connectorId)
            }
        }
        for id in reaped {
            appendLog(connectorId: id, stream: "supervisor", message: "Stopping idle plugin process")
            terminateProcess(connectorId: id, reason: "Idle timeout exceeded")
        }
        return reaped
    }

    // MARK: - RPC Entry Point

    func handleRpc(
        method: String,
        payload: JSONValue,
        worktreePaths: [String: String]
    ) async throws -> JSONValue {
        let normalized = method.hasPrefix("plugin.") ? String(method.dropFirst("plugin.".count)) : method
        switch normalized {
        case "probe":
            return try await handleProbe(payload: payload, worktreePaths: worktreePaths)
        case "call_tool":
            return try await handleCallTool(payload: payload, worktreePaths: worktreePaths)
        case "stop":
            return try handleStop(payload: payload)
        case "restart":
            return try await handleRestart(payload: payload, worktreePaths: worktreePaths)
        case "logs":
            return try handleLogs(payload: payload)
        case "deploy_bundle":
            return try await handleDeployBundle(payload: payload, worktreePaths: worktreePaths)
        case "rollback_bundle":
            return try await handleRollbackBundle(payload: payload, worktreePaths: worktreePaths)
        default:
            throw DesktopPluginError.protocolError("Unknown RPC method: \(method)")
        }
    }

    // MARK: - RPC Handlers

    private func handleProbe(
        payload: JSONValue,
        worktreePaths: [String: String]
    ) async throws -> JSONValue {
        let savedConnectorId = payload["connector_id"]?.stringValue
            .flatMap { $0.isEmpty ? nil : $0 }
        let connectorId = savedConnectorId ?? "ephemeral-\(UUID().uuidString)"
        let slug = payload["slug"]?.stringValue ?? connectorId
        let alreadyRunning = processes[connectorId]?.process.isRunning == true
        let keepRunning = boolValue(payload["keep_running"]) ?? alreadyRunning

        if alreadyRunning, let existing = processes[connectorId] {
            existing.lastUsedAt = Date()
            let tools = try await listTools(on: existing)
            return .object(["tools": .array(tools)])
        }

        // An unsaved spec gets a throwaway bundle copy; nothing launches from it again.
        defer {
            if savedConnectorId == nil, !keepRunning {
                try? FileManager.default.removeItem(
                    at: pluginsRootDir.appendingPathComponent(connectorId, isDirectory: true)
                )
            }
        }
        let config = try materializingBundle(
            parseLaunchConfig(payload: payload, connectorId: connectorId, slug: slug),
            payload: payload
        )
        let variables = buildVariables(payload: payload, worktreePaths: worktreePaths)
        let proc = try await spawnAndInitialize(config: config, variables: variables)
        do {
            let tools = try await listTools(on: proc)
            if !keepRunning {
                stopProbeProcess(proc, reason: "Probe complete")
            }
            return .object(["tools": .array(tools)])
        } catch {
            if !keepRunning {
                stopProbeProcess(proc, reason: "Probe failed")
            }
            throw error
        }
    }

    /// Stops the process a probe launched, unless another request picked it up
    /// or replaced it while the probe waited: a saved connector's probe shares
    /// its process slot with call_tool and restart.
    private func stopProbeProcess(_ proc: ManagedProcess, reason: String) {
        guard processes[proc.connectorId] === proc, proc.pendingRequests.isEmpty else { return }
        terminateProcess(connectorId: proc.connectorId, reason: reason)
    }

    private func handleCallTool(
        payload: JSONValue,
        worktreePaths: [String: String]
    ) async throws -> JSONValue {
        let connectorId = try requireString(payload, key: "connector_id")
        let slug = payload["slug"]?.stringValue ?? configs[connectorId]?.slug ?? connectorId
        let toolName = payload["tool"]?.stringValue
            ?? payload["tool_name"]?.stringValue
            ?? payload["name"]?.stringValue
            ?? ""
        guard !toolName.isEmpty else {
            throw DesktopPluginError.protocolError("call_tool requires tool")
        }
        let arguments = payload["arguments"] ?? .object([:])
        let variables = buildVariables(payload: payload, worktreePaths: worktreePaths)

        let proc: ManagedProcess
        if let existing = processes[connectorId], existing.process.isRunning {
            proc = existing
        } else {
            let config = try materializingBundle(
                parseLaunchConfig(
                    payload: payload,
                    connectorId: connectorId,
                    slug: slug,
                    fallback: configs[connectorId]
                ),
                payload: payload
            )
            proc = try await spawnAndInitialize(config: config, variables: variables)
        }

        proc.lastUsedAt = Date()
        let result = try await sendMcpRequest(
            on: proc,
            method: "tools/call",
            params: .object([
                "name": .string(toolName),
                "arguments": arguments,
            ]),
            timeoutSec: Self.mcpCallTimeoutSec
        )
        proc.lastUsedAt = Date()
        return result
    }

    private func handleStop(payload: JSONValue) throws -> JSONValue {
        let connectorId = try requireString(payload, key: "connector_id")
        terminateProcess(connectorId: connectorId, reason: "Stopped by RPC")
        return .object([
            "connector_id": .string(connectorId),
            "state": .string("stopped"),
        ])
    }

    private func handleRestart(
        payload: JSONValue,
        worktreePaths: [String: String]
    ) async throws -> JSONValue {
        let connectorId = try requireString(payload, key: "connector_id")
        let slug = payload["slug"]?.stringValue ?? configs[connectorId]?.slug ?? connectorId
        terminateProcess(connectorId: connectorId, reason: "Restarting")

        let config = try materializingBundle(
            parseLaunchConfig(
                payload: payload,
                connectorId: connectorId,
                slug: slug,
                fallback: configs[connectorId]
            ),
            payload: payload
        )
        let variables = buildVariables(payload: payload, worktreePaths: worktreePaths)
        let proc = try await spawnAndInitialize(config: config, variables: variables)
        return .object([
            "connector_id": .string(connectorId),
            "state": .string("running"),
            "pid": .int(Int(proc.process.processIdentifier)),
            "started_at": .string(proc.startedAt),
        ])
    }

    private func handleLogs(payload: JSONValue) throws -> JSONValue {
        let connectorId = try requireString(payload, key: "connector_id")
        let lines = logs[connectorId] ?? []
        let currentState = states[connectorId]
        let logValues: [JSONValue] = lines.map { line in
            .object([
                "ts": .string(line.ts),
                "stream": .string(line.stream),
                "message": .string(line.message),
            ])
        }
        var result: [String: JSONValue] = [
            "connector_id": .string(connectorId),
            "runtime_state": .string(currentState?.state ?? "stopped"),
            "lines": .array(logValues),
        ]
        if let pid = currentState?.pid {
            result["pid"] = .int(pid)
        } else {
            result["pid"] = .null
        }
        return .object(result)
    }

    private func handleDeployBundle(
        payload: JSONValue,
        worktreePaths: [String: String]
    ) async throws -> JSONValue {
        let connectorId = try requireString(payload, key: "connector_id")
        try validateConnectorIdPathComponent(connectorId)
        let slug = payload["slug"]?.stringValue ?? connectorId
        let sourceType = payload["source_type"]?.stringValue ?? "scripted_bundle"
        let spec = try decodeLaunchSpec(from: payload["launch_spec"])
        let expectedSha = payload["expected_sha256"]?.stringValue
            ?? payload["sha256"]?.stringValue
            ?? ""
        guard !expectedSha.isEmpty else {
            throw DesktopPluginError.protocolError("deploy_bundle requires expected_sha256")
        }
        let files = try decodeFilesMap(from: payload["files"])

        for path in files.keys {
            guard DesktopPluginLogic.validateBundleRelativePath(path) else {
                throw DesktopPluginError.invalidBundlePath(path)
            }
        }

        let actualSha = DesktopPluginLogic.computeBundleSHA256(spec: spec.wbSpec, files: files)
        guard actualSha == expectedSha else {
            throw DesktopPluginError.bundleChecksumMismatch(expected: expectedSha, actual: actualSha)
        }

        let bundleDir = try writeBundleFiles(connectorId: connectorId, sha256: actualSha, files: files)
        return try await activateBundle(
            connectorId: connectorId,
            slug: slug,
            sourceType: sourceType,
            spec: spec,
            bundleDir: bundleDir,
            sha256: actualSha,
            payload: payload,
            worktreePaths: worktreePaths
        )
    }

    private func handleRollbackBundle(
        payload: JSONValue,
        worktreePaths: [String: String]
    ) async throws -> JSONValue {
        let connectorId = try requireString(payload, key: "connector_id")
        try validateConnectorIdPathComponent(connectorId)
        let slug = payload["slug"]?.stringValue ?? configs[connectorId]?.slug ?? connectorId
        let sourceType = payload["source_type"]?.stringValue ?? "scripted_bundle"
        let spec = try decodeLaunchSpec(from: payload["launch_spec"])
        let expectedSha = payload["expected_sha256"]?.stringValue
            ?? payload["sha256"]?.stringValue
            ?? ""
        guard !expectedSha.isEmpty else {
            throw DesktopPluginError.protocolError("rollback_bundle requires expected_sha256")
        }
        try validateSha256PathComponent(expectedSha)

        let bundleDir: URL
        if let filesValue = payload["files"], case .object = filesValue {
            let files = try decodeFilesMap(from: filesValue)
            for path in files.keys {
                guard DesktopPluginLogic.validateBundleRelativePath(path) else {
                    throw DesktopPluginError.invalidBundlePath(path)
                }
            }
            let actualSha = DesktopPluginLogic.computeBundleSHA256(spec: spec.wbSpec, files: files)
            guard actualSha == expectedSha else {
                throw DesktopPluginError.bundleChecksumMismatch(expected: expectedSha, actual: actualSha)
            }
            bundleDir = try writeBundleFiles(connectorId: connectorId, sha256: actualSha, files: files)
        } else {
            let candidate = pluginsRootDir
                .appendingPathComponent(connectorId, isDirectory: true)
                .appendingPathComponent(expectedSha, isDirectory: true)
            var isDir: ObjCBool = false
            guard FileManager.default.fileExists(atPath: candidate.path, isDirectory: &isDir),
                  isDir.boolValue
            else {
                throw DesktopPluginError.processFailed("Rollback bundle directory not found for \(expectedSha)")
            }
            bundleDir = candidate
        }

        return try await activateBundle(
            connectorId: connectorId,
            slug: slug,
            sourceType: sourceType,
            spec: spec,
            bundleDir: bundleDir,
            sha256: expectedSha,
            payload: payload,
            worktreePaths: worktreePaths
        )
    }

    private func activateBundle(
        connectorId: String,
        slug: String,
        sourceType: String,
        spec: DesktopPluginLaunchSpec,
        bundleDir: URL,
        sha256: String,
        payload: JSONValue,
        worktreePaths: [String: String]
    ) async throws -> JSONValue {
        terminateProcess(connectorId: connectorId, reason: "Activating bundle \(sha256.prefix(12))")
        let config = LaunchConfig(
            connectorId: connectorId,
            slug: slug,
            sourceType: sourceType,
            spec: spec,
            bundleDir: bundleDir
        )
        let variables = buildVariables(payload: payload, worktreePaths: worktreePaths)
        let proc = try await spawnAndInitialize(config: config, variables: variables)
        let tools = try await listTools(on: proc)
        return .object([
            "connector_id": .string(connectorId),
            "sha256": .string(sha256),
            "bundle_dir": .string(bundleDir.path),
            "pid": .int(Int(proc.process.processIdentifier)),
            "tools": .array(tools),
        ])
    }

    // MARK: - Process Lifecycle & MCP JSON-RPC 2.0

    private func spawnAndInitialize(
        config: LaunchConfig,
        variables: [String: String]
    ) async throws -> ManagedProcess {
        terminateProcess(connectorId: config.connectorId, reason: "Replacing process")
        configs[config.connectorId] = config

        let resolved = try DesktopPluginLogic.resolveCommand(
            sourceType: config.sourceType,
            spec: config.spec.wbSpec,
            bundleDir: config.bundleDir,
            variables: variables
        )

        let process = Process()
        process.executableURL = URL(fileURLWithPath: resolved.executable)
        process.arguments = resolved.arguments

        var env = ProcessInfo.processInfo.environment
        for (key, value) in resolved.environment {
            env[key] = value
        }
        process.environment = env

        if let workingDir = resolved.workingDirectory {
            process.currentDirectoryURL = URL(fileURLWithPath: workingDir, isDirectory: true)
        }

        let stdinPipe = Pipe()
        let stdoutPipe = Pipe()
        let stderrPipe = Pipe()
        process.standardInput = stdinPipe
        process.standardOutput = stdoutPipe
        process.standardError = stderrPipe

        let idleTimeout = config.spec.idleTimeoutSec ?? Self.defaultIdleTimeoutSec
        let managed = ManagedProcess(
            connectorId: config.connectorId,
            slug: config.slug,
            process: process,
            stdinPipe: stdinPipe,
            stdoutPipe: stdoutPipe,
            stderrPipe: stderrPipe,
            idleTimeoutSec: idleTimeout
        )

        let connectorId = config.connectorId
        stdoutPipe.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            if data.isEmpty {
                handle.readabilityHandler = nil
                Task { await self?.handleStdoutEOF(connectorId: connectorId) }
            } else {
                Task { await self?.handleStdoutData(connectorId: connectorId, data: data) }
            }
        }
        stderrPipe.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            if data.isEmpty {
                handle.readabilityHandler = nil
            } else {
                Task { await self?.handleStderrData(connectorId: connectorId, data: data) }
            }
        }
        process.terminationHandler = { [weak self] proc in
            let status = proc.terminationStatus
            Task { await self?.handleProcessExit(connectorId: connectorId, status: status) }
        }

        states[connectorId] = DesktopPluginState(
            connectorId: connectorId,
            slug: config.slug,
            state: "starting",
            pid: nil,
            startedAt: managed.startedAt,
            lastError: nil
        )

        do {
            try process.run()
        } catch {
            stdoutPipe.fileHandleForReading.readabilityHandler = nil
            stderrPipe.fileHandleForReading.readabilityHandler = nil
            states[connectorId] = DesktopPluginState(
                connectorId: connectorId,
                slug: config.slug,
                state: "error",
                pid: nil,
                startedAt: nil,
                lastError: error.localizedDescription
            )
            throw DesktopPluginError.processFailed("Failed to launch \(resolved.executable): \(error.localizedDescription)")
        }

        processes[connectorId] = managed
        states[connectorId] = DesktopPluginState(
            connectorId: connectorId,
            slug: config.slug,
            state: "running",
            pid: Int(process.processIdentifier),
            startedAt: managed.startedAt,
            lastError: nil
        )

        do {
            _ = try await sendMcpRequest(
                on: managed,
                method: "initialize",
                params: .object([
                    "protocolVersion": .string("2024-11-05"),
                    "capabilities": .object([:]),
                    "clientInfo": .object([
                        "name": .string("vesper-macos"),
                        "version": .string("1.0.0"),
                    ]),
                ]),
                timeoutSec: Self.mcpInitializeTimeoutSec
            )
            try sendMcpNotification(on: managed, method: "notifications/initialized", params: .object([:]))
        } catch {
            states[connectorId] = DesktopPluginState(
                connectorId: connectorId,
                slug: config.slug,
                state: "error",
                pid: nil,
                startedAt: nil,
                lastError: error.localizedDescription
            )
            terminateProcess(connectorId: connectorId, reason: "MCP initialize failed")
            throw error
        }

        return managed
    }

    private func listTools(on proc: ManagedProcess) async throws -> [JSONValue] {
        let response = try await sendMcpRequest(
            on: proc,
            method: "tools/list",
            params: .object([:]),
            timeoutSec: Self.mcpInitializeTimeoutSec
        )
        guard case .array(let rawTools) = response["tools"] else {
            return []
        }
        return rawTools.map { tool in
            guard case .object(var dict) = tool else { return tool }
            let name = dict["name"]?.stringValue ?? ""
            let readOnlyHint: Bool?
            if case .object(let annotations) = dict["annotations"],
               case .bool(let ro) = annotations["readOnlyHint"]
            {
                readOnlyHint = ro
            } else {
                readOnlyHint = nil
            }
            if dict["is_write"] == nil {
                dict["is_write"] = .bool(
                    DesktopPluginLogic.classifyWriteTool(name: name, readOnlyHint: readOnlyHint)
                )
            }
            return .object(dict)
        }
    }

    private func sendMcpRequest(
        on proc: ManagedProcess,
        method: String,
        params: JSONValue,
        timeoutSec: Double
    ) async throws -> JSONValue {
        guard proc.process.isRunning else {
            throw DesktopPluginError.processFailed("Plugin process is not running")
        }

        let requestId = proc.nextRequestId
        proc.nextRequestId += 1

        let payload: JSONValue = .object([
            "jsonrpc": .string("2.0"),
            "id": .int(requestId),
            "method": .string(method),
            "params": params,
        ])
        var lineData = try JSONEncoder().encode(payload)
        lineData.append(0x0A) // newline-delimited JSON-RPC

        return try await withCheckedThrowingContinuation { continuation in
            proc.pendingRequests[requestId] = continuation
            do {
                try proc.stdinPipe.fileHandleForWriting.write(contentsOf: lineData)
            } catch {
                if let pending = proc.pendingRequests.removeValue(forKey: requestId) {
                    pending.resume(throwing: DesktopPluginError.processFailed("stdin write failed: \(error.localizedDescription)"))
                }
                return
            }

            let connectorId = proc.connectorId
            Task { [weak self] in
                try? await Task.sleep(for: .seconds(timeoutSec))
                await self?.timeoutRequest(connectorId: connectorId, requestId: requestId, method: method)
            }
        }
    }

    private func sendMcpNotification(
        on proc: ManagedProcess,
        method: String,
        params: JSONValue
    ) throws {
        let payload: JSONValue = .object([
            "jsonrpc": .string("2.0"),
            "method": .string(method),
            "params": params,
        ])
        var lineData = try JSONEncoder().encode(payload)
        lineData.append(0x0A)
        try proc.stdinPipe.fileHandleForWriting.write(contentsOf: lineData)
    }

    private func timeoutRequest(connectorId: String, requestId: Int, method: String) {
        guard let proc = processes[connectorId],
              let pending = proc.pendingRequests.removeValue(forKey: requestId)
        else { return }
        pending.resume(throwing: DesktopPluginError.timeout("MCP \(method) timed out"))
    }

    private func handleStdoutData(connectorId: String, data: Data) {
        guard let proc = processes[connectorId] else { return }
        proc.stdoutBuffer.append(data)

        while let newlineRange = proc.stdoutBuffer.firstRange(of: Data([0x0A])) {
            let lineData = proc.stdoutBuffer.subdata(in: proc.stdoutBuffer.startIndex..<newlineRange.lowerBound)
            proc.stdoutBuffer.removeSubrange(proc.stdoutBuffer.startIndex..<newlineRange.upperBound)
            guard !lineData.isEmpty else { continue }
            processMcpStdoutLine(proc: proc, lineData: lineData)
        }
    }

    private func processMcpStdoutLine(proc: ManagedProcess, lineData: Data) {
        guard let decoded = try? JSONDecoder().decode(JSONValue.self, from: lineData),
              case .object(let obj) = decoded
        else {
            if let text = String(data: lineData, encoding: .utf8), !text.isEmpty {
                appendLog(connectorId: proc.connectorId, stream: "stdout", message: text)
            }
            return
        }

        let responseId: Int?
        switch obj["id"] {
        case .int(let i):
            responseId = i
        case .string(let s):
            responseId = Int(s)
        default:
            responseId = nil
        }

        guard let responseId,
              let pending = proc.pendingRequests.removeValue(forKey: responseId)
        else {
            return
        }

        if let errorVal = obj["error"], errorVal != .null {
            let message = errorVal["message"]?.stringValue ?? String(describing: errorVal)
            pending.resume(throwing: DesktopPluginError.protocolError(message))
        } else {
            pending.resume(returning: obj["result"] ?? .object([:]))
        }
    }

    private func handleStdoutEOF(connectorId: String) {
        guard let proc = processes[connectorId] else { return }
        failAllPending(on: proc, message: "Plugin stdout closed unexpectedly")
    }

    private func handleStderrData(connectorId: String, data: Data) {
        guard let proc = processes[connectorId] else { return }
        proc.stderrBuffer.append(data)

        while let newlineRange = proc.stderrBuffer.firstRange(of: Data([0x0A])) {
            let lineData = proc.stderrBuffer.subdata(in: proc.stderrBuffer.startIndex..<newlineRange.lowerBound)
            proc.stderrBuffer.removeSubrange(proc.stderrBuffer.startIndex..<newlineRange.upperBound)
            if let line = String(data: lineData, encoding: .utf8) {
                appendLog(connectorId: connectorId, stream: "stderr", message: line)
            }
        }
    }

    private func handleProcessExit(connectorId: String, status: Int32) {
        guard let proc = processes.removeValue(forKey: connectorId) else { return }
        proc.stdoutPipe.fileHandleForReading.readabilityHandler = nil
        proc.stderrPipe.fileHandleForReading.readabilityHandler = nil
        failAllPending(on: proc, message: "Plugin process exited with status \(status)")

        let existing = states[connectorId]
        let slug = existing?.slug ?? proc.slug
        if status == 0 {
            states[connectorId] = DesktopPluginState(
                connectorId: connectorId,
                slug: slug,
                state: "stopped",
                pid: nil,
                startedAt: nil,
                lastError: existing?.lastError
            )
        } else {
            states[connectorId] = DesktopPluginState(
                connectorId: connectorId,
                slug: slug,
                state: "error",
                pid: nil,
                startedAt: nil,
                lastError: "Exited with status \(status)"
            )
        }
    }

    private func terminateProcess(connectorId: String, reason: String) {
        guard let proc = processes.removeValue(forKey: connectorId) else {
            if let existing = states[connectorId] {
                states[connectorId] = DesktopPluginState(
                    connectorId: connectorId,
                    slug: existing.slug,
                    state: "stopped",
                    pid: nil,
                    startedAt: nil,
                    lastError: nil
                )
            }
            return
        }

        proc.stdoutPipe.fileHandleForReading.readabilityHandler = nil
        proc.stderrPipe.fileHandleForReading.readabilityHandler = nil
        failAllPending(on: proc, message: reason)

        try? proc.stdinPipe.fileHandleForWriting.close()
        if proc.process.isRunning {
            proc.process.terminate()
        }

        states[connectorId] = DesktopPluginState(
            connectorId: connectorId,
            slug: proc.slug,
            state: "stopped",
            pid: nil,
            startedAt: nil,
            lastError: nil
        )
    }

    private func failAllPending(on proc: ManagedProcess, message: String) {
        let pending = proc.pendingRequests
        proc.pendingRequests.removeAll()
        for continuation in pending.values {
            continuation.resume(throwing: DesktopPluginError.processFailed(message))
        }
    }

    private func appendLog(connectorId: String, stream: String, message: String) {
        var buffer = logs[connectorId] ?? []
        buffer.append(DesktopLogLine(ts: Date().ISO8601Format(), stream: stream, message: message))
        if buffer.count > Self.maxLogLinesPerPlugin {
            buffer.removeFirst(buffer.count - Self.maxLogLinesPerPlugin)
        }
        logs[connectorId] = buffer
    }

    // MARK: - Bundle Filesystem Helpers

    /// Scripted bundles launch with their bundle directory as the working
    /// directory, and `Process.run()` fails when it's missing. When the payload
    /// carries the bundle's files and that directory isn't on disk (first launch
    /// on this Mac, or the server sent only the hash), verify and write them, and
    /// launch from where they landed.
    private func materializingBundle(_ config: LaunchConfig, payload: JSONValue) throws -> LaunchConfig {
        let bundleOnDisk = config.bundleDir.map { FileManager.default.fileExists(atPath: $0.path) } ?? false
        guard config.sourceType == "scripted_bundle",
              !bundleOnDisk,
              let filesVal = payload["bundle_files"] ?? payload["files"],
              case .object = filesVal
        else {
            return config
        }
        let files = try decodeFilesMap(from: filesVal)
        for path in files.keys {
            guard DesktopPluginLogic.validateBundleRelativePath(path) else {
                throw DesktopPluginError.invalidBundlePath(path)
            }
        }
        let actualSha = DesktopPluginLogic.computeBundleSHA256(spec: config.spec.wbSpec, files: files)
        if let expectedSha = payload["bundle_sha256"]?.stringValue ?? payload["sha256"]?.stringValue,
           !expectedSha.isEmpty,
           actualSha != expectedSha
        {
            throw DesktopPluginError.bundleChecksumMismatch(expected: expectedSha, actual: actualSha)
        }
        let dir = try writeBundleFiles(connectorId: config.connectorId, sha256: actualSha, files: files)
        return LaunchConfig(
            connectorId: config.connectorId,
            slug: config.slug,
            sourceType: config.sourceType,
            spec: config.spec,
            bundleDir: dir
        )
    }

    private func writeBundleFiles(
        connectorId: String,
        sha256: String,
        files: [String: String]
    ) throws -> URL {
        try validateConnectorIdPathComponent(connectorId)
        try validateSha256PathComponent(sha256)

        let targetDir = pluginsRootDir
            .appendingPathComponent(connectorId, isDirectory: true)
            .appendingPathComponent(sha256, isDirectory: true)

        let fm = FileManager.default
        try fm.createDirectory(at: targetDir, withIntermediateDirectories: true)

        let canonicalRoot = targetDir.standardizedFileURL.path
        for (relativePath, content) in files {
            guard DesktopPluginLogic.validateBundleRelativePath(relativePath) else {
                throw DesktopPluginError.invalidBundlePath(relativePath)
            }
            let fileURL = targetDir.appendingPathComponent(relativePath, isDirectory: false)
            let canonicalFile = fileURL.standardizedFileURL.path
            guard canonicalFile.hasPrefix(canonicalRoot + "/") else {
                throw DesktopPluginError.invalidBundlePath(relativePath)
            }
            let parentDir = fileURL.deletingLastPathComponent()
            try fm.createDirectory(at: parentDir, withIntermediateDirectories: true)
            try Data(content.utf8).write(to: fileURL, options: .atomic)
        }
        return targetDir
    }

    private func validateConnectorIdPathComponent(_ connectorId: String) throws {
        guard DesktopPluginLogic.validateBundleRelativePath(connectorId),
              !connectorId.contains("/")
        else {
            throw DesktopPluginError.invalidBundlePath(connectorId)
        }
    }

    private func validateSha256PathComponent(_ sha256: String) throws {
        guard sha256.count == 64,
              sha256.allSatisfy({ $0.isHexDigit })
        else {
            throw DesktopPluginError.invalidBundlePath(sha256)
        }
    }

    // MARK: - Payload Parsing Helpers

    private func parseLaunchConfig(
        payload: JSONValue,
        connectorId: String,
        slug: String,
        fallback: LaunchConfig? = nil
    ) throws -> LaunchConfig {
        let sourceType = payload["source_type"]?.stringValue ?? fallback?.sourceType ?? "local_binary"
        let spec: DesktopPluginLaunchSpec
        if let specVal = payload["launch_spec"], specVal != .null {
            spec = try decodeLaunchSpec(from: specVal)
        } else if let fallback {
            spec = fallback.spec
        } else {
            throw DesktopPluginError.protocolError("Missing launch_spec for connector \(connectorId)")
        }

        let bundleDir: URL?
        if let dirPath = payload["bundle_dir"]?.stringValue, !dirPath.isEmpty {
            bundleDir = URL(fileURLWithPath: dirPath, isDirectory: true)
        } else if let sha = payload["bundle_sha256"]?.stringValue, !sha.isEmpty {
            try validateConnectorIdPathComponent(connectorId)
            try validateSha256PathComponent(sha)
            bundleDir = pluginsRootDir
                .appendingPathComponent(connectorId, isDirectory: true)
                .appendingPathComponent(sha, isDirectory: true)
        } else {
            bundleDir = fallback?.bundleDir
        }

        return LaunchConfig(
            connectorId: connectorId,
            slug: slug,
            sourceType: sourceType,
            spec: spec,
            bundleDir: bundleDir
        )
    }

    private func decodeLaunchSpec(from value: JSONValue?) throws -> DesktopPluginLaunchSpec {
        guard let value, value != .null else {
            return DesktopPluginLaunchSpec()
        }
        let data = try JSONEncoder().encode(value)
        return try JSONDecoder().decode(DesktopPluginLaunchSpec.self, from: data)
    }

    private func decodeFilesMap(from value: JSONValue?) throws -> [String: String] {
        guard case .object(let obj) = value else {
            throw DesktopPluginError.protocolError("Expected files object")
        }
        var out: [String: String] = [:]
        out.reserveCapacity(obj.count)
        for (key, val) in obj {
            guard case .string(let content) = val else {
                throw DesktopPluginError.protocolError("File \(key) must be a UTF-8 string")
            }
            out[key] = content
        }
        return out
    }

    private func buildVariables(
        payload: JSONValue,
        worktreePaths: [String: String]
    ) -> [String: String] {
        var vars: [String: String] = [:]
        if case .object(let explicitVars) = payload["variables"] {
            for (key, val) in explicitVars {
                if let str = val.stringValue {
                    vars[key] = str
                }
            }
        }
        if let worktreeId = payload["worktree_id"]?.stringValue,
           let localPath = worktreePaths[worktreeId]
        {
            vars["WORKTREE_LOCAL_PATH"] = localPath
            if vars["WORKSPACE_PATH"] == nil {
                vars["WORKSPACE_PATH"] = localPath
            }
        }
        if let explicitLocal = payload["worktree_local_path"]?.stringValue, !explicitLocal.isEmpty {
            vars["WORKTREE_LOCAL_PATH"] = explicitLocal
        }
        if let explicitWorkspace = payload["workspace_path"]?.stringValue, !explicitWorkspace.isEmpty {
            vars["WORKSPACE_PATH"] = explicitWorkspace
        }
        return vars
    }

    private func requireString(_ payload: JSONValue, key: String) throws -> String {
        guard let value = payload[key]?.stringValue, !value.isEmpty else {
            throw DesktopPluginError.protocolError("Missing required field: \(key)")
        }
        return value
    }

    private func boolValue(_ value: JSONValue?) -> Bool? {
        if case .bool(let b) = value { return b }
        return nil
    }
}
