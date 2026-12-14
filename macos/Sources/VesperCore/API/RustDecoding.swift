import Foundation
import VesperClient

extension APIRequest {
    /// The same request with its answer decoded by Rust (`serde`, via a `fo_json_decoder!` export)
    /// into a UniFFI record instead of a Swift `Codable` type. `QueryStore` caches and re-decodes the
    /// raw bytes as before: `store.entry(API.listPages().decoded(by: knDecodePageList))`.
    public func decoded<T: Sendable>(by decode: @escaping @Sendable (Data) throws -> T) -> APIRequest<T> {
        APIRequest<T>(
            method: method, template: template, path: path, query: query, headers: headers, body: body,
            decode: APIDecoding { data in
                do { return try decode(data) } catch { throw APIError.decoding("\(error)") }
            }
        )
    }
}

extension FoJsonValue {
    /// Bridges a generated `VesperAPI` free-form value while both representations exist.
    public init(_ value: JSONValue) {
        switch value {
        case .null: self = .null
        case .bool(let b): self = .bool(b)
        case .int(let i): self = .int(Int64(i))
        case .double(let d): self = .double(d)
        case .string(let s): self = .string(s)
        case .array(let items): self = .array(items.map(FoJsonValue.init))
        case .object(let map): self = .object(map.mapValues(FoJsonValue.init))
        }
    }

    public subscript(key: String) -> FoJsonValue? {
        if case .object(let map) = self { return map[key] }
        return nil
    }

    public var stringValue: String? {
        if case .string(let s) = self { return s }
        return nil
    }

    public var doubleValue: Double? {
        switch self {
        case .double(let d): return d
        case .int(let i): return Double(i)
        default: return nil
        }
    }
}

extension JSONValue {
    /// Bridges a Rust free-form value back to the generated `VesperAPI` representation.
    public init(_ value: FoJsonValue) {
        switch value {
        case .null: self = .null
        case .bool(let b): self = .bool(b)
        case .int(let i): self = .int(Int(i))
        case .double(let d): self = .double(d)
        case .string(let s): self = .string(s)
        case .array(let items): self = .array(items.map(JSONValue.init))
        case .object(let map): self = .object(map.mapValues(JSONValue.init))
        }
    }
}
