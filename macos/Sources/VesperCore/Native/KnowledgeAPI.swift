import Foundation
import VesperClient

private enum KnowledgeAPIRust {
    static func classify(_ embed: KnowledgeEmbed) -> KnApiEmbedClassification {
        knApiClassifyEmbed(input: KnApiEmbedClassifyInput(
            refVal: embed.ref, kind: embed.kind, title: embed.title,
            markdown: embed.markdown, url: embed.url, contentType: embed.contentType, available: embed.available
        ))
    }

    static func buildPath(_ route: String, id: String? = nil, versionId: String? = nil) -> String {
        knApiBuildPath(route: route, id: id, versionId: versionId) ?? "/api/v1/knowledge"
    }

    static func decodeProperties(_ json: String) -> [String: JSONValue] {
        guard let data = json.data(using: .utf8),
              let decoded = try? JSONDecoder().decode([String: JSONValue].self, from: data)
        else { return [:] }
        return decoded
    }

    static func mapPageRow(_ r: ApiKnPageRow) -> KnowledgePageRow {
        KnowledgePageRow(
            id: r.id, title: r.title, path: r.path,
            audience: KnowledgeAudience(rawValue: knApiNormalizeAudience(raw: r.audience)) ?? .private,
            summary: r.summary, properties: decodeProperties(r.propertiesJson),
            updatedAt: r.updatedAt, versionId: r.versionId,
            pending: Int(r.pending), unresolved: Int(r.unresolved), wordCount: Int(r.wordCount),
            kind: KnowledgePageKind(rawValue: knApiNormalizePageKind(raw: r.kind)) ?? .document,
            canvasId: r.canvasId, sheetWorkbookId: r.sheetWorkbookId
        )
    }
}

private extension KeyedDecodingContainer {
    func opt<T: Decodable>(_ key: Key, _ fallback: T) throws -> T {
        try decodeIfPresent(T.self, forKey: key) ?? fallback
    }
}

// MARK: - Knowledge Enums

public enum KnowledgeAudience: String, Codable, Sendable, CaseIterable, Hashable {
    case `private` = "private"
    case shared = "shared"
    case agent = "agent"

    public init(from decoder: any Decoder) throws {
        let raw = (try? decoder.singleValueContainer().decode(String.self)) ?? ""
        self = KnowledgeAudience(rawValue: knApiNormalizeAudience(raw: raw)) ?? .private
    }
}

public enum KnowledgePageKind: String, Codable, Sendable, CaseIterable, Hashable {
    case document, sheet, deck, design

    public init(from decoder: any Decoder) throws {
        let raw = (try? decoder.singleValueContainer().decode(String.self)) ?? ""
        self = KnowledgePageKind(rawValue: knApiNormalizePageKind(raw: raw)) ?? .document
    }
}

// MARK: - Pages, Embeds, Reviews & Versions

public struct KnowledgePageRow: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var title: String
    public var path: String
    public var audience: KnowledgeAudience
    public var summary: String
    public var properties: [String: JSONValue]
    public var updatedAt: String
    public var versionId: String?
    public var pending: Int
    public var unresolved: Int
    public var wordCount: Int
    public var kind: KnowledgePageKind
    public var canvasId: String?
    public var sheetWorkbookId: String?

    enum CodingKeys: String, CodingKey {
        case id, title, path, audience, summary, properties, pending, unresolved, kind
        case updatedAt = "updated_at", versionId = "version_id", wordCount = "word_count"
        case canvasId = "canvas_id", sheetWorkbookId = "sheet_workbook_id"
    }

    public init(
        id: String, title: String, path: String, audience: KnowledgeAudience = .private,
        summary: String = "", properties: [String: JSONValue] = [:], updatedAt: String = "",
        versionId: String? = nil, pending: Int = 0, unresolved: Int = 0, wordCount: Int = 0,
        kind: KnowledgePageKind = .document, canvasId: String? = nil, sheetWorkbookId: String? = nil
    ) {
        self.id = id; self.title = title; self.path = path; self.audience = audience
        self.summary = summary; self.properties = properties; self.updatedAt = updatedAt
        self.versionId = versionId; self.pending = pending; self.unresolved = unresolved
        self.wordCount = wordCount; self.kind = kind; self.canvasId = canvasId
        self.sheetWorkbookId = sheetWorkbookId
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        title = try c.opt(.title, ""); path = try c.opt(.path, "")
        audience = try c.opt(.audience, .private); summary = try c.opt(.summary, "")
        properties = try c.opt(.properties, [:]); updatedAt = try c.opt(.updatedAt, "")
        versionId = try c.decodeIfPresent(String.self, forKey: .versionId)
        pending = try c.opt(.pending, 0); unresolved = try c.opt(.unresolved, 0)
        wordCount = try c.opt(.wordCount, 0); kind = try c.opt(.kind, .document)
        canvasId = try c.decodeIfPresent(String.self, forKey: .canvasId)
        sheetWorkbookId = try c.decodeIfPresent(String.self, forKey: .sheetWorkbookId)
    }
}

