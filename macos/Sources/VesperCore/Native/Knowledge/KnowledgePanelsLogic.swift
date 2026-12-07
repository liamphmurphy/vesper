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

public struct KnowledgeUnlinkedMention: Sendable, Equatable, Hashable, Identifiable, Codable {
    public var id: String { "\(pageId)::\(matchedTerm.lowercased())" }
    public var pageId: String
    public var pageTitle: String
    public var pagePath: String
    public var matchedTerm: String
    public var snippet: String

    public init(pageId: String, pageTitle: String, pagePath: String, matchedTerm: String, snippet: String) {
        self.pageId = pageId
        self.pageTitle = pageTitle
        self.pagePath = pagePath
        self.matchedTerm = matchedTerm
        self.snippet = snippet
    }
}

// MARK: - Typed Properties Model

public enum KnowledgePropertyType: String, Sendable, Equatable, Hashable, CaseIterable, Identifiable {
    case text = "Text"
    case number = "Number"
    case bool = "Boolean"
    case date = "Date"
    case list = "List"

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

public enum KnowledgeQuerySortDirection: String, Sendable, Equatable, Hashable {
    case ascending
    case descending

    public var toggled: KnowledgeQuerySortDirection {
        self == .ascending ? .descending : .ascending
    }
}

// MARK: - Diff & Review Models

public enum KnowledgeDiffLineKind: String, Sendable, Equatable, Hashable {
    case unchanged
    case removed
    case added
}

public struct KnowledgeDiffSegment: Sendable, Equatable, Hashable, Codable {
    public var text: String
    public var isChanged: Bool

    public init(text: String, isChanged: Bool) {
        self.text = text
        self.isChanged = isChanged
    }
}

public struct KnowledgeDiffLine: Sendable, Equatable, Identifiable {
    public var id: Int
    public var kind: KnowledgeDiffLineKind
    public var text: String
    public var segments: [KnowledgeDiffSegment]

