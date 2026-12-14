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