public struct KnowledgePageTable: Codable, Sendable, Equatable {
    public var columns: [String]
    public var rows: [KnowledgePageRow]
    public var hasMore: Bool

    enum CodingKeys: String, CodingKey {
        case columns, rows
        case hasMore = "has_more"
    }

    public init(columns: [String] = [], rows: [KnowledgePageRow] = [], hasMore: Bool = false) {
        self.columns = columns; self.rows = rows; self.hasMore = hasMore
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        columns = try c.opt(.columns, []); rows = try c.opt(.rows, []); hasMore = try c.opt(.hasMore, false)
    }
}

public struct KnowledgePageQuery: Encodable, Sendable, Equatable {
    public var text: String?
    public var folder: String?
    public var tag: String?
    public var audience: KnowledgeAudience?
    public var properties: [String: JSONValue]?
    public var after: String?
    public var before: String?
    public var linksTo: String?
    public var orphans: Bool?
    public var unresolved: Bool?
    public var includeAgent: Bool?
    public var kind: KnowledgePageKind?
    public var limit: Int?
    public var offset: Int?

    public init(
        text: String? = nil, folder: String? = nil, tag: String? = nil,
        audience: KnowledgeAudience? = nil, properties: [String: JSONValue]? = nil,
        after: String? = nil, before: String? = nil, linksTo: String? = nil,
        orphans: Bool? = nil, unresolved: Bool? = nil, includeAgent: Bool? = nil,
        kind: KnowledgePageKind? = nil, limit: Int? = nil, offset: Int? = nil
    ) {
        self.text = text; self.folder = folder; self.tag = tag; self.audience = audience
        self.properties = properties; self.after = after; self.before = before
        self.linksTo = linksTo; self.orphans = orphans; self.unresolved = unresolved
        self.includeAgent = includeAgent; self.kind = kind; self.limit = limit; self.offset = offset
    }

    enum CodingKeys: String, CodingKey {
        case text, folder, tag, audience, properties, after, before, orphans, unresolved, kind, limit, offset
        case linksTo = "links_to", includeAgent = "include_agent"
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        if let text, !text.isEmpty { try c.encode(text, forKey: .text) }
        if let folder, !folder.isEmpty { try c.encode(folder, forKey: .folder) }
        if let tag, !tag.isEmpty { try c.encode(tag, forKey: .tag) }
        if let audience { try c.encode(audience, forKey: .audience) }
        if let properties, !properties.isEmpty { try c.encode(properties, forKey: .properties) }
        if let after, !after.isEmpty { try c.encode(after, forKey: .after) }
        if let before, !before.isEmpty { try c.encode(before, forKey: .before) }
        if let linksTo, !linksTo.isEmpty { try c.encode(linksTo, forKey: .linksTo) }
        if orphans == true { try c.encode(true, forKey: .orphans) }
        if unresolved == true { try c.encode(true, forKey: .unresolved) }
        if includeAgent == true { try c.encode(true, forKey: .includeAgent) }
        if let kind { try c.encode(kind, forKey: .kind) }
        if let limit { try c.encode(limit, forKey: .limit) }
        if let offset, offset > 0 { try c.encode(offset, forKey: .offset) }
    }
}

