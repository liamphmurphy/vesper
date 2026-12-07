import Foundation
import VesperClient

/// Coarse JSON FFI bridge helper for domain modules in `vesper-client`.
/// Keeps FFI crossings coarse (one JSON request in, one JSON response out) so UniFFI bindings
/// stay compact and fast to compile across macOS, iOS, and future native shells.
enum RustBridge {
    static func encode<T: Encodable>(_ value: T) -> String {
        let encoder = JSONEncoder()
        guard let data = try? encoder.encode(value),
              let str = String(data: data, encoding: .utf8)
        else { return "{}" }
        return str
    }

    static func decode<T: Decodable>(_ type: T.Type, from json: String) -> T? {
        try? JSONDecoder().decode(type, from: Data(json.utf8))
    }

    static func decode<T: Decodable>(_ type: T.Type, from json: String, fallback: @autoclosure () -> T) -> T {
        decode(type, from: json) ?? fallback()
    }
}