    public init(id: Int, kind: KnowledgeDiffLineKind, text: String, segments: [KnowledgeDiffSegment] = []) {
        self.id = id
        self.kind = kind
        self.text = text
        self.segments = segments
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
    private struct NetNodeDTO: Encodable { let id: String; let title: String; let path: String; let audience: String }
    private struct NetLinkDTO: Encodable { let source: String; let target: String?; let unresolved: String? }
    private struct NetQueryReq: Encodable { let pageId: String; let nodes: [NetNodeDTO]; let links: [NetLinkDTO] }
    private struct BacklinkDTO: Decodable { let id: String; let title: String; let path: String; let audience: String }
    private struct OutgoingRes: Decodable { let resolved: [BacklinkDTO]; let unresolved: [String] }
    private struct MentionTermsReq: Encodable { let title: String; let properties: [String: JSONValue] }
    private struct CandDTO: Encodable { let id: String; let title: String; let path: String; let summary: String }
    private struct FindMentionsReq: Encodable {
        let targetId: String; let targetTitle: String; let targetProperties: [String: JSONValue]
        let candidates: [CandDTO]; let linkedSourceIds: [String]
    }
    private struct LinkFirstReq: Encodable { let markdown: String; let term: String; let targetTitle: String }
    private struct MarkdownRes: Decodable { let markdown: String? }
    private struct ValueReq: Encodable { let value: JSONValue? }
    private struct TypeRes: Decodable { let type: String }
    private struct PropsReq: Encodable { let properties: [String: JSONValue] }
    private struct PropFieldDTO: Decodable { let key: String; let type: String; let value: JSONValue }
    private struct ParsePropReq: Encodable { let raw: String; let propType: String }
    private struct ValueRes: Decodable { let value: JSONValue }
    private struct SetPropReq: Encodable { let key: String; let value: JSONValue; let properties: [String: JSONValue] }
    private struct KeyPropsReq: Encodable { let key: String; let properties: [String: JSONValue] }
    private struct TagPropsReq: Encodable { let tag: String; let properties: [String: JSONValue] }
    private struct QueryColsReq: Encodable { let rows: [[String: JSONValue]]; let maxColumns: Int }
    private struct TextReq: Encodable { let text: String }
    private struct TextRes: Decodable { let text: String }
    private struct QueryRowDTO: Encodable {
        let id: String; let title: String; let path: String; let audience: String
        let updatedAt: String; let properties: [String: JSONValue]
    }
    private struct FilterSortReq: Encodable {
        let rows: [QueryRowDTO]; let filterText: String; let sortKind: String
        let sortProperty: String?; let ascending: Bool
    }
    private struct IdsRes: Decodable { let ids: [String] }
    private struct DiffReq: Encodable { let before: String; let after: String }
    private struct DiffLineDTO: Decodable { let id: Int; let kind: String; let text: String; let segments: [KnowledgeDiffSegment] }
    private struct DiffWordsRes: Decodable { let before: [KnowledgeDiffSegment]; let after: [KnowledgeDiffSegment] }
    private struct ReviewChangeDTO: Encodable { let index: Int?; let state: String? }
    private struct ReviewDTO: Encodable { let id: String; let authorId: String; let createdAt: String; let changes: [ReviewChangeDTO] }
    private struct ReviewsReq: Encodable { let reviews: [ReviewDTO] }
    private struct BulkReq: Encodable { let reviews: [ReviewDTO]; let accept: Bool }
    private struct PendingRefDTO: Decodable {
        let reviewId: String; let changeOffset: Int; let changeIndex: Int
        let authorId: String; let createdAt: String; let isStale: Bool
    }
    private struct DecisionDTO: Decodable { let index: Int; let accept: Bool; let reason: String? }
    private struct BulkBatchDTO: Decodable { let reviewId: String; let decisions: [DecisionDTO] }
    private struct SingleDecisionReq: Encodable { let changeIndex: Int; let accept: Bool; let reason: String? }

    private static func mapBacklink(_ dto: BacklinkDTO) -> KnowledgeBacklinkItem {
        KnowledgeBacklinkItem(
            id: dto.id,
            title: dto.title,
            path: dto.path,
            audience: KnowledgeAudience(rawValue: dto.audience) ?? .private
        )
    }

    private static func encodeReviews(_ reviews: [KnowledgeReview]) -> [ReviewDTO] {
        reviews.map { r in
            ReviewDTO(
                id: r.id,
                authorId: r.authorId,
                createdAt: r.createdAt,
                changes: r.changes.map { ReviewChangeDTO(index: $0.index, state: $0.state) }
            )
        }
    }

    // MARK: Backlinks & Mentions

    public static func backlinks(for pageId: String, in network: KnowledgeNetwork) -> [KnowledgeBacklinkItem] {
        let req = NetQueryReq(
            pageId: pageId,
            nodes: network.nodes.map { NetNodeDTO(id: $0.id, title: $0.title, path: $0.path, audience: $0.audience.rawValue) },
            links: network.links.map { NetLinkDTO(source: $0.source, target: $0.target, unresolved: $0.unresolved) }
        )
        let json = knPanelsCall(op: "panels.backlinks", inputJson: RustBridge.encode(req))
        return RustBridge.decode([BacklinkDTO].self, from: json, fallback: []).map(mapBacklink)
    }

    public static func outgoingLinks(
        for pageId: String,
        in network: KnowledgeNetwork
    ) -> (resolved: [KnowledgeBacklinkItem], unresolved: [String]) {
        let req = NetQueryReq(
            pageId: pageId,
            nodes: network.nodes.map { NetNodeDTO(id: $0.id, title: $0.title, path: $0.path, audience: $0.audience.rawValue) },
            links: network.links.map { NetLinkDTO(source: $0.source, target: $0.target, unresolved: $0.unresolved) }
        )
        let json = knPanelsCall(op: "panels.outgoing_links", inputJson: RustBridge.encode(req))
        guard let res = RustBridge.decode(OutgoingRes.self, from: json) else { return ([], []) }
        return (res.resolved.map(mapBacklink), res.unresolved)
    }

    public static func mentionTerms(for page: KnowledgePage) -> [String] {
        let json = knPanelsCall(
            op: "panels.mention_terms",
            inputJson: RustBridge.encode(MentionTermsReq(title: page.title, properties: page.properties))
        )
        return RustBridge.decode([String].self, from: json, fallback: [])
    }

    public static func findUnlinkedMentions(
        of targetPage: KnowledgePage,
        in candidates: [KnowledgePageRow],
        linkedSourceIds: Set<String>
    ) -> [KnowledgeUnlinkedMention] {
        let req = FindMentionsReq(
            targetId: targetPage.id,
            targetTitle: targetPage.title,
            targetProperties: targetPage.properties,
            candidates: candidates.map { CandDTO(id: $0.id, title: $0.title, path: $0.path, summary: $0.summary) },
            linkedSourceIds: Array(linkedSourceIds)
        )
        let json = knPanelsCall(op: "panels.find_unlinked_mentions", inputJson: RustBridge.encode(req))
        return RustBridge.decode([KnowledgeUnlinkedMention].self, from: json, fallback: [])
    }

    /// Replaces the first unlinked whole-word occurrence of `term` outside `[[...]]` and inline code.
    public static func linkFirstMention(in markdown: String, term: String, targetTitle: String) -> String? {
        let json = knPanelsCall(
            op: "panels.link_first_mention",
            inputJson: RustBridge.encode(LinkFirstReq(markdown: markdown, term: term, targetTitle: targetTitle))
        )
        return RustBridge.decode(MarkdownRes.self, from: json)?.markdown
    }

    // MARK: Typed Properties Inspector

    public static func inferPropertyType(_ value: JSONValue) -> KnowledgePropertyType {
        let json = knPanelsCall(op: "panels.infer_property_type", inputJson: RustBridge.encode(ValueReq(value: value)))
        let raw = RustBridge.decode(TypeRes.self, from: json)?.type ?? "Text"
        return KnowledgePropertyType(rawValue: raw) ?? .text
    }

    public static func editableProperties(from properties: [String: JSONValue]) -> [KnowledgePropertyField] {
        let json = knPanelsCall(op: "panels.editable_properties", inputJson: RustBridge.encode(PropsReq(properties: properties)))
        return RustBridge.decode([PropFieldDTO].self, from: json, fallback: []).map {
            KnowledgePropertyField(key: $0.key, type: KnowledgePropertyType(rawValue: $0.type) ?? .text, value: $0.value)
        }
    }

    public static func parsePropertyValue(_ raw: String, as type: KnowledgePropertyType) -> JSONValue {
        let json = knPanelsCall(
            op: "panels.parse_property_value",
            inputJson: RustBridge.encode(ParsePropReq(raw: raw, propType: type.rawValue))
        )
        return RustBridge.decode(ValueRes.self, from: json)?.value ?? .string(raw)
    }

    public static func settingProperty(
        _ key: String,
        value: JSONValue,
        in properties: [String: JSONValue]
    ) -> [String: JSONValue] {
        let json = knPanelsCall(
            op: "panels.setting_property",
            inputJson: RustBridge.encode(SetPropReq(key: key, value: value, properties: properties))
        )
        return RustBridge.decode([String: JSONValue].self, from: json, fallback: properties)
    }

    public static func removingProperty(_ key: String, from properties: [String: JSONValue]) -> [String: JSONValue] {
        let json = knPanelsCall(
            op: "panels.removing_property",
            inputJson: RustBridge.encode(KeyPropsReq(key: key, properties: properties))
        )
        return RustBridge.decode([String: JSONValue].self, from: json, fallback: properties)
    }

    public static func addingTag(_ rawTag: String, to properties: [String: JSONValue]) -> [String: JSONValue] {
        let json = knPanelsCall(
            op: "panels.adding_tag",
            inputJson: RustBridge.encode(TagPropsReq(tag: rawTag, properties: properties))
        )
        return RustBridge.decode([String: JSONValue].self, from: json, fallback: properties)
    }

    public static func removingTag(_ tag: String, from properties: [String: JSONValue]) -> [String: JSONValue] {
        let json = knPanelsCall(
            op: "panels.removing_tag",
            inputJson: RustBridge.encode(TagPropsReq(tag: tag, properties: properties))
        )
        return RustBridge.decode([String: JSONValue].self, from: json, fallback: properties)
    }

    // MARK: Query Table Columns, Formatting, Filtering & Sorting

    public static func queryTableColumns(for rows: [KnowledgePageRow], maxColumns: Int = 4) -> [String] {
        let json = knPanelsCall(
            op: "panels.query_table_columns",
            inputJson: RustBridge.encode(QueryColsReq(rows: rows.map(\.properties), maxColumns: max(0, maxColumns)))
        )
        return RustBridge.decode([String].self, from: json, fallback: [])
    }

    public static func unlinkWikiText(_ text: String) -> String {
        let json = knPanelsCall(op: "panels.unlink_wiki_text", inputJson: RustBridge.encode(TextReq(text: text)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? text
    }

    public static func formatQueryCell(_ value: JSONValue?) -> String {
        let json = knPanelsCall(op: "panels.format_query_cell", inputJson: RustBridge.encode(ValueReq(value: value)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? "—"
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
        let req = FilterSortReq(
            rows: rows.map {
                QueryRowDTO(
                    id: $0.id,
                    title: $0.title,
                    path: $0.path,
                    audience: $0.audience.rawValue,
                    updatedAt: $0.updatedAt,
                    properties: $0.properties
                )
            },
            filterText: filterText,
            sortKind: sortKind,
            sortProperty: sortProperty,
            ascending: direction == .ascending
        )
        let json = knPanelsCall(op: "panels.filter_and_sort_query_rows", inputJson: RustBridge.encode(req))
        let orderedIds = RustBridge.decode(IdsRes.self, from: json)?.ids ?? []
        let byId = Dictionary(rows.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        return orderedIds.compactMap { byId[$0] }
    }

    // MARK: Line & Word Diff Engine + Review Decisions

    public static func diffLines(before: String, after: String) -> [KnowledgeDiffLine] {
        let json = knPanelsCall(op: "panels.diff_lines", inputJson: RustBridge.encode(DiffReq(before: before, after: after)))
        return RustBridge.decode([DiffLineDTO].self, from: json, fallback: []).map {
            KnowledgeDiffLine(
                id: $0.id,
                kind: KnowledgeDiffLineKind(rawValue: $0.kind) ?? .unchanged,
                text: $0.text,
                segments: $0.segments
            )
        }
    }

    public static func diffWords(before: String, after: String) -> (before: [KnowledgeDiffSegment], after: [KnowledgeDiffSegment]) {
        let json = knPanelsCall(op: "panels.diff_words", inputJson: RustBridge.encode(DiffReq(before: before, after: after)))
        guard let res = RustBridge.decode(DiffWordsRes.self, from: json) else { return ([], []) }
        return (res.before, res.after)
    }

    public static func pendingChanges(in page: KnowledgePage) -> [KnowledgePendingChange] {
        let json = knPanelsCall(
            op: "panels.pending_changes",
            inputJson: RustBridge.encode(ReviewsReq(reviews: encodeReviews(page.reviews)))
        )
        let refs = RustBridge.decode([PendingRefDTO].self, from: json, fallback: [])
        let reviewsById = Dictionary(page.reviews.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        return refs.compactMap { ref in
            guard let review = reviewsById[ref.reviewId],
                  ref.changeOffset < review.changes.count else { return nil }
            return KnowledgePendingChange(
                reviewId: ref.reviewId,
                changeIndex: ref.changeIndex,
                change: review.changes[ref.changeOffset],
                authorId: ref.authorId,
                createdAt: ref.createdAt,
                isStale: ref.isStale
            )
        }
    }

    public static func pastReviews(in page: KnowledgePage) -> [KnowledgeReview] {
        let json = knPanelsCall(
            op: "panels.past_review_ids",
            inputJson: RustBridge.encode(ReviewsReq(reviews: encodeReviews(page.reviews)))
        )
        let ids = Set(RustBridge.decode(IdsRes.self, from: json)?.ids ?? [])
        return page.reviews.filter { ids.contains($0.id) }
    }

    public static func bulkDecisions(
        for page: KnowledgePage,
        accept: Bool
    ) -> [(reviewId: String, decisions: [KnowledgeReviewDecision])] {
        let json = knPanelsCall(
            op: "panels.bulk_decisions",
            inputJson: RustBridge.encode(BulkReq(reviews: encodeReviews(page.reviews), accept: accept))
        )
        return RustBridge.decode([BulkBatchDTO].self, from: json, fallback: []).map { batch in
            (
                batch.reviewId,
                batch.decisions.map { KnowledgeReviewDecision(index: $0.index, accept: $0.accept, reason: $0.reason) }
            )
        }
    }

    public static func singleDecision(
        for item: KnowledgePendingChange,
        accept: Bool,
        reason: String? = nil
    ) -> KnowledgeReviewDecision {
        let json = knPanelsCall(
            op: "panels.single_decision",
            inputJson: RustBridge.encode(SingleDecisionReq(changeIndex: item.changeIndex, accept: accept, reason: reason))
        )
        if let dto = RustBridge.decode(DecisionDTO.self, from: json) {
            return KnowledgeReviewDecision(index: dto.index, accept: dto.accept, reason: dto.reason)
        }
        return KnowledgeReviewDecision(index: item.changeIndex, accept: accept, reason: nil)
    }
}