extension KnowledgeEmbed {
    public var isImageEmbed: Bool { KnowledgeAPIRust.classify(self).isImage }
    public var isVideoEmbed: Bool { KnowledgeAPIRust.classify(self).isVideo }
    public var isAudioEmbed: Bool { KnowledgeAPIRust.classify(self).isAudio }
    public var isPDFEmbed: Bool { KnowledgeAPIRust.classify(self).isPdf }
    public var isFileEmbed: Bool { KnowledgeAPIRust.classify(self).isFile }
    public var hasInlinePreview: Bool { KnowledgeAPIRust.classify(self).hasInlinePreview }
}

public struct KnowledgePageChange: Codable, Sendable, Equatable {
    public var raw: [String: JSONValue]

    public var kind: String? { raw["kind"]?.stringValue }
    public var before: String? { raw["before"]?.stringValue }
    public var after: String? { raw["after"]?.stringValue }
    public var why: String? { raw["why"]?.stringValue }
    public var state: String? { raw["state"]?.stringValue }
    public var key: String? { raw["key"]?.stringValue }
    public var index: Int? {
        if case .int(let value) = raw["index"] { return value }
        if case .double(let value) = raw["index"] { return Int(value) }
        return nil
    }

    public init(raw: [String: JSONValue] = [:]) { self.raw = raw }

    public init(from decoder: any Decoder) throws {
        raw = (try? decoder.singleValueContainer().decode([String: JSONValue].self)) ?? [:]
    }

    public func encode(to encoder: any Encoder) throws { try raw.encode(to: encoder) }
}

public struct KnowledgeReview: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var state: String
    public var reviewState: String?
    public var changes: [KnowledgePageChange]
    public var authorId: String
    public var createdAt: String

    enum CodingKeys: String, CodingKey {
        case id, state, changes
        case reviewState = "review_state", authorId = "author_id", createdAt = "created_at"
    }

    public init(
        id: String, state: String, reviewState: String? = nil,
        changes: [KnowledgePageChange] = [], authorId: String = "", createdAt: String = ""
    ) {
        self.id = id; self.state = state; self.reviewState = reviewState
        self.changes = changes; self.authorId = authorId; self.createdAt = createdAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        state = try c.opt(.state, "")
        reviewState = try c.decodeIfPresent(String.self, forKey: .reviewState)
        changes = try c.opt(.changes, [])
        authorId = try c.opt(.authorId, ""); createdAt = try c.opt(.createdAt, "")
    }
}

public struct PendingKnowledgeReview: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var pageId: String
    public var pageTitle: String
    public var pagePath: String
    public var audience: KnowledgeAudience
    public var state: String
    public var reviewState: String?
    public var changes: [KnowledgePageChange]
    public var note: String
    public var authorId: String
    public var createdAt: String

    enum CodingKeys: String, CodingKey {
        case id, audience, state, changes, note
        case pageId = "page_id", pageTitle = "page_title", pagePath = "page_path"
        case reviewState = "review_state", authorId = "author_id", createdAt = "created_at"
    }

    public init(
        id: String, pageId: String, pageTitle: String, pagePath: String = "",
        audience: KnowledgeAudience = .private, state: String = "suggested",
        reviewState: String? = "pending", changes: [KnowledgePageChange] = [],
        note: String = "", authorId: String = "", createdAt: String = ""
    ) {
        self.id = id; self.pageId = pageId; self.pageTitle = pageTitle; self.pagePath = pagePath
        self.audience = audience; self.state = state; self.reviewState = reviewState
        self.changes = changes; self.note = note; self.authorId = authorId; self.createdAt = createdAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id); pageId = try c.decode(String.self, forKey: .pageId)
        pageTitle = try c.opt(.pageTitle, ""); pagePath = try c.opt(.pagePath, "")
        audience = try c.opt(.audience, .private); state = try c.opt(.state, "")
        reviewState = try c.decodeIfPresent(String.self, forKey: .reviewState)
        changes = try c.opt(.changes, []); note = try c.opt(.note, "")
        authorId = try c.opt(.authorId, ""); createdAt = try c.opt(.createdAt, "")
    }

    /// Pending changes that still need an accept or reject decision.
    public var pendingChangeIndices: [Int] {
        knApiPendingChangeIndices(
            changes: changes.map { KnApiPendingChange(state: $0.state, index: $0.index.map(Int64.init)) }
        ).map(Int.init)
    }
}

