import Foundation
import VesperAPIRuntime
import VesperClient

/// Errors raised by `DesktopPluginSupervisor` and `ManagedPluginProcessRunner`.
enum DesktopPluginError: Error, LocalizedError, Equatable, Sendable {
    case invalidBundlePath(String)
    case bundleChecksumMismatch(expected: String, actual: String)
    case processFailed(String)
    case protocolError(String)
    case timeout(String)

    var errorDescription: String? {
        switch self {
        case .invalidBundlePath(let path): return "Invalid bundle relative path: \(path)"
        case let .bundleChecksumMismatch(expected, actual): return "Bundle SHA-256 mismatch: expected \(expected), got \(actual)"
        case .processFailed(let msg): return "Plugin process error: \(msg)"
        case .protocolError(let msg): return "Plugin MCP protocol error: \(msg)"
        case .timeout(let msg): return "Plugin request timed out: \(msg)"
        }
    }
}

/// Launch configuration decoded from `/api/v1/desktop-plugins/ws` RPC payloads.
struct DesktopPluginLaunchSpec: Codable, Equatable, Hashable, Sendable {
    var command: String
    var args: [String]
    var env: [String: String]
    var flakeRef: String?
    var packageSpec: String?
    var workingDir: String?
    var idleTimeoutSec: Int?
    var requestedCapabilities: [String]

    init(
        command: String = "",
        args: [String] = [],
        env: [String: String] = [:],
        flakeRef: String? = nil,
        packageSpec: String? = nil,
        workingDir: String? = nil,
        idleTimeoutSec: Int? = nil,
        requestedCapabilities: [String] = []
    ) {
        self.command = command
        self.args = args
        self.env = env
        self.flakeRef = flakeRef
        self.packageSpec = packageSpec
        self.workingDir = workingDir
        self.idleTimeoutSec = idleTimeoutSec
        self.requestedCapabilities = requestedCapabilities
    }

    var wbSpec: WbDesktopPluginLaunchSpec {
        WbDesktopPluginLaunchSpec(
            command: command,
            args: args,
            env: env,
            flakeRef: flakeRef,
            packageSpec: packageSpec,
            workingDir: workingDir,
            idleTimeoutSec: idleTimeoutSec.map(Int32.init),
            requestedCapabilities: requestedCapabilities
        )
    }

    private enum CodingKeys: String, CodingKey {
        case command, args, env
        case flakeRef = "flake_ref"
        case packageSpec = "package_spec"
        case workingDir = "working_dir"
        case idleTimeoutSec = "idle_timeout_sec"
        case requestedCapabilities = "requested_capabilities"
    }

    init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.command = try c.decodeIfPresent(String.self, forKey: .command) ?? ""
        self.args = try c.decodeIfPresent([String].self, forKey: .args) ?? []
        self.env = try c.decodeIfPresent([String: String].self, forKey: .env) ?? [:]
        self.flakeRef = try c.decodeIfPresent(String.self, forKey: .flakeRef)
        self.packageSpec = try c.decodeIfPresent(String.self, forKey: .packageSpec)
        self.workingDir = try c.decodeIfPresent(String.self, forKey: .workingDir)
        self.idleTimeoutSec = try c.decodeIfPresent(Int.self, forKey: .idleTimeoutSec)
        self.requestedCapabilities = try c.decodeIfPresent([String].self, forKey: .requestedCapabilities) ?? []
    }
}

/// Live supervisor state for a single desktop plugin process.
struct DesktopPluginState: Codable, Equatable, Hashable, Sendable {
    var connectorId: String
    var slug: String
    var state: String
    var pid: Int?
    var startedAt: String?
    var lastError: String

    init(
        connectorId: String,
        slug: String,
        state: String,
        pid: Int? = nil,
        startedAt: String? = nil,
        lastError: String? = nil
    ) {
        self.connectorId = connectorId
        self.slug = slug
        self.state = state
        self.pid = pid
        self.startedAt = startedAt
        self.lastError = lastError ?? ""
    }

    private enum CodingKeys: String, CodingKey {
        case connectorId = "connector_id"
        case slug, state, pid
        case startedAt = "started_at"
        case lastError = "last_error"
    }
}

/// A single ring-buffered log line captured from a plugin child process.
struct DesktopLogLine: Codable, Equatable, Hashable, Sendable {
    var ts: String
    var stream: String
    var message: String
}

/// Client-to-server WebSocket frames sent over `/api/v1/desktop-plugins/ws`.
enum DesktopClientFrame: Equatable, Sendable {
    case hello(
        deviceId: String,
        hostName: String,
        platform: String,
        version: String,
        plugins: [DesktopPluginState],
        worktreePaths: [String: String]
    )
    case heartbeat(
        deviceId: String,
        plugins: [DesktopPluginState],
        worktreePaths: [String: String]?
    )
    case rpcResponse(
        requestId: String,
        ok: Bool,
        result: JSONValue?,
        error: String?
    )
}

