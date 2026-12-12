import CryptoKit
import Foundation
import VesperAPIRuntime

// MARK: - Wire Protocol Types

/// Launch configuration for a desktop-hosted MCP plugin, matching the server's
/// `/api/v1/desktop-plugins/ws` JSON schema.
public struct DesktopPluginLaunchSpec: Codable, Equatable, Hashable, Sendable {
    public var command: String
    public var args: [String]
    public var env: [String: String]
    public var flakeRef: String?
    public var packageSpec: String?
    public var workingDir: String?
    public var idleTimeoutSec: Int?
    public var requestedCapabilities: [String]

    public init(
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

    private enum CodingKeys: String, CodingKey {
        case command
        case args
        case env
        case flakeRef = "flake_ref"
        case packageSpec = "package_spec"
        case workingDir = "working_dir"
        case idleTimeoutSec = "idle_timeout_sec"
        case requestedCapabilities = "requested_capabilities"
    }

    public init(from decoder: any Decoder) throws {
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
public struct DesktopPluginState: Codable, Equatable, Hashable, Sendable {
    public var connectorId: String
    public var slug: String
    public var state: String
    public var pid: Int?
    public var startedAt: String?
    public var lastError: String?

    public init(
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
        self.lastError = lastError
    }

    private enum CodingKeys: String, CodingKey {
        case connectorId = "connector_id"
        case slug
        case state
        case pid
        case startedAt = "started_at"
        case lastError = "last_error"
    }
}

/// A single ring-buffered log line captured from a plugin child process.
public struct DesktopLogLine: Codable, Equatable, Hashable, Sendable {
    public var ts: String
    public var stream: String
    public var message: String

    public init(ts: String, stream: String, message: String) {
        self.ts = ts
        self.stream = stream
        self.message = message
    }
}

/// Client-to-server WebSocket frames sent over `/api/v1/desktop-plugins/ws`.
public enum DesktopClientFrame: Equatable, Sendable {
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
        case platform
        case version
        case plugins
        case worktreePaths = "worktree_paths"
        case requestId = "request_id"
        case ok
        case result
        case error
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let type = try c.decode(String.self, forKey: .type)
        switch type {
        case "hello":
            self = .hello(
                deviceId: try c.decode(String.self, forKey: .deviceId),
                hostName: try c.decode(String.self, forKey: .hostName),
                platform: try c.decodeIfPresent(String.self, forKey: .platform) ?? "macos",
                version: try c.decodeIfPresent(String.self, forKey: .version) ?? "",
                plugins: try c.decodeIfPresent([DesktopPluginState].self, forKey: .plugins) ?? [],
                worktreePaths: try c.decodeIfPresent([String: String].self, forKey: .worktreePaths) ?? [:]
            )
        case "heartbeat":
            self = .heartbeat(
                deviceId: try c.decode(String.self, forKey: .deviceId),
                plugins: try c.decodeIfPresent([DesktopPluginState].self, forKey: .plugins) ?? [],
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

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case let .hello(deviceId, hostName, platform, version, plugins, worktreePaths):
            try c.encode("hello", forKey: .type)
            try c.encode(deviceId, forKey: .deviceId)
            try c.encode(hostName, forKey: .hostName)
            try c.encode(platform, forKey: .platform)
            try c.encode(version, forKey: .version)
            try c.encode(plugins, forKey: .plugins)
            try c.encode(worktreePaths, forKey: .worktreePaths)
        case let .heartbeat(deviceId, plugins, worktreePaths):
            try c.encode("heartbeat", forKey: .type)
            try c.encode(deviceId, forKey: .deviceId)
            try c.encode(plugins, forKey: .plugins)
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
public enum DesktopServerFrame: Equatable, Sendable {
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
        case method
        case payload
    }

    public init(from decoder: any Decoder) throws {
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
            let requestId = try c.decode(String.self, forKey: .requestId)
            let method = try c.decode(String.self, forKey: .method)
            let payload = try c.decodeIfPresent(JSONValue.self, forKey: .payload) ?? .object([:])
            self = .rpcRequest(requestId: requestId, method: method, payload: payload)
        default:
            throw DecodingError.dataCorruptedError(
                forKey: .type,
                in: c,
                debugDescription: "Unknown DesktopServerFrame type: \(type)"
            )
        }
    }

    public func encode(to encoder: any Encoder) throws {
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

// MARK: - Errors

/// Errors raised by `DesktopPluginLogic` and `DesktopPluginSupervisor`.
public enum DesktopPluginError: Error, LocalizedError, Equatable, Sendable {
    case invalidCommand(String)
    case missingFlakeRef
    case missingPackageSpec
    case missingBundleDirectory
    case invalidBundlePath(String)
    case bundleChecksumMismatch(expected: String, actual: String)
    case unsupportedSourceType(String)
    case processFailed(String)
    case protocolError(String)
    case timeout(String)

    public var errorDescription: String? {
        switch self {
        case .invalidCommand(let msg):
            return "Invalid plugin command: \(msg)"
        case .missingFlakeRef:
            return "nix_flake plugin requires a non-empty flake_ref."
        case .missingPackageSpec:
            return "npx_uvx plugin requires a non-empty package_spec or command."
        case .missingBundleDirectory:
            return "scripted_bundle plugin requires a bundle directory."
        case .invalidBundlePath(let path):
            return "Invalid bundle relative path: \(path)"
        case let .bundleChecksumMismatch(expected, actual):
            return "Bundle SHA-256 mismatch: expected \(expected), got \(actual)"
        case .unsupportedSourceType(let sourceType):
            return "Unsupported desktop plugin source type: \(sourceType)"
        case .processFailed(let msg):
            return "Plugin process error: \(msg)"
        case .protocolError(let msg):
            return "Plugin MCP protocol error: \(msg)"
        case .timeout(let msg):
            return "Plugin request timed out: \(msg)"
        }
    }
}

// MARK: - Pure Logic

/// Pure, Foundation/CryptoKit logic for desktop-hosted MCP plugins: variable
/// interpolation, command resolution, bundle integrity hashing, path safety,
/// write-tool classification, and WebSocket URL / backoff helpers.
public enum DesktopPluginLogic {
    private static let readOnlyPrefixes: [String] = [
        "get_",
        "list_",
        "read_",
        "search_",
        "tail_",
        "capture_",
        "inspect_",
        "describe_",
        "fetch_",
        "find_",
        "show_",
    ]

    private static let hexDigits: [Character] = Array("0123456789abcdef")

    /// Replaces `${KEY}` placeholders (such as `${WORKTREE_LOCAL_PATH}` and
    /// `${WORKSPACE_PATH}`) in a single pass using `variables`. Unknown
    /// placeholders are preserved verbatim.
    public static func interpolateVariables(_ input: String, variables: [String: String]) -> String {
        guard !variables.isEmpty, input.contains("${") else { return input }

        var output = ""
        output.reserveCapacity(input.count)

        var idx = input.startIndex
        while idx < input.endIndex {
            if input[idx] == "$" {
                let next = input.index(after: idx)
                if next < input.endIndex, input[next] == "{" {
                    let keyStart = input.index(after: next)
                    if let closeBrace = input[keyStart...].firstIndex(of: "}") {
                        let key = String(input[keyStart..<closeBrace])
                        if let replacement = variables[key] {
                            output.append(replacement)
                            idx = input.index(after: closeBrace)
                            continue
                        }
                    }
                }
            }
            output.append(input[idx])
            idx = input.index(after: idx)
        }
        return output
    }

    /// Resolves a plugin's launch specification and source type into an
    /// executable path, argument vector, interpolated environment, and working
    /// directory.
    public static func resolveCommand(
        sourceType: String,
        spec: DesktopPluginLaunchSpec,
        bundleDir: URL?,
        variables: [String: String]
    ) throws -> (executable: String, arguments: [String], environment: [String: String], workingDirectory: String?) {
        let interpolatedArgs = spec.args.map { interpolateVariables($0, variables: variables) }
        var interpolatedEnv: [String: String] = [:]
        interpolatedEnv.reserveCapacity(spec.env.count)
        for (key, value) in spec.env {
            interpolatedEnv[key] = interpolateVariables(value, variables: variables)
        }

        let explicitWorkingDir: String? = spec.workingDir.flatMap { raw in
            let resolved = interpolateVariables(raw, variables: variables).trimmingCharacters(in: .whitespacesAndNewlines)
            return resolved.isEmpty ? nil : resolved
        }

        let rawCommand = interpolateVariables(spec.command, variables: variables)
            .trimmingCharacters(in: .whitespacesAndNewlines)

        switch sourceType {
        case "local_binary":
            guard !rawCommand.isEmpty else {
                throw DesktopPluginError.invalidCommand("local_binary requires a non-empty command")
            }
            let (executable, arguments) = splitExecutable(rawCommand, args: interpolatedArgs)
            return (executable, arguments, interpolatedEnv, explicitWorkingDir ?? bundleDir?.path)

        case "npx_uvx":
            let pkg = spec.packageSpec.flatMap { raw -> String? in
                let trimmed = interpolateVariables(raw, variables: variables)
                    .trimmingCharacters(in: .whitespacesAndNewlines)
                return trimmed.isEmpty ? nil : trimmed
            }
            if let pkg {
                if rawCommand == "uvx" {
                    return ("/usr/bin/env", ["uvx", pkg] + interpolatedArgs, interpolatedEnv, explicitWorkingDir ?? bundleDir?.path)
                } else {
                    return ("/usr/bin/env", ["npx", "-y", pkg] + interpolatedArgs, interpolatedEnv, explicitWorkingDir ?? bundleDir?.path)
                }
            } else if !rawCommand.isEmpty {
                let (executable, arguments) = splitExecutable(rawCommand, args: interpolatedArgs)
                return (executable, arguments, interpolatedEnv, explicitWorkingDir ?? bundleDir?.path)
            } else {
                throw DesktopPluginError.missingPackageSpec
            }

        case "nix_flake":
            guard let rawFlake = spec.flakeRef else {
                throw DesktopPluginError.missingFlakeRef
            }
            let flakeRef = interpolateVariables(rawFlake, variables: variables)
                .trimmingCharacters(in: .whitespacesAndNewlines)
            guard !flakeRef.isEmpty else {
                throw DesktopPluginError.missingFlakeRef
            }
            return (
                "/usr/bin/env",
                ["nix", "run", flakeRef, "--"] + interpolatedArgs,
                interpolatedEnv,
                explicitWorkingDir ?? bundleDir?.path
            )

        case "scripted_bundle":
            guard let bundleDir else {
                throw DesktopPluginError.missingBundleDirectory
            }
            let workingDirectory = explicitWorkingDir ?? bundleDir.path
            if !rawCommand.isEmpty {
                let (executable, arguments) = splitExecutable(rawCommand, args: interpolatedArgs)
                return (executable, arguments, interpolatedEnv, workingDirectory)
            }
            let defaultArgs = defaultScriptedBundleArguments(bundleDir: bundleDir) + interpolatedArgs
            return ("/usr/bin/env", defaultArgs, interpolatedEnv, workingDirectory)

        default:
            throw DesktopPluginError.unsupportedSourceType(sourceType)
        }
    }

    /// Computes the canonical lowercase hex SHA-256 digest of a scripted bundle
    /// and its launch spec, matching the server's `vesper-mcp-bundle-v1` format.
    public static func computeBundleSHA256(spec: DesktopPluginLaunchSpec, files: [String: String]) -> String {
        var hasher = SHA256()

        @inline(__always)
        func update(_ string: String) {
            hasher.update(data: Data(string.utf8))
        }

        update("vesper-mcp-bundle-v1\n")

        let sortedFiles = files.sorted { lhs, rhs in
            lhs.key.utf8.lexicographicallyPrecedes(rhs.key.utf8)
        }
        for (path, content) in sortedFiles {
            update("file:\(path)\n\(content.utf8.count)\n\(content)\n")
        }

        update("command:\(spec.command)\n")
        update("args:\(spec.args.joined(separator: "\0"))\n")
        update("flake_ref:\(spec.flakeRef ?? "")\n")
        update("package_spec:\(spec.packageSpec ?? "")\n")

        let digest = hasher.finalize()
        var hex = ""
        hex.reserveCapacity(64)
        for byte in digest {
            hex.append(hexDigits[Int(byte >> 4)])
            hex.append(hexDigits[Int(byte & 0x0F)])
        }
        return hex
    }

    /// Validates that `path` is a safe relative path inside a bundle directory.
    /// Rejects empty strings, leading `/`, `..` or `.` components, empty path
    /// segments, backslashes, and null bytes.
    public static func validateBundleRelativePath(_ path: String) -> Bool {
        guard !path.isEmpty else { return false }
        guard !path.utf8.contains(0) else { return false }
        guard !path.hasPrefix("/"), !path.contains("\\") else { return false }

        let components = path.split(separator: "/", omittingEmptySubsequences: false)
        guard !components.isEmpty else { return false }
        for component in components {
            if component.isEmpty || component == "." || component == ".." {
                return false
            }
        }
        return true
    }

    /// Classifies whether an MCP tool should be treated as a write/mutating
    /// tool. Respects explicit `readOnlyHint` annotations first; otherwise
    /// checks known read-only verb prefixes.
    public static func classifyWriteTool(name: String, readOnlyHint: Bool?) -> Bool {
        if let readOnlyHint {
            return !readOnlyHint
        }
        let lower = name.lowercased()
        for prefix in readOnlyPrefixes where lower.hasPrefix(prefix) {
            return false
        }
        return true
    }

    /// Builds the `/api/v1/desktop-plugins/ws` WebSocket URL from an HTTP(S)
    /// Vesper API base URL.
    public static func webSocketURL(baseURL: URL) -> URL? {
        guard var components = URLComponents(url: baseURL, resolvingAgainstBaseURL: false) else {
            return nil
        }
        switch components.scheme?.lowercased() {
        case "https", "wss":
            components.scheme = "wss"
        case "http", "ws":
            components.scheme = "ws"
        default:
            return nil
        }
        components.path = "/api/v1/desktop-plugins/ws"
        components.query = nil
        components.fragment = nil
        return components.url
    }

    /// Capped exponential reconnect backoff (`1s -> 30s`).
    public static func reconnectBackoffSeconds(attempt: Int) -> Double {
        let clampedAttempt = max(0, min(attempt, 10))
        return min(30.0, Double(1 << clampedAttempt))
    }

    // MARK: - Private Helpers

    private static func splitExecutable(_ command: String, args: [String]) -> (String, [String]) {
        if command.hasPrefix("/") {
            return (command, args)
        }
        return ("/usr/bin/env", [command] + args)
    }

    private static func defaultScriptedBundleArguments(bundleDir: URL) -> [String] {
        let fm = FileManager.default
        if fm.fileExists(atPath: bundleDir.appendingPathComponent("server.js").path) {
            return ["node", "server.js"]
        }
        if fm.fileExists(atPath: bundleDir.appendingPathComponent("server.ts").path) {
            return ["npx", "tsx", "server.ts"]
        }
        if fm.fileExists(atPath: bundleDir.appendingPathComponent("server.py").path) {
            return ["python3", "server.py"]
        }
        return ["node", "server.js"]
    }
}