public struct PendingKnowledgeReviewsResponse: Codable, Sendable, Equatable {
    public var reviews: [PendingKnowledgeReview]

    public init(reviews: [PendingKnowledgeReview] = []) { self.reviews = reviews }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        reviews = try c.opt(.reviews, [])
    }
}

public struct KnowledgePage: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var title: String
    public var path: String?
    public var audience: KnowledgeAudience
    public var kind: KnowledgePageKind
    public var canvasId: String?
    public var sheetWorkbookId: String?
    public var bodyMd: String?
    public var wordCount: Int
    public var versionId: String
    public var seq: Int
    public var properties: [String: JSONValue]
    public var direct: Bool
    public var paused: Bool
    public var chatId: String?
    public var url: String
    public var embeds: [KnowledgeEmbed]
    public var reviews: [KnowledgeReview]
    public var versions: [KnowledgeVersion]

    enum CodingKeys: String, CodingKey {
        case id, title, path, audience, kind, seq, properties, direct, paused, url, embeds, reviews, versions
        case canvasId = "canvas_id", sheetWorkbookId = "sheet_workbook_id"
        case bodyMd = "body_md", wordCount = "word_count", versionId = "version_id", chatId = "chat_id"
    }

    public init(
        id: String, title: String, path: String? = nil, audience: KnowledgeAudience = .private,
        kind: KnowledgePageKind = .document, canvasId: String? = nil, sheetWorkbookId: String? = nil,
        bodyMd: String? = nil, wordCount: Int = 0, versionId: String = "", seq: Int = 1,
        properties: [String: JSONValue] = [:], direct: Bool = false, paused: Bool = false,
        chatId: String? = nil, url: String = "", embeds: [KnowledgeEmbed] = [],
        reviews: [KnowledgeReview] = [], versions: [KnowledgeVersion] = []
    ) {
        self.id = id; self.title = title; self.path = path; self.audience = audience; self.kind = kind
        self.canvasId = canvasId; self.sheetWorkbookId = sheetWorkbookId; self.bodyMd = bodyMd
        self.wordCount = wordCount; self.versionId = versionId; self.seq = seq
        self.properties = properties; self.direct = direct; self.paused = paused; self.chatId = chatId
        self.url = url; self.embeds = embeds; self.reviews = reviews; self.versions = versions
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id); title = try c.opt(.title, "")
        path = try c.decodeIfPresent(String.self, forKey: .path)
        audience = try c.opt(.audience, .private); kind = try c.opt(.kind, .document)
        canvasId = try c.decodeIfPresent(String.self, forKey: .canvasId)
        sheetWorkbookId = try c.decodeIfPresent(String.self, forKey: .sheetWorkbookId)
        bodyMd = try c.decodeIfPresent(String.self, forKey: .bodyMd)
        wordCount = try c.opt(.wordCount, 0); versionId = try c.opt(.versionId, "")
        seq = try c.opt(.seq, 0); properties = try c.opt(.properties, [:])
        direct = try c.opt(.direct, false); paused = try c.opt(.paused, false)
        chatId = try c.decodeIfPresent(String.self, forKey: .chatId)
        url = try c.opt(.url, ""); embeds = try c.opt(.embeds, [])
        reviews = try c.opt(.reviews, []); versions = try c.opt(.versions, [])
    }
}

// MARK: - Network Graph

public struct KnowledgeNetworkNode: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var title: String
    public var path: String
    public var audience: KnowledgeAudience

    public init(id: String, title: String, path: String, audience: KnowledgeAudience = .private) {
        self.id = id; self.title = title; self.path = path; self.audience = audience
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id); title = try c.opt(.title, "")
        path = try c.opt(.path, ""); audience = try c.opt(.audience, .private)
    }
}

public struct KnowledgeNetwork: Codable, Sendable, Equatable {
    public var nodes: [KnowledgeNetworkNode]
    public var links: [KnowledgeNetworkLink]