extension DesktopClientFrame: Codable {
    private enum CodingKeys: String, CodingKey {
        case type
        case deviceId = "device_id"
        case hostName = "host_name"
        case platform, version
        case pluginStates = "plugin_states"
        case worktreePaths = "worktree_paths"
        case requestId = "request_id"
        case ok, result, error
    }

    init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let type = try c.decode(String.self, forKey: .type)
        switch type {
        case "hello":
            self = .hello(
                deviceId: try c.decode(String.self, forKey: .deviceId),
                hostName: try c.decode(String.self, forKey: .hostName),
                platform: try c.decodeIfPresent(String.self, forKey: .platform) ?? "macos",
                version: try c.decodeIfPresent(String.self, forKey: .version) ?? "",
                plugins: try c.decodeIfPresent([DesktopPluginState].self, forKey: .pluginStates) ?? [],
                worktreePaths: try c.decodeIfPresent([String: String].self, forKey: .worktreePaths) ?? [:]
            )
        case "heartbeat":
            self = .heartbeat(
                deviceId: try c.decode(String.self, forKey: .deviceId),
                plugins: try c.decodeIfPresent([DesktopPluginState].self, forKey: .pluginStates) ?? [],
                worktreePaths: try c.decodeIfPresent([String: String].self, forKey: .worktreePaths)
            )
        case "rpc_response":
            self = .rpcResponse(
                requestId: try c.decode(String.self, forKey: .requestId),
                ok: try c.decode(Bool.self, forKey: .ok),
                result: try c.decodeIfPresent(JSONValue.self, forKey: .result),
                error: try c.decodeIfPresent(String.self, forKey: .error)
            )
        default:
            throw DecodingError.dataCorruptedError(
                forKey: .type,
                in: c,
                debugDescription: "Unknown DesktopClientFrame type: \(type)"
            )
        }
    }

    func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case let .hello(deviceId, hostName, platform, version, plugins, worktreePaths):
            try c.encode("hello", forKey: .type)
            try c.encode(deviceId, forKey: .deviceId)
            try c.encode(hostName, forKey: .hostName)
            try c.encode(platform, forKey: .platform)
            try c.encode(version, forKey: .version)
            try c.encode(plugins, forKey: .pluginStates)
            try c.encode(worktreePaths, forKey: .worktreePaths)
        case let .heartbeat(deviceId, plugins, worktreePaths):
            try c.encode("heartbeat", forKey: .type)
            try c.encode(deviceId, forKey: .deviceId)
            try c.encode(plugins, forKey: .pluginStates)
            try c.encodeIfPresent(worktreePaths, forKey: .worktreePaths)
        case let .rpcResponse(requestId, ok, result, error):
            try c.encode("rpc_response", forKey: .type)
            try c.encode(requestId, forKey: .requestId)
            try c.encode(ok, forKey: .ok)
            try c.encodeIfPresent(result, forKey: .result)
            try c.encodeIfPresent(error, forKey: .error)
        }
    }
}

/// Server-to-client WebSocket frames received over `/api/v1/desktop-plugins/ws`.
enum DesktopServerFrame: Equatable, Sendable {
    case welcome(sessionId: String?, serverVersion: String?, heartbeatIntervalSec: Int?)
    case rpcRequest(requestId: String, method: String, payload: JSONValue)
}

extension DesktopServerFrame: Codable {
    private enum CodingKeys: String, CodingKey {
        case type
        case sessionId = "session_id"
        case serverVersion = "server_version"
        case heartbeatIntervalSec = "heartbeat_interval_sec"
        case requestId = "request_id"
        case method, payload
    }

    init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let type = try c.decode(String.self, forKey: .type)
        switch type {
        case "welcome":
            self = .welcome(
                sessionId: try c.decodeIfPresent(String.self, forKey: .sessionId),
                serverVersion: try c.decodeIfPresent(String.self, forKey: .serverVersion),
                heartbeatIntervalSec: try c.decodeIfPresent(Int.self, forKey: .heartbeatIntervalSec)
            )
        case "rpc_request":
            self = .rpcRequest(
                requestId: try c.decode(String.self, forKey: .requestId),
                method: try c.decode(String.self, forKey: .method),
                payload: try c.decodeIfPresent(JSONValue.self, forKey: .payload) ?? .object([:])
            )
        default:
            throw DecodingError.dataCorruptedError(
                forKey: .type,
                in: c,
                debugDescription: "Unknown DesktopServerFrame type: \(type)"
            )
        }
    }

    func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case let .welcome(sessionId, serverVersion, heartbeatIntervalSec):
            try c.encode("welcome", forKey: .type)
            try c.encodeIfPresent(sessionId, forKey: .sessionId)
            try c.encodeIfPresent(serverVersion, forKey: .serverVersion)
            try c.encodeIfPresent(heartbeatIntervalSec, forKey: .heartbeatIntervalSec)
        case let .rpcRequest(requestId, method, payload):
            try c.encode("rpc_request", forKey: .type)
            try c.encode(requestId, forKey: .requestId)
            try c.encode(method, forKey: .method)
            try c.encode(payload, forKey: .payload)
        }
    }
}
