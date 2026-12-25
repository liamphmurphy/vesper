import Foundation
import VesperClient

private enum KnowledgeBasesRust {
    static func encodeJSON<T: Encodable>(_ value: T) -> String {
        guard let data = try? JSONEncoder().encode(value),
              let str = String(data: data, encoding: .utf8)
        else { return "null" }
        return str
    }

    static func decodeJSON<T: Decodable>(_ type: T.Type, from json: String) -> T? {
        guard let data = json.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(type, from: data)
    }

    static func viewMeta(_ viewType: KnowledgeBaseViewType) -> KnBaseViewTypeMeta {
        knBaseViewTypeMeta(viewType: viewType.rawValue)
    }
}

// MARK: - Knowledge Bases Models

/// Dynamic JSON value for Knowledge Base properties, filters, and computed cells.
public typealias KnowledgeBaseValue = JSONValue

extension KnowledgeBaseViewType {
    public var label: String { KnowledgeBasesRust.viewMeta(self).label }
    public var sfSymbol: String { KnowledgeBasesRust.viewMeta(self).sfSymbol }
}

extension KnowledgeBaseColumn: Identifiable {
    public var id: String { key }
}

extension KnowledgeBaseBoardGroup: Identifiable {
    public var id: String { key }
}

// MARK: - API Operations (Rust `vesper-client-api` + QueryStore shim)

public enum KnowledgeBasesAPI {
    public static let invalidation = QueryInvalidation(prefixes: [["knowledge"], ["wiki"], ["artifacts"]])
}

// MARK: - Pure Domain Logic Helpers

public enum KnowledgeBaseLogic: Sendable {
    /// Formats a `KnowledgeBaseValue` into a clean display string for table cells and cards.
    public static func formatValue(_ value: KnowledgeBaseValue?) -> String {
        knBaseFormatValue(valueJson: value.map(KnowledgeBasesRust.encodeJSON))
    }

    /// Extracts a boolean value from a `KnowledgeBaseValue`.
    public static func boolValue(_ value: KnowledgeBaseValue?) -> Bool {
        knBaseBoolValue(valueJson: value.map(KnowledgeBasesRust.encodeJSON))
    }

    /// Client-side quick search across title, path, folder, summary, tags, and property values.
    public static func filterRows(_ rows: [KnowledgeBaseRow], query: String) -> [KnowledgeBaseRow] {
        let out = knBaseFilterRows(rowsJson: KnowledgeBasesRust.encodeJSON(rows), query: query)
        return KnowledgeBasesRust.decodeJSON([KnowledgeBaseRow].self, from: out) ?? rows
    }
}