    public init(nodes: [KnowledgeNetworkNode] = [], links: [KnowledgeNetworkLink] = []) {
        self.nodes = nodes; self.links = links
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        nodes = try c.opt(.nodes, []); links = try c.opt(.links, [])
    }
}

// MARK: - Attachments & Headings

public struct KnowledgeAttachment: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var filename: String
    public var title: String
    public var path: String
    public var ref: String
    public var url: String
    public var contentType: String
    public var sizeBytes: Int64
    public var createdAt: String
    public var usageCount: Int
    public var usedIn: [KnowledgeAttachmentUsage]
    public var isOwner: Bool

    enum CodingKeys: String, CodingKey {
        case id, filename, title, path, ref, url
        case contentType = "content_type", sizeBytes = "size_bytes", createdAt = "created_at"
        case usageCount = "usage_count", usedIn = "used_in", isOwner = "is_owner"
    }

    public init(
        id: String, filename: String, title: String? = nil, path: String? = nil,
        ref: String, url: String, contentType: String, sizeBytes: Int64 = 0,
        createdAt: String = "", usageCount: Int? = nil, usedIn: [KnowledgeAttachmentUsage] = [],
        isOwner: Bool = true
    ) {
        self.id = id; self.filename = filename; self.title = title ?? filename
        self.path = path ?? "attachments/\(filename)"; self.ref = ref; self.url = url
        self.contentType = contentType; self.sizeBytes = sizeBytes; self.createdAt = createdAt
        self.usedIn = usedIn; self.usageCount = usageCount ?? usedIn.count; self.isOwner = isOwner
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        filename = try c.opt(.filename, "")
        title = try c.opt(.title, filename)
        path = try c.opt(.path, "attachments/\(filename)")
        ref = try c.opt(.ref, ""); url = try c.opt(.url, "")
        contentType = try c.opt(.contentType, "application/octet-stream")
        sizeBytes = try c.opt(.sizeBytes, 0); createdAt = try c.opt(.createdAt, "")
        let decodedUsedIn = try c.opt(.usedIn, [KnowledgeAttachmentUsage]())
        usedIn = decodedUsedIn
        usageCount = try c.opt(.usageCount, decodedUsedIn.count)
        isOwner = try c.opt(.isOwner, true)
    }

    public var isOrphaned: Bool { usageCount == 0 }
    public var usageSummary: String { knApiAttachmentUsageSummary(usageCount: Int64(usageCount)) }

    public func asKnowledgeEmbed() -> KnowledgeEmbed {
        let e = knApiAttachmentAsEmbed(refVal: ref, filename: filename, title: title, url: url, contentType: contentType)
        return KnowledgeEmbed(
            ref: e.refVal, kind: e.kind, title: e.title, markdown: e.markdown,
            url: e.url, contentType: e.contentType, available: e.available
        )
    }
}

public struct KnowledgeHeadingRow: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { "\(pageId):\(position):\(anchor)" }
    public var pageId: String
    public var pageTitle: String
    public var pagePath: String
    public var audience: KnowledgeAudience
    public var level: Int
    public var anchor: String
    public var heading: String
    public var position: Int

    enum CodingKeys: String, CodingKey {
        case pageId = "page_id", pageTitle = "page_title", pagePath = "page_path"
        case audience, level, anchor, heading, position
    }

    public init(
        pageId: String, pageTitle: String, pagePath: String = "",
        audience: KnowledgeAudience = .private, level: Int = 1,
        anchor: String = "", heading: String, position: Int = 0
    ) {
        self.pageId = pageId; self.pageTitle = pageTitle; self.pagePath = pagePath
        self.audience = audience; self.level = level; self.anchor = anchor
        self.heading = heading; self.position = position
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        pageId = try c.decode(String.self, forKey: .pageId)
        pageTitle = try c.opt(.pageTitle, ""); pagePath = try c.opt(.pagePath, "")
        audience = try c.opt(.audience, .private); level = try c.opt(.level, 1)
        anchor = try c.opt(.anchor, ""); heading = try c.opt(.heading, ""); position = try c.opt(.position, 0)
    }
}

