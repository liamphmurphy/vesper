import Darwin
import Foundation

/// Constants matching `vesper-guest-proto` and `server/internal/runner/microvm/driver_darwin.go`.
enum VesperVZConstants {
    static let defaultKernelCmdLine = "console=hvc0 root=/dev/vda ro init=/sbin/init loglevel=4 panic=-1"
    static let portReady: UInt32 = 1027
    static let defaultBootTimeoutMs: UInt64 = 15_000
    static let readyWaitCapMs: UInt64 = 1_500
    static let minMemoryBytes: UInt64 = 256 << 20
    static let consoleRingMaxBytes: Int = 64 << 10
    static let eventVsockAccept = "vsock_accept"
}

// MARK: - Wire JSON-RPC types (matching `rust/crates/vesper-runner/src/microvm/vz_client.rs`)

/// Arbitrary JSON value wrapper for RPC `params` and `result` fields.
enum JSONValue: Equatable, Sendable, Codable {
    case null
    case bool(Bool)
    case int(Int64)
    case uint(UInt64)
    case double(Double)
    case string(String)
    case array([JSONValue])
    case object([String: JSONValue])

    init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if container.decodeNil() {
            self = .null
        } else if let v = try? container.decode(Bool.self) {
            self = .bool(v)
        } else if let v = try? container.decode(Int64.self) {
            self = .int(v)
        } else if let v = try? container.decode(UInt64.self) {
            self = .uint(v)
        } else if let v = try? container.decode(Double.self) {
            self = .double(v)
        } else if let v = try? container.decode(String.self) {
            self = .string(v)
        } else if let v = try? container.decode([JSONValue].self) {
            self = .array(v)
        } else if let v = try? container.decode([String: JSONValue].self) {
            self = .object(v)
        } else {
            throw DecodingError.dataCorruptedError(in: container, debugDescription: "Unsupported JSON value")
        }
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .null:
            try container.encodeNil()
        case let .bool(v):
            try container.encode(v)
        case let .int(v):
            try container.encode(v)
        case let .uint(v):
            try container.encode(v)
        case let .double(v):
            try container.encode(v)
        case let .string(v):
            try container.encode(v)
        case let .array(v):
            try container.encode(v)
        case let .object(v):
            try container.encode(v)
        }
    }

    func decodeAs<T: Decodable>(_ type: T.Type) throws -> T {
        let data = try JSONEncoder().encode(self)
        return try JSONDecoder().decode(T.self, from: data)
    }

    static func fromEncodable<T: Encodable>(_ value: T) throws -> JSONValue {
        let data = try JSONEncoder().encode(value)
        return try JSONDecoder().decode(JSONValue.self, from: data)
    }
}

struct RpcRequest: Equatable, Sendable, Codable {
    let id: UInt64
    let method: String
    let params: JSONValue?
}

struct RpcResponse: Equatable, Sendable, Codable {
    let id: UInt64
    let result: JSONValue?
    let error: String?
    let hasFd: Bool?

    enum CodingKeys: String, CodingKey {
        case id
        case result
        case error
        case hasFd = "has_fd"
    }

    static func ok(id: UInt64, result: JSONValue? = .null, hasFd: Bool = false) -> RpcResponse {
        RpcResponse(id: id, result: result, error: nil, hasFd: hasFd ? true : nil)
    }

    static func err(id: UInt64, message: String) -> RpcResponse {
        RpcResponse(id: id, result: nil, error: message, hasFd: nil)
    }
}

struct RpcEvent: Equatable, Sendable, Codable {
    let event: String
    let vmId: String
    let port: UInt32
    let hasFd: Bool

    enum CodingKeys: String, CodingKey {
        case event
        case vmId = "vm_id"
        case port
        case hasFd = "has_fd"
    }
}

struct DriveSpecWire: Equatable, Sendable, Codable {
    let path: String
    let readOnly: Bool

    enum CodingKeys: String, CodingKey {
        case path
        case readOnly = "read_only"
    }
}

struct VirtioFsSpecWire: Equatable, Sendable, Codable {
    let tag: String
    let hostDir: String
    let readOnly: Bool

    enum CodingKeys: String, CodingKey {
        case tag
        case hostDir = "host_dir"
        case readOnly = "read_only"
    }
}

struct MacOsBootWire: Equatable, Sendable, Codable {
    /// Base64-encoded `VZMacHardwareModel` data representation.
    let hardwareModel: String
    let auxStoragePath: String
    let machineIdPath: String

    enum CodingKeys: String, CodingKey {
        case hardwareModel = "hardware_model"
        case auxStoragePath = "aux_storage_path"
        case machineIdPath = "machine_id_path"
    }
}

struct StartParams: Equatable, Sendable, Codable {
    let kernelPath: String
    let commandLine: String
    let macos: MacOsBootWire?
    let cpus: UInt32
    let memoryBytes: UInt64
    let drives: [DriveSpecWire]
    let shares: [VirtioFsSpecWire]
    let listenPorts: [UInt32]
    let bootTimeoutMs: UInt64

