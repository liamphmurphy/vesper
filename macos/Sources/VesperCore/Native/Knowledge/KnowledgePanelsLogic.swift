import Foundation
import VesperClient

// MARK: - Backlinks & Unlinked Mentions

public typealias KnowledgeBacklinkItem = KlBacklinkItem

extension KlBacklinkItem: Identifiable {}

extension KlUnlinkedMention: Identifiable {
    public var id: String { "\(pageId)::\(matchedTerm.lowercased())" }
}

// MARK: - Typed Properties Model

extension KlPropertyType: Identifiable {
    public var id: Self { self }
}

// MARK: - Query Table Sorting

extension KlQuerySortDirection {
    public var toggled: KlQuerySortDirection {
        self == .ascending ? .descending : .ascending
    }
}

// MARK: - Diff & Review Models

extension KlDiffLine: Identifiable {}

// MARK: - KnowledgePanelsLogic

public enum KnowledgePanelsLogic: Sendable {
    private static func encodeJSON<T: Encodable>(_ value: T, fallback: String) -> String {
        guard let data = try? JSONEncoder().encode(value),
              let str = String(data: data, encoding: .utf8) else {
            return fallback
        }
        return str
    }

    private static func decodeJSON<T: Decodable>(_ type: T.Type, from json: String, fallback: T) -> T {
        guard let data = json.data(using: .utf8),
              let value = try? JSONDecoder().decode(type, from: data) else {
            return fallback
        }
        return value
    }

    // MARK: Backlinks & Mentions

    public static func backlinks(for pageId: String, in network: KnowledgeNetwork) -> [KnowledgeBacklinkItem] {
        klPanelsBacklinks(pageId: pageId, network: network)
    }
}