public struct KnowledgeHeadingsResponse: Codable, Sendable, Equatable {
    public var headings: [KnowledgeHeadingRow]

    public init(headings: [KnowledgeHeadingRow] = []) { self.headings = headings }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        headings = try c.opt(.headings, [])
    }
}

public struct KnowledgeAttachmentsResponse: Codable, Sendable, Equatable {
    public var folder: String
    public var attachments: [KnowledgeAttachment]

    public init(folder: String = "attachments", attachments: [KnowledgeAttachment] = []) {
        self.folder = folder; self.attachments = attachments
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        folder = try c.opt(.folder, "attachments"); attachments = try c.opt(.attachments, [])
    }
}

extension KnowledgeUploadedAsset {
    public func asKnowledgeEmbed() -> KnowledgeEmbed {
        let e = knApiUploadedAssetAsEmbed(refVal: ref, filename: filename, url: url, contentType: contentType)
        return KnowledgeEmbed(
            ref: e.refVal, kind: e.kind, title: e.title, markdown: e.markdown,
            url: e.url, contentType: e.contentType, available: e.available
        )
    }
}

private struct KnowledgeDailyBody: Encodable, Sendable { var date: String?; var folder: String?; var template: String? }
private struct KnowledgeFolderMoveBody: Encodable, Sendable { var from: String; var to: String; var agent: Bool }
private struct KnowledgeFolderDeleteBody: Encodable, Sendable { var folder: String; var agent: Bool }
private struct KnowledgeControlsBody: Encodable, Sendable { var direct: Bool; var paused: Bool }
private struct KnowledgeChatBody: Encodable, Sendable {
    var chatId: String
    enum CodingKeys: String, CodingKey { case chatId = "chat_id" }
}
private struct KnowledgeReviewResolveBody: Encodable, Sendable { var decisions: [KnowledgeReviewDecision] }
private struct KnowledgeFileCaptureBody: Encodable, Sendable { var folder: String?; var merge: String? }
private struct KnowledgeFromCanvasBody: Encodable, Sendable {
    var chatId: String; var canvasId: String; var folder: String?
    enum CodingKeys: String, CodingKey { case chatId = "chat_id", canvasId = "canvas_id", folder }
}
private struct KnowledgeConfirmImportBody: Encodable, Sendable { var policy: KnowledgeImportPolicy }
private struct KnowledgeAttachmentRenameBody: Encodable, Sendable { var filename: String }

// MARK: - Requests & Cache Invalidation

public enum KnowledgeAPI {
    public static let invalidation = QueryInvalidation(prefixes: [["knowledge"], ["wiki"], ["artifacts"]])

    private static func queryItems(_ pairs: [(String, String?)]) -> [URLQueryItem] {
        var query: [URLQueryItem] = []
        for (name, value) in pairs {
            if let value, !value.isEmpty { APIQuery.append(&query, name, value) }
        }
        return query
    }

    /// GET /api/v1/knowledge/pages — query-string based so `QueryStore` caches distinct filters cleanly.
    public static func listPages(
        q: String? = nil, tag: String? = nil, folder: String? = nil,
        audience: KnowledgeAudience? = nil, includeAgent: Bool = false,
        orphans: Bool = false, unresolved: Bool = false,
        kind: KnowledgePageKind? = nil, limit: Int? = nil, offset: Int? = nil
    ) -> APIRequest<KnowledgePageTable> {
        let query = knApiListPagesQuery(input: KnApiListPagesQueryInput(
            q: q, tag: tag, folder: folder, audience: audience?.rawValue,
            includeAgent: includeAgent, orphans: orphans, unresolved: unresolved,
            kind: kind?.rawValue, limit: limit.map(Int64.init), offset: offset.map(Int64.init)
        )).map { URLQueryItem(name: $0.name, value: $0.value) }
        return .get("/knowledge/pages", query: query)
    }

    /// POST /api/v1/knowledge/query — use via `client.send(...)` when filtering by `properties` or `linksTo`.
    public static func queryPages(_ body: KnowledgePageQuery) -> APIRequest<KnowledgePageTable> {
        .post("/knowledge/query", body: .json(body))
    }

