import Foundation
import VesperClient

// MARK: - Backlinks & Unlinked Mentions

public struct KnowledgeBacklinkItem: Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var title: String
    public var path: String
    public var audience: KnowledgeAudience

    public init(id: String, title: String, path: String, audience: KnowledgeAudience = .private) {
        self.id = id
        self.title = title
        self.path = path
        self.audience = audience
    }
}

public typealias KnowledgeUnlinkedMention = KlUnlinkedMention

extension KlUnlinkedMention: Identifiable, Codable {
    public var id: String { "\(pageId)::\(matchedTerm.lowercased())" }

    private enum CodingKeys: String, CodingKey {
        case pageId, pageTitle, pagePath, matchedTerm, snippet
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            pageId: try c.decode(String.self, forKey: .pageId),
            pageTitle: try c.decode(String.self, forKey: .pageTitle),
            pagePath: try c.decode(String.self, forKey: .pagePath),
            matchedTerm: try c.decode(String.self, forKey: .matchedTerm),
            snippet: try c.decode(String.self, forKey: .snippet)
        )
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(pageId, forKey: .pageId)
        try c.encode(pageTitle, forKey: .pageTitle)
        try c.encode(pagePath, forKey: .pagePath)
        try c.encode(matchedTerm, forKey: .matchedTerm)
        try c.encode(snippet, forKey: .snippet)
    }
}

// MARK: - Typed Properties Model

public typealias KnowledgePropertyType = KlPropertyType

extension KlPropertyType: RawRepresentable, CaseIterable, Identifiable {
    public static let allCases: [KlPropertyType] = [.text, .number, .bool, .date, .list]

    public var rawValue: String {
        switch self {
        case .text: "Text"
        case .number: "Number"
        case .bool: "Boolean"
        case .date: "Date"
        case .list: "List"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "Text": self = .text
        case "Number": self = .number
        case "Boolean": self = .bool
        case "Date": self = .date
        case "List": self = .list
        default: return nil
        }
    }

    public var id: String { rawValue }
}

public struct KnowledgePropertyField: Sendable, Equatable, Identifiable {
    public var id: String { key }
    public var key: String
    public var type: KnowledgePropertyType
    public var value: JSONValue

    public init(key: String, type: KnowledgePropertyType, value: JSONValue) {
        self.key = key
        self.type = type
        self.value = value
    }
}

// MARK: - Query Table Sorting

public enum KnowledgeQuerySortColumn: Sendable, Equatable, Hashable {
    case title
    case audience
    case updatedAt
    case property(String)
}

public typealias KnowledgeQuerySortDirection = KlQuerySortDirection

extension KlQuerySortDirection: RawRepresentable {
    public var rawValue: String {
        switch self {
        case .ascending: "ascending"
        case .descending: "descending"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "ascending": self = .ascending
        case "descending": self = .descending
        default: return nil
        }
    }

    public var toggled: KlQuerySortDirection {
        self == .ascending ? .descending : .ascending
    }
}

// MARK: - Diff & Review Models

public typealias KnowledgeDiffLineKind = KlDiffLineKind

extension KlDiffLineKind: RawRepresentable {
    public var rawValue: String {
        switch self {
        case .unchanged: "unchanged"
        case .removed: "removed"
        case .added: "added"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "unchanged": self = .unchanged
        case "removed": self = .removed
        case "added": self = .added
        default: return nil
        }
    }
}

public typealias KnowledgeDiffSegment = KlDiffSegment

extension KlDiffSegment: Codable {
    private enum CodingKeys: String, CodingKey { case text, isChanged }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            text: try c.decode(String.self, forKey: .text),
            isChanged: try c.decode(Bool.self, forKey: .isChanged)
        )
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(text, forKey: .text)
        try c.encode(isChanged, forKey: .isChanged)
    }
}

public typealias KnowledgeDiffLine = KlDiffLine

extension KlDiffLine: Identifiable {
    public init(id: Int, kind: KlDiffLineKind, text: String, segments: [KlDiffSegment] = []) {
        self.init(id: Int64(id), kind: kind, text: text, segments: segments)
    }
}

public struct KnowledgePendingChange: Sendable, Equatable, Identifiable {
    public var id: String { "\(reviewId):\(changeIndex)" }
    public var reviewId: String
    public var changeIndex: Int
    public var change: KnowledgePageChange
    public var authorId: String
    public var createdAt: String
    public var isStale: Bool

