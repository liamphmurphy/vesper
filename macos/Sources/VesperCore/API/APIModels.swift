import Foundation
import VesperClient

/// A JSON value for the request bodies the policy builders produce (desktop `ApiRequest.body`).
public enum APIValue: Sendable, Equatable, Codable {
    case string(String)
    case int(Int)
    case bool(Bool)
    case array([APIValue])
    case object([String: APIValue])
    case null

    public init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        if c.decodeNil() { self = .null }
        else if let v = try? c.decode(Bool.self) { self = .bool(v) }
        else if let v = try? c.decode(Int.self) { self = .int(v) }
        else if let v = try? c.decode(String.self) { self = .string(v) }
        else if let v = try? c.decode([APIValue].self) { self = .array(v) }
        else { self = .object(try c.decode([String: APIValue].self)) }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        switch self {
        case .string(let v): try c.encode(v)
        case .int(let v): try c.encode(v)
        case .bool(let v): try c.encode(v)
        case .array(let v): try c.encode(v)
        case .object(let v): try c.encode(v)
        case .null: try c.encodeNil()
        }
    }
}

extension APIValue: ExpressibleByStringLiteral, ExpressibleByIntegerLiteral, ExpressibleByBooleanLiteral,
    ExpressibleByDictionaryLiteral, ExpressibleByArrayLiteral
{
    public init(stringLiteral value: String) { self = .string(value) }
    public init(integerLiteral value: Int) { self = .int(value) }
    public init(booleanLiteral value: Bool) { self = .bool(value) }
    public init(dictionaryLiteral elements: (String, APIValue)...) { self = .object(Dictionary(uniqueKeysWithValues: elements)) }
    public init(arrayLiteral elements: APIValue...) { self = .array(elements) }
}

public typealias APIBody = [String: APIValue]

/// An API call a policy builder produced (notification actions, capture, sent files).
public struct APICall: Sendable, Equatable {
    public var method: String
    public var path: String
    public var body: APIBody
    public init(method: String = "POST", path: String, body: APIBody) {
        self.method = method
        self.path = path
        self.body = body
    }
}

/// An alert the shell may show as a notification.
public typealias DesktopAlert = SeDesktopAlert

extension SeDesktopAlert {
    public init(
        title: String, body: String, href: String, signature: String, kind: String, itemId: String,
        runId: String? = nil
    ) {
        self.init(
            title: title, body: body, href: href, signature: signature,
            kind: kind, itemId: itemId, runId: runId, agentHandle: nil
        )
    }
}

/// The run image's state, GET /api/v1/system/vm-image.
public struct RootfsStatus: Sendable, Codable, Equatable {
    public enum State: String, Sendable, Codable { case checking, downloading, verifying, ready, error }
    public var state: State
    public var downloadedBytes: Int64?
    public var totalBytes: Int64?
    public var bytesPerSecond: Int64?
    public var error: String?
    public init(
        state: State, downloadedBytes: Int64? = nil, totalBytes: Int64? = nil,
        bytesPerSecond: Int64? = nil, error: String? = nil
    ) {
        self.state = state
        self.downloadedBytes = downloadedBytes
        self.totalBytes = totalBytes
        self.bytesPerSecond = bytesPerSecond
        self.error = error
    }
}

/// GET /api/v1/runner: whether a runner is connected, and each runner's capacity.
public struct RunnerStatus: Sendable, Codable, Equatable {
    public struct Runner: Sendable, Codable, Equatable {
        public var maxConcurrent: Int?
        public var slotLimit: Int?
        public var hostWorkspacesDir: String?
        enum CodingKeys: String, CodingKey {
            case maxConcurrent = "max_concurrent"
            case slotLimit = "slot_limit"
            case hostWorkspacesDir = "host_workspaces_dir"
        }
        public init(maxConcurrent: Int? = nil, slotLimit: Int? = nil, hostWorkspacesDir: String? = nil) {
            self.maxConcurrent = maxConcurrent
            self.slotLimit = slotLimit
            self.hostWorkspacesDir = hostWorkspacesDir
        }
    }
    public var online: Bool?
    public var runners: [Runner]?
    public var starting: Bool?
    public init(online: Bool? = nil, runners: [Runner]? = nil, starting: Bool? = nil) {
        self.online = online
        self.runners = runners
        self.starting = starting
    }
}

extension APIClient {
    /// The roots workspace folders may be opened in: each runner's `host_workspaces_dir`.
    public func workspaceRoots() async -> [String] {
        guard let status: RunnerStatus = try? await get("/api/v1/runner", timeout: 4) else { return [] }
        return (status.runners ?? []).compactMap(\.hostWorkspacesDir).filter { $0.hasPrefix("/") }
    }

    /// PUT /api/v1/runner/slot-limit (thermal easing). nil lifts the cap.
    public func setSlotLimit(_ limit: Int?) async throws {
        let body: APIBody = ["limit": limit.map { .int($0) } ?? .null]
        try await send(APICall(method: "PUT", path: "/api/v1/runner/slot-limit", body: body))
    }
}