    /// Fetches every explorer page across 200-row pages via Rust `api_kn_fetch_all_pages`.
    public static func fetchAllPages(includeAgent: Bool, using client: APIClient) async throws -> [KnowledgePageRow] {
        let rows = try await apiKnFetchAllPages(
            config: client.rustSessionConfig,
            transport: client.asRustTransport(),
            includeAgent: includeAgent
        )
        return rows.map(KnowledgeAPIRust.mapPageRow)
    }

    public static func getPage(id: String) -> APIRequest<KnowledgePage> {
        .get(KnowledgeAPIRust.buildPath("page", id: id), template: "/knowledge/pages/{id}")
    }

    public static func createPage(_ body: KnowledgePageInput) -> APIRequest<KnowledgePage> {
        .post("/knowledge/pages", body: .json(body))
    }

    public static func savePage(id: String, body: KnowledgePageInput) -> APIRequest<KnowledgePage> {
        .put(KnowledgeAPIRust.buildPath("page", id: id), template: "/knowledge/pages/{id}", body: .json(body))
    }

    public static func updatePage(id: String, body: KnowledgePageInput) -> APIRequest<KnowledgePage> {
        savePage(id: id, body: body)
    }

    public static func movePage(id: String, title: String? = nil, path: String) -> APIRequest<KnowledgePage> {
        savePage(id: id, body: KnowledgePageInput(title: title, path: path))
    }

    public static func deletePage(id: String) -> APIRequest<KnowledgeDeleteResponse> {
        .delete(KnowledgeAPIRust.buildPath("page", id: id), template: "/knowledge/pages/{id}")
    }

    public static func captureNote(_ body: KnowledgePageInput) -> APIRequest<KnowledgePage> {
        .post("/knowledge/capture", body: .json(body))
    }

    public static func dailyNote(date: String? = nil, folder: String? = nil, template: String? = nil) -> APIRequest<KnowledgePage> {
        .post("/knowledge/daily", body: .json(KnowledgeDailyBody(date: date, folder: folder, template: template)))
    }

    public static func updatePageControls(id: String, direct: Bool, paused: Bool) -> APIRequest<KnowledgePage> {
        .put(KnowledgeAPIRust.buildPath("page_controls", id: id), template: "/knowledge/pages/{id}/controls", body: .json(KnowledgeControlsBody(direct: direct, paused: paused)))
    }

    public static func attachChat(id: String, chatId: String) -> APIRequest<KnowledgePage> {
        .put(KnowledgeAPIRust.buildPath("page_chat", id: id), template: "/knowledge/pages/{id}/chat", body: .json(KnowledgeChatBody(chatId: chatId)))
    }

    public static func listPendingReviews() -> APIRequest<PendingKnowledgeReviewsResponse> {
        .get("/knowledge/reviews")
    }

    public static func resolveReview(id: String, versionId: String, decisions: [KnowledgeReviewDecision]) -> APIRequest<KnowledgePage> {
        .post(KnowledgeAPIRust.buildPath("page_review_resolve", id: id, versionId: versionId), template: "/knowledge/pages/{id}/reviews/{version}/resolve", body: .json(KnowledgeReviewResolveBody(decisions: decisions)))
    }

    public static func restoreVersion(id: String, versionId: String) -> APIRequest<KnowledgePage> {
        .post(KnowledgeAPIRust.buildPath("page_restore", id: id, versionId: versionId), template: "/knowledge/pages/{id}/restore/{version}")
    }

    public static func fileCapture(id: String, folder: String? = nil, merge: String? = nil) -> APIRequest<KnowledgePage> {
        .post(KnowledgeAPIRust.buildPath("page_file", id: id), template: "/knowledge/pages/{id}/file", body: .json(KnowledgeFileCaptureBody(folder: folder, merge: merge)))
    }

    public static func moveCanvasToPage(chatId: String, canvasId: String, folder: String? = nil) -> APIRequest<KnowledgePage> {
        .post("/knowledge/pages/from-canvas", body: .json(KnowledgeFromCanvasBody(chatId: chatId, canvasId: canvasId, folder: folder)))
    }

