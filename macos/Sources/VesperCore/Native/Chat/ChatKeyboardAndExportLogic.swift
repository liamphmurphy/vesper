import Foundation
import VesperClient

public enum ChatExportLogic {
    private static func encodePayload(_ payload: [String: JSONValue]) -> String {
        guard let data = try? JSONEncoder().encode(payload),
              let str = String(data: data, encoding: .utf8) else { return "{}" }
        return str
    }
}