    enum CodingKeys: String, CodingKey {
        case kernelPath = "kernel_path"
        case commandLine = "command_line"
        case macos
        case cpus
        case memoryBytes = "memory_bytes"
        case drives
        case shares
        case listenPorts = "listen_ports"
        case bootTimeoutMs = "boot_timeout_ms"
    }

    init(
        kernelPath: String = "",
        commandLine: String = "",
        macos: MacOsBootWire? = nil,
        cpus: UInt32 = 2,
        memoryBytes: UInt64 = 512 << 20,
        drives: [DriveSpecWire] = [],
        shares: [VirtioFsSpecWire] = [],
        listenPorts: [UInt32] = [],
        bootTimeoutMs: UInt64 = 0
    ) {
        self.kernelPath = kernelPath
        self.commandLine = commandLine
        self.macos = macos
        self.cpus = cpus
        self.memoryBytes = memoryBytes
        self.drives = drives
        self.shares = shares
        self.listenPorts = listenPorts
        self.bootTimeoutMs = bootTimeoutMs
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.kernelPath = try c.decodeIfPresent(String.self, forKey: .kernelPath) ?? ""
        self.commandLine = try c.decodeIfPresent(String.self, forKey: .commandLine) ?? ""
        self.macos = try c.decodeIfPresent(MacOsBootWire.self, forKey: .macos)
        self.cpus = try c.decodeIfPresent(UInt32.self, forKey: .cpus) ?? 2
        self.memoryBytes = try c.decodeIfPresent(UInt64.self, forKey: .memoryBytes) ?? VesperVZConstants.minMemoryBytes
        self.drives = try c.decodeIfPresent([DriveSpecWire].self, forKey: .drives) ?? []
        self.shares = try c.decodeIfPresent([VirtioFsSpecWire].self, forKey: .shares) ?? []
        self.listenPorts = try c.decodeIfPresent([UInt32].self, forKey: .listenPorts) ?? []
        self.bootTimeoutMs = try c.decodeIfPresent(UInt64.self, forKey: .bootTimeoutMs) ?? 0
    }
}

struct StartResult: Equatable, Sendable, Codable {
    let vmId: String

    enum CodingKeys: String, CodingKey {
        case vmId = "vm_id"
    }
}

struct DialVsockParams: Equatable, Sendable, Codable {
    let vmId: String
    let port: UInt32

    enum CodingKeys: String, CodingKey {
        case vmId = "vm_id"
        case port
    }
}

struct SetMemoryTargetParams: Equatable, Sendable, Codable {
    let vmId: String
    let bytes: UInt64

    enum CodingKeys: String, CodingKey {
        case vmId = "vm_id"
        case bytes
    }
}

struct VmIdParams: Equatable, Sendable, Codable {
    let vmId: String

    enum CodingKeys: String, CodingKey {
        case vmId = "vm_id"
    }
}

struct ConsoleOutputResult: Equatable, Sendable, Codable {
    let output: String
}

// MARK: - ConsoleRing (matching `driver_darwin.go` consoleRing)

/// Bounded thread-safe ring buffer capturing serial console diagnostics.
final class ConsoleRing: @unchecked Sendable {
    private let lock = NSLock()
    private let maxBytes: Int
    private var buffer = Data()

    init(maxBytes: Int = VesperVZConstants.consoleRingMaxBytes) {
        self.maxBytes = max(1, maxBytes)
    }

    func write(_ chunk: Data) {
        guard !chunk.isEmpty else { return }
        lock.lock()
        defer { lock.unlock() }
        if chunk.count >= maxBytes {
            buffer = Data(chunk.suffix(maxBytes))
            return
        }
        let overflow = buffer.count + chunk.count - maxBytes
        if overflow > 0 {
            buffer.removeFirst(overflow)
        }
        buffer.append(chunk)
    }

    func string() -> String {
        lock.lock()
        let copy = buffer
        lock.unlock()
        return String(decoding: copy, as: UTF8.self)
    }
}

// MARK: - Errors

enum VesperVZError: Error, CustomStringConvertible, Sendable {
    case invalidArgument(String)
    case syscallFailed(String, Int32)
    case vmNotFound(String)
    case invalidConfig(String)
    case unsupported(String)
    case vmError(String)

    var description: String {
        switch self {
        case let .invalidArgument(msg):
            return msg
        case let .syscallFailed(op, err):
            let text = strerror(err).map { String(cString: $0) } ?? "errno \(err)"
            return "\(op): \(text) (errno \(err))"
        case let .vmNotFound(id):
            return "unknown vm_id: \(id)"
        case let .invalidConfig(msg):
            return msg
        case let .unsupported(msg):
            return msg
        case let .vmError(msg):
            return msg
        }
    }
}