    public static func moveFolder(from: String, to: String, agent: Bool) -> APIRequest<KnowledgeMoveFolderResponse> {
        .post("/knowledge/folders/move", body: .json(KnowledgeFolderMoveBody(from: from, to: to, agent: agent)))
    }

    public static func deleteFolder(folder: String, agent: Bool) -> APIRequest<KnowledgeDeleteResponse> {
        .post("/knowledge/folders/delete", body: .json(KnowledgeFolderDeleteBody(folder: folder, agent: agent)))
    }

    public static func getSavedQuery(id: String) -> APIRequest<KnowledgePageTable> {
        .get(KnowledgeAPIRust.buildPath("page_saved_query", id: id), template: "/knowledge/pages/{id}/query")
    }

    public static func getNetwork(includeAgent: Bool = false) -> APIRequest<KnowledgeNetwork> {
        .get("/knowledge/network", query: queryItems([("include_agent", includeAgent ? "true" : nil)]))
    }

    public static func getTemplates() -> APIRequest<KnowledgeTemplatesResponse> {
        .get("/knowledge/templates")
    }

    public static func listAssets(q: String? = nil) -> APIRequest<KnowledgeAssetsResponse> {
        .get("/knowledge/assets", query: queryItems([("q", q)]))
    }

    public static func listAttachments(q: String? = nil) -> APIRequest<KnowledgeAttachmentsResponse> {
        .get("/knowledge/attachments", query: queryItems([("q", q)]))
    }

    public static func renameAttachment(id: String, filename: String) -> APIRequest<KnowledgeAttachment> {
        .patch(KnowledgeAPIRust.buildPath("attachment", id: id), template: "/knowledge/attachments/{id}", body: .json(KnowledgeAttachmentRenameBody(filename: filename)))
    }

    public static func deleteAttachment(id: String) -> APIRequest<KnowledgeAttachmentDeleteResponse> {
        .delete(KnowledgeAPIRust.buildPath("attachment", id: id), template: "/knowledge/attachments/{id}")
    }

    public static func listHeadings(q: String? = nil, includeAgent: Bool = false) -> APIRequest<KnowledgeHeadingsResponse> {
        .get("/knowledge/headings", query: queryItems([("q", q), ("include_agent", includeAgent ? "true" : nil)]))
    }

    public static func uploadAsset(data: Data, filename: String) -> APIRequest<KnowledgeUploadedAsset> {
        .post("/knowledge/assets", query: queryItems([("filename", filename)]), body: .raw(data, contentType: "application/octet-stream"))
    }

    public static func resolveLegacy(path: String) -> APIRequest<KnowledgeLegacyResponse> {
        var query: [URLQueryItem] = []
        APIQuery.append(&query, "path", path)
        return .get("/knowledge/legacy", query: query)
    }

    public static func listImports() -> APIRequest<KnowledgeImportsListResponse> {
        .get("/knowledge/imports")
    }

    public static func getImport(id: String) -> APIRequest<KnowledgeImportJob> {
        .get(KnowledgeAPIRust.buildPath("import", id: id), template: "/knowledge/imports/{id}")
    }

    public static func uploadVault(zipData: Data, folder: String = "") -> APIRequest<KnowledgeImportJob> {
        .post("/knowledge/imports", query: queryItems([("folder", folder)]), body: .raw(zipData, contentType: "application/zip"))
    }

    public static func confirmImport(id: String, policy: KnowledgeImportPolicy) -> APIRequest<KnowledgeImportJob> {
        .post(KnowledgeAPIRust.buildPath("import_confirm", id: id), template: "/knowledge/imports/{id}/confirm", body: .json(KnowledgeConfirmImportBody(policy: policy)))
    }

    public static func cancelImport(id: String) -> APIRequest<KnowledgeImportJob> {
        .post(KnowledgeAPIRust.buildPath("import_cancel", id: id), template: "/knowledge/imports/{id}/cancel")
    }

    public static func undoImport(id: String) -> APIRequest<KnowledgeImportJob> {
        .post(KnowledgeAPIRust.buildPath("import_undo", id: id), template: "/knowledge/imports/{id}/undo")
    }
}