    public init(
        reviewId: String,
        changeIndex: Int,
        change: KnowledgePageChange,
        authorId: String,
        createdAt: String,
        isStale: Bool
    ) {
        self.reviewId = reviewId
        self.changeIndex = changeIndex
        self.change = change
        self.authorId = authorId
        self.createdAt = createdAt
        self.isStale = isStale
    }
}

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

    private static func mapBacklink(_ item: KlBacklinkItem) -> KnowledgeBacklinkItem {
        KnowledgeBacklinkItem(
            id: item.id,
            title: item.title,
            path: item.path,
            audience: KnowledgeAudience(rawValue: item.audience) ?? .private
        )
    }

    private static func toRustReviews(_ reviews: [KnowledgeReview]) -> [KlReviewInput] {
        reviews.map { r in
            KlReviewInput(
                id: r.id,
                authorId: r.authorId,
                createdAt: r.createdAt,
                changes: r.changes.map {
                    KlReviewChangeInput(index: $0.index.map(Int64.init), state: $0.state)
                }
            )
        }
    }

    // MARK: Backlinks & Mentions

    public static func backlinks(for pageId: String, in network: KnowledgeNetwork) -> [KnowledgeBacklinkItem] {
        klPanelsBacklinks(
            pageId: pageId,
            nodes: network.nodes.map { KlNetworkNode(id: $0.id, title: $0.title, path: $0.path, audience: $0.audience.rawValue) },
            links: network.links.map { KlNetworkLink(source: $0.source, target: $0.target, unresolved: $0.unresolved) }
        ).map(mapBacklink)
    }

    public static func outgoingLinks(
        for pageId: String,
        in network: KnowledgeNetwork
    ) -> (resolved: [KnowledgeBacklinkItem], unresolved: [String]) {
        let res = klPanelsOutgoingLinks(
            pageId: pageId,
            nodes: network.nodes.map { KlNetworkNode(id: $0.id, title: $0.title, path: $0.path, audience: $0.audience.rawValue) },
            links: network.links.map { KlNetworkLink(source: $0.source, target: $0.target, unresolved: $0.unresolved) }
        )
        return (res.resolved.map(mapBacklink), res.unresolved)
    }

    public static func mentionTerms(for page: KnowledgePage) -> [String] {
        klPanelsMentionTerms(title: page.title, propertiesJson: encodeJSON(page.properties, fallback: "{}"))
    }

    public static func findUnlinkedMentions(
        of targetPage: KnowledgePage,
        in candidates: [KnowledgePageRow],
        linkedSourceIds: Set<String>
    ) -> [KnowledgeUnlinkedMention] {
        klPanelsFindUnlinkedMentions(
            targetId: targetPage.id,
            targetTitle: targetPage.title,
            targetPropertiesJson: encodeJSON(targetPage.properties, fallback: "{}"),
            candidates: candidates.map { KlCandidatePageRow(id: $0.id, title: $0.title, path: $0.path, summary: $0.summary) },
            linkedSourceIds: Array(linkedSourceIds)
        )
    }

    /// Replaces the first unlinked whole-word occurrence of `term` outside `[[...]]` and inline code.
    public static func linkFirstMention(in markdown: String, term: String, targetTitle: String) -> String? {
        klPanelsLinkFirstMention(markdown: markdown, term: term, targetTitle: targetTitle)
    }

    // MARK: Typed Properties Inspector

    public static func inferPropertyType(_ value: JSONValue) -> KnowledgePropertyType {
        klPanelsInferPropertyType(valueJson: encodeJSON(value, fallback: "null"))
    }

    public static func editableProperties(from properties: [String: JSONValue]) -> [KnowledgePropertyField] {
        klPanelsEditableProperties(propertiesJson: encodeJSON(properties, fallback: "{}")).map {
            KnowledgePropertyField(
                key: $0.key,
                type: $0.propType,
                value: decodeJSON(JSONValue.self, from: $0.valueJson, fallback: .null)
            )
        }
    }

    public static func parsePropertyValue(_ raw: String, as type: KnowledgePropertyType) -> JSONValue {
        let json = klPanelsParsePropertyValue(raw: raw, propType: type)
        return decodeJSON(JSONValue.self, from: json, fallback: .string(raw))
    }

    public static func settingProperty(
        _ key: String,
        value: JSONValue,
        in properties: [String: JSONValue]
    ) -> [String: JSONValue] {
        let json = klPanelsSettingProperty(
            key: key,
            valueJson: encodeJSON(value, fallback: "null"),
            propertiesJson: encodeJSON(properties, fallback: "{}")
        )
        return decodeJSON([String: JSONValue].self, from: json, fallback: properties)
    }

    public static func removingProperty(_ key: String, from properties: [String: JSONValue]) -> [String: JSONValue] {
        let json = klPanelsRemovingProperty(key: key, propertiesJson: encodeJSON(properties, fallback: "{}"))
        return decodeJSON([String: JSONValue].self, from: json, fallback: properties)
    }

    public static func addingTag(_ rawTag: String, to properties: [String: JSONValue]) -> [String: JSONValue] {
        let json = klPanelsAddingTag(tag: rawTag, propertiesJson: encodeJSON(properties, fallback: "{}"))
        return decodeJSON([String: JSONValue].self, from: json, fallback: properties)
    }

    public static func removingTag(_ tag: String, from properties: [String: JSONValue]) -> [String: JSONValue] {
        let json = klPanelsRemovingTag(tag: tag, propertiesJson: encodeJSON(properties, fallback: "{}"))
        return decodeJSON([String: JSONValue].self, from: json, fallback: properties)
    }

    // MARK: Query Table Columns, Formatting, Filtering & Sorting

    public static func queryTableColumns(for rows: [KnowledgePageRow], maxColumns: Int = 4) -> [String] {
        klPanelsQueryTableColumns(
            rowsPropertiesJson: rows.map { encodeJSON($0.properties, fallback: "{}") },
            maxColumns: UInt32(max(0, maxColumns))
        )
    }

    public static func unlinkWikiText(_ text: String) -> String {
        klPanelsUnlinkWikiText(text: text)
    }

    public static func formatQueryCell(_ value: JSONValue?) -> String {
        klPanelsFormatQueryCell(valueJson: value.map { encodeJSON($0, fallback: "null") })
    }

    public static func filterAndSortQueryRows(
        _ rows: [KnowledgePageRow],
        filterText: String,
        sortColumn: KnowledgeQuerySortColumn,
        direction: KnowledgeQuerySortDirection
    ) -> [KnowledgePageRow] {
        let sortKind: String
        let sortProperty: String?
        switch sortColumn {
        case .title: sortKind = "title"; sortProperty = nil
        case .audience: sortKind = "audience"; sortProperty = nil
        case .updatedAt: sortKind = "updatedAt"; sortProperty = nil
        case .property(let key): sortKind = "property"; sortProperty = key
        }
        let orderedIds = klPanelsFilterAndSortQueryRows(
            rows: rows.map {
                KlQueryRowInput(
                    id: $0.id,
                    title: $0.title,
                    path: $0.path,
                    audience: $0.audience.rawValue,
                    updatedAt: $0.updatedAt,
                    propertiesJson: encodeJSON($0.properties, fallback: "{}")
                )
            },
            filterText: filterText,
            sortKind: sortKind,
            sortProperty: sortProperty,
            ascending: direction == .ascending
        )
        let byId = Dictionary(rows.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        return orderedIds.compactMap { byId[$0] }
    }

    // MARK: Line & Word Diff Engine + Review Decisions

    public static func diffLines(before: String, after: String) -> [KnowledgeDiffLine] {
        klPanelsDiffLines(before: before, after: after)
    }

    public static func diffWords(before: String, after: String) -> (before: [KnowledgeDiffSegment], after: [KnowledgeDiffSegment]) {
        let res = klPanelsDiffWords(before: before, after: after)
        return (res.before, res.after)
    }

    public static func pendingChanges(in page: KnowledgePage) -> [KnowledgePendingChange] {
        let refs = klPanelsPendingChanges(reviews: toRustReviews(page.reviews))
        let reviewsById = Dictionary(page.reviews.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        return refs.compactMap { ref in
            let offset = Int(ref.changeOffset)
            guard let review = reviewsById[ref.reviewId],
                  offset < review.changes.count else { return nil }
            return KnowledgePendingChange(
                reviewId: ref.reviewId,
                changeIndex: Int(ref.changeIndex),
                change: review.changes[offset],
                authorId: ref.authorId,
                createdAt: ref.createdAt,
                isStale: ref.isStale
            )
        }
    }

    public static func pastReviews(in page: KnowledgePage) -> [KnowledgeReview] {
        let ids = Set(klPanelsPastReviewIds(reviews: toRustReviews(page.reviews)))
        return page.reviews.filter { ids.contains($0.id) }
    }

    public static func bulkDecisions(
        for page: KnowledgePage,
        accept: Bool
    ) -> [(reviewId: String, decisions: [KnowledgeReviewDecision])] {
        klPanelsBulkDecisions(reviews: toRustReviews(page.reviews), accept: accept).map { batch in
            (
                batch.reviewId,
                batch.decisions.map { KnowledgeReviewDecision(index: Int($0.index), accept: $0.accept, reason: $0.reason) }
            )
        }
    }

    public static func singleDecision(
        for item: KnowledgePendingChange,
        accept: Bool,
        reason: String? = nil
    ) -> KnowledgeReviewDecision {
        let d = klPanelsSingleDecision(changeIndex: Int64(item.changeIndex), accept: accept, reason: reason)
        return KnowledgeReviewDecision(index: Int(d.index), accept: d.accept, reason: d.reason)
    }
}
