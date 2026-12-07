import Foundation
import VesperClient

// MARK: - Explorer Mode, Destinations & Tree Models

public typealias KnowledgeViewMode = KnViewMode

extension KnViewMode: CaseIterable, RawRepresentable, Codable {
    public static var allCases: [KnViewMode] { [.yours, .agent] }

    public var rawValue: String {
        switch self {
        case .yours: "yours"
        case .agent: "agent"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "yours": self = .yours
        case "agent": self = .agent
        default: return nil
        }
    }
}

public enum KnowledgeDestination: Sendable, Equatable, Hashable {
    case home
    case start(KnowledgePageKind)
    case search(initialQuery: String?)
    case connect
    case graph
    case base(id: String)
    case folderBase(folder: String)
    case page(id: String)
    case attachment(id: String)
    case legacyWiki(path: String)

    public var activePageId: String? {
        if case .page(let id) = self { return id }
        return nil
    }

    public var activeAttachmentId: String? {
        if case .attachment(let id) = self { return id }
        return nil
    }

    public var activeBaseId: String? {
        if case .base(let id) = self { return id }
        return nil
    }

    public var activeFolderBase: String? {
        if case .folderBase(let folder) = self { return folder }
        return nil
    }
}

public struct KnowledgeTreeFolder: Sendable, Equatable, Hashable, Identifiable {
    public var id: String { path.isEmpty ? "__root__" : "f:\(path)" }
    public var name: String
    public var path: String
    public var folders: [KnowledgeTreeFolder]
    public var pages: [KnowledgePageRow]
    public var attachments: [KnowledgeAttachment]
    public var count: Int
    public var wordCount: Int

    public init(
        name: String,
        path: String,
        folders: [KnowledgeTreeFolder] = [],
        pages: [KnowledgePageRow] = [],
        attachments: [KnowledgeAttachment] = [],
        count: Int = 0,
        wordCount: Int = 0
    ) {
        self.name = name
        self.path = path
        self.folders = folders
        self.pages = pages
        self.attachments = attachments
        self.count = count
        self.wordCount = wordCount
    }
}

public enum KnowledgeExplorerRowKind: Sendable, Equatable, Hashable {
    case folder(KnowledgeTreeFolder)
    case page(KnowledgePageRow)
    case attachment(KnowledgeAttachment)
    case showMore(folderPath: String, hiddenCount: Int)
}

public struct KnowledgeExplorerRow: Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var depth: Int
    public var kind: KnowledgeExplorerRowKind

    public init(id: String, depth: Int, kind: KnowledgeExplorerRowKind) {
        self.id = id
        self.depth = depth
        self.kind = kind
    }
}

/// What the explorer derives from the tree to keep rows short: the title prefix each folder's
/// pages share (hidden on their rows) and the folders whose pages are all shared (badged once).
public struct KnowledgeExplorerDecor: Sendable, Equatable {
    public var titlePrefixes: [String: String]
    public var sharedFolders: Set<String>

    public init(titlePrefixes: [String: String] = [:], sharedFolders: Set<String> = []) {
        self.titlePrefixes = titlePrefixes
        self.sharedFolders = sharedFolders
    }
}

// MARK: - Drag-to-Move & Multi-Select Models

public typealias KnowledgeDragItem = KnDragItem

extension KnDragItemKind: RawRepresentable, Codable {
    public var rawValue: String {
        switch self {
        case .page: "page"
        case .folder: "folder"
        case .attachment: "attachment"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "page": self = .page
        case "folder": self = .folder
        case "attachment": self = .attachment
        default: return nil
        }
    }
}

extension KnDragItem: Codable {
    public typealias ItemKind = KnDragItemKind

    private enum CodingKeys: String, CodingKey {
        case kind, id, path, title, ref, contentType, url
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            kind: try c.decode(KnDragItemKind.self, forKey: .kind),
            id: try c.decode(String.self, forKey: .id),
            path: try c.decode(String.self, forKey: .path),
            title: try c.decode(String.self, forKey: .title),
            ref: try c.decodeIfPresent(String.self, forKey: .ref),
            contentType: try c.decodeIfPresent(String.self, forKey: .contentType),
            url: try c.decodeIfPresent(String.self, forKey: .url)
        )
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(kind, forKey: .kind)
        try c.encode(id, forKey: .id)
        try c.encode(path, forKey: .path)
        try c.encode(title, forKey: .title)
        try c.encodeIfPresent(ref, forKey: .ref)
        try c.encodeIfPresent(contentType, forKey: .contentType)
        try c.encodeIfPresent(url, forKey: .url)
    }

    public static func page(_ row: KnowledgePageRow) -> KnowledgeDragItem {
        KnowledgeDragItem(kind: .page, id: row.id, path: row.path, title: row.title)
    }

    public static func folder(_ folder: KnowledgeTreeFolder) -> KnowledgeDragItem {
        KnowledgeDragItem(kind: .folder, id: folder.path, path: folder.path, title: folder.name)
    }

    public static func attachment(_ attachment: KnowledgeAttachment) -> KnowledgeDragItem {
        KnowledgeDragItem(
            kind: .attachment,
            id: attachment.id,
            path: attachment.path,
            title: attachment.filename,
            ref: attachment.ref,
            contentType: attachment.contentType,
            url: attachment.url
        )
    }

    public func asKnowledgeEmbed() -> KnowledgeEmbed? {
        knShellDragAsEmbed(item: self).map(KnShellAdapters.toEmbed)
    }

    public func encodeDragPayload() -> String {
        knShellDragEncode(item: self)
    }

    public static func decodeDragPayload(_ raw: String) -> KnowledgeDragItem? {
        knShellDragDecode(raw: raw)
    }
}

public enum KnowledgeMovePlan: Sendable, Equatable {
    case movePage(id: String, newPath: String, title: String?)
    case moveFolder(from: String, to: String, updatedExpanded: Set<String>)
}

/// Multi-select state for explorer rows (`"f:<path>"` or `"p:<id>"`): click, ⌘-click toggle, ⇧-click range.
public struct KnowledgeSelection: Equatable, Sendable {
    public typealias Modifier = KnSelectionModifier

    public private(set) var selected: Set<String> = []
    public private(set) var focused: String?
    public private(set) var anchor: String?

    public init() {}

    private var ffiState: KnSelectionState {
        KnSelectionState(selected: Array(selected), focused: focused, anchor: anchor)
    }

    private mutating func apply(_ next: KnSelectionState) {
        selected = Set(next.selected)
        focused = next.focused
        anchor = next.anchor
    }

    public mutating func click(_ id: String, in ids: [String], modifier: Modifier = .none) {
        apply(knShellSelectionClick(state: ffiState, id: id, ids: ids, modifier: modifier))
    }

    public mutating func selectAll(_ ids: [String]) {
        apply(knShellSelectionSelectAll(state: ffiState, ids: ids))
    }

    public mutating func clear() {
        selected = []
        focused = nil
        anchor = nil
    }

    public mutating func prune(to ids: [String]) {
        apply(knShellSelectionPrune(state: ffiState, ids: ids))
    }

    public func targets(for id: String, in ids: [String]) -> [String] {
        knShellSelectionTargets(state: ffiState, id: id, ids: ids)
    }
}

// MARK: - Search Filter & Query Builder

public struct KnowledgeSearchFilter: Sendable, Equatable, Hashable {
    public var text: String
    public var tag: String
    public var folder: String
    public var propertyKey: String
    public var propertyValue: String
    public var audience: KnowledgeAudience?
    public var kind: KnowledgePageKind?
    public var orphansOnly: Bool
    public var unresolvedOnly: Bool
    public var includeAgent: Bool
    public var limit: Int
    public var offset: Int

    public init(
        text: String = "",
        tag: String = "",
        folder: String = "",
        propertyKey: String = "",
        propertyValue: String = "",
        audience: KnowledgeAudience? = nil,
        kind: KnowledgePageKind? = nil,
        orphansOnly: Bool = false,
        unresolvedOnly: Bool = false,
        includeAgent: Bool = false,
        limit: Int = 100,
        offset: Int = 0
    ) {
        self.text = text
        self.tag = tag
        self.folder = folder
        self.propertyKey = propertyKey
        self.propertyValue = propertyValue
        self.audience = audience
        self.kind = kind
        self.orphansOnly = orphansOnly
        self.unresolvedOnly = unresolvedOnly
        self.includeAgent = includeAgent
        self.limit = limit
        self.offset = offset
    }

    private var ffiFilter: KnSearchFilter {
        KnSearchFilter(
            text: text,
            tag: tag,
            folder: folder,
            propertyKey: propertyKey,
            propertyValue: propertyValue,
            audience: audience?.rawValue,
            kind: kind?.rawValue,
            orphansOnly: orphansOnly,
            unresolvedOnly: unresolvedOnly,
            includeAgent: includeAgent,
            limit: Int64(limit),
            offset: Int64(offset)
        )
    }

    public var hasActiveFilters: Bool {
        knShellSearchHasActiveFilters(filter: ffiFilter)
    }

    /// The `POST /api/v1/knowledge/query` endpoint is required when filtering by `properties` key=value.
    public var requiresPostQuery: Bool {
        knShellSearchRequiresPostQuery(filter: ffiFilter)
    }

    public func buildQuery() -> KnowledgePageQuery {
        let q = knShellSearchBuildQuery(filter: ffiFilter)
        return KnowledgePageQuery(
            text: q.text,
            folder: q.folder,
            tag: q.tag,
            audience: q.audience.flatMap(KnowledgeAudience.init(rawValue:)),
            properties: q.propertiesJson.flatMap(KnShellAdapters.decodeProps),
            orphans: q.orphans,
            unresolved: q.unresolved,
            includeAgent: q.includeAgent,
            kind: q.kind.flatMap(KnowledgePageKind.init(rawValue:)),
            limit: q.limit.map(Int.init),
            offset: q.offset.map(Int.init)
        )
    }

    public func buildRequest() -> APIRequest<KnowledgePageTable> {
        let query = buildQuery()
        if requiresPostQuery {
            return KnowledgeAPI.queryPages(query)
        }
        return KnowledgeAPI.listPages(
            q: query.text,
            tag: query.tag,
            folder: query.folder,
            audience: query.audience,
            includeAgent: query.includeAgent ?? false,
            orphans: query.orphans ?? false,
            unresolved: query.unresolved ?? false,
            kind: query.kind,
            limit: query.limit,
            offset: query.offset
        )
    }

    /// When a user types a property key without a value, narrow returned rows client-side to pages defining that key.
    public func matchesClientSidePropertyKey(_ row: KnowledgePageRow) -> Bool {
        knShellSearchMatchesClientSidePropertyKey(filter: ffiFilter, row: KnShellAdapters.fromPageRow(row))
    }
}

// MARK: - Home, Connect, Editor Seam & Import Models

public struct KnowledgeHomeSummary: Sendable, Equatable {
    public var pagesToReview: [KnowledgePageRow]
    public var inboxCaptures: [KnowledgePageRow]
    public var agentProposals: [KnowledgePageRow]
    public var latestPage: KnowledgePageRow?
    public var otherRecentPages: [KnowledgePageRow]
    public var kindCounts: [KnowledgePageKind: Int]
    public var topTags: [(tag: String, count: Int)]
    public var unresolvedCount: Int
    public var orphanCount: Int

    public static func == (lhs: KnowledgeHomeSummary, rhs: KnowledgeHomeSummary) -> Bool {
        lhs.pagesToReview == rhs.pagesToReview
            && lhs.inboxCaptures == rhs.inboxCaptures
            && lhs.agentProposals == rhs.agentProposals
            && lhs.latestPage == rhs.latestPage
            && lhs.otherRecentPages == rhs.otherRecentPages
            && lhs.kindCounts == rhs.kindCounts
            && lhs.topTags.map(\.tag) == rhs.topTags.map(\.tag)
            && lhs.topTags.map(\.count) == rhs.topTags.map(\.count)
            && lhs.unresolvedCount == rhs.unresolvedCount
            && lhs.orphanCount == rhs.orphanCount
    }
}

public struct KnowledgeRecentGroup: Sendable, Equatable, Identifiable {
    public enum Day: String, Sendable, Equatable {
        case today = "TODAY"
        case yesterday = "YESTERDAY"
        case earlier = "EARLIER"

        public var title: String { rawValue.capitalized }
    }

    public var day: Day
    public var rows: [KnowledgePageRow]
    public var id: Day.RawValue { day.rawValue }

    public init(day: Day, rows: [KnowledgePageRow]) {
        self.day = day
        self.rows = rows
    }
}

public typealias KnowledgeUnresolvedSource = KnUnresolvedSource
extension KnUnresolvedSource: Identifiable {}

public typealias KnowledgeUnresolvedTarget = KnUnresolvedTarget
extension KnUnresolvedTarget: Identifiable {
    public var id: String { name.lowercased() }
}

/// Target for `KnowledgePageEditorSlot` (seam for LAZYAGENTS-288).
public typealias KnowledgePageContentTarget = KnPageContentTarget

public typealias KnowledgeImportFilter = KnImportFilter
extension KnImportFilter: CaseIterable, RawRepresentable {
    public static var allCases: [KnImportFilter] {
        [.all, .renamed, .conflicts, .unresolved, .files, .skipped]
    }

    public var rawValue: String {
        switch self {
        case .all: "all"
        case .renamed: "renamed"
        case .conflicts: "conflicts"
        case .unresolved: "unresolved"
        case .files: "files"
        case .skipped: "skipped"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "all": self = .all
        case "renamed": self = .renamed
        case "conflicts": self = .conflicts
        case "unresolved": self = .unresolved
        case "files": self = .files
        case "skipped": self = .skipped
        default: return nil
        }
    }

    public var label: String { knShellImportFilterLabel(filter: self) }
}

public typealias KnowledgeImportStep = KnImportStep
extension KnImportStep: RawRepresentable {
    public var rawValue: Int {
        switch self {
        case .upload: 0
        case .review: 1
        case .importing: 2
        }
    }

    public init?(rawValue: Int) {
        switch rawValue {
        case 0: self = .upload
        case 1: self = .review
        case 2: self = .importing
        default: return nil
        }
    }
}

public struct KnowledgeImportEntryClassification: Sendable, Equatable {
    public var filter: KnowledgeImportFilter
    public var note: String
    public var symbol: String
    public var tone: Tone

    public init(filter: KnowledgeImportFilter, note: String, symbol: String, tone: Tone) {
        self.filter = filter
        self.note = note
        self.symbol = symbol
        self.tone = tone
    }
}

public struct KnowledgeImportReportSummary: Sendable, Equatable {
    public var createdOrUpdated: Int
    public var unchanged: Int
    public var conflicts: Int
    public var skippedOrFailed: Int
    public var failures: [KnowledgeImportResult]

    public init(
        createdOrUpdated: Int,
        unchanged: Int,
        conflicts: Int,
        skippedOrFailed: Int,
        failures: [KnowledgeImportResult]
    ) {
        self.createdOrUpdated = createdOrUpdated
        self.unchanged = unchanged
        self.conflicts = conflicts
        self.skippedOrFailed = skippedOrFailed
        self.failures = failures
    }
}

// MARK: - Typed FFI Adapters (KnowledgeAPI <-> Kn*)

private enum KnShellAdapters {
    static func encodeProps(_ props: [String: JSONValue]) -> String {
        guard !props.isEmpty,
              let data = try? JSONEncoder().encode(props),
              let str = String(data: data, encoding: .utf8)
        else { return "{}" }
        return str
    }

    static func decodeProps(_ json: String) -> [String: JSONValue] {
        guard !json.isEmpty, json != "{}",
              let data = json.data(using: .utf8),
              let props = try? JSONDecoder().decode([String: JSONValue].self, from: data)
        else { return [:] }
        return props
    }

    static func encodeJSONValue(_ value: JSONValue) -> String {
        guard let data = try? JSONEncoder().encode(value),
              let str = String(data: data, encoding: .utf8)
        else { return "null" }
        return str
    }

    static func decodeJSONValue(_ json: String) -> JSONValue? {
        guard let data = json.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(JSONValue.self, from: data)
    }

    static func fromPageRow(_ r: KnowledgePageRow) -> KnPageRow {
        KnPageRow(
            id: r.id,
            title: r.title,
            path: r.path,
            audience: r.audience.rawValue,
            summary: r.summary,
            propertiesJson: encodeProps(r.properties),
            updatedAt: r.updatedAt,
            versionId: r.versionId,
            pending: Int64(r.pending),
            unresolved: Int64(r.unresolved),
            wordCount: Int64(r.wordCount),
            kind: r.kind.rawValue,
            canvasId: r.canvasId,
            sheetWorkbookId: r.sheetWorkbookId
        )
    }

    static func toPageRow(_ r: KnPageRow) -> KnowledgePageRow {
        KnowledgePageRow(
            id: r.id,
            title: r.title,
            path: r.path,
            audience: KnowledgeAudience(rawValue: r.audience) ?? .private,
            summary: r.summary,
            properties: decodeProps(r.propertiesJson),
            updatedAt: r.updatedAt,
            versionId: r.versionId,
            pending: Int(r.pending),
            unresolved: Int(r.unresolved),
            wordCount: Int(r.wordCount),
            kind: KnowledgePageKind(rawValue: r.kind) ?? .document,
            canvasId: r.canvasId,
            sheetWorkbookId: r.sheetWorkbookId
        )
    }

    static func fromAttachment(_ a: KnowledgeAttachment) -> KnAttachment {
        KnAttachment(
            id: a.id,
            filename: a.filename,
            title: a.title,
            path: a.path,
            refVal: a.ref,
            url: a.url,
            contentType: a.contentType,
            sizeBytes: a.sizeBytes,
            createdAt: a.createdAt,
            usageCount: Int64(a.usageCount),
            usedIn: a.usedIn.map { KnAttachmentUsage(id: $0.id, title: $0.title, path: $0.path) },
            isOwner: a.isOwner
        )
    }

    static func toAttachment(_ a: KnAttachment) -> KnowledgeAttachment {
        KnowledgeAttachment(
            id: a.id,
            filename: a.filename,
            title: a.title,
            path: a.path,
            ref: a.refVal,
            url: a.url,
            contentType: a.contentType,
            sizeBytes: a.sizeBytes,
            createdAt: a.createdAt,
            usageCount: Int(a.usageCount),
            usedIn: a.usedIn.map { KnowledgeAttachmentUsage(id: $0.id, title: $0.title, path: $0.path) },
            isOwner: a.isOwner
        )
    }

    static func fromTree(_ root: KnowledgeTreeFolder) -> [KnTreeFolderNode] {
        var out: [KnTreeFolderNode] = []
        func walk(_ folder: KnowledgeTreeFolder, parent: UInt32?) {
            let idx = UInt32(out.count)
            out.append(KnTreeFolderNode(
                name: folder.name,
                path: folder.path,
                parentIndex: parent,
                pages: folder.pages.map(fromPageRow),
                attachments: folder.attachments.map(fromAttachment),
                count: Int64(folder.count),
                wordCount: Int64(folder.wordCount)
            ))
            for child in folder.folders {
                walk(child, parent: idx)
            }
        }
        walk(root, parent: nil)
        return out
    }

    static func toTree(_ nodes: [KnTreeFolderNode]) -> KnowledgeTreeFolder {
        guard !nodes.isEmpty else { return KnowledgeTreeFolder(name: "", path: "") }
        var childrenMap = Array(repeating: [Int](), count: nodes.count)
        for i in 1..<nodes.count {
            if let p = nodes[i].parentIndex {
                let pi = Int(p)
                if pi < i { childrenMap[pi].append(i) }
            }
        }
        func build(_ idx: Int) -> KnowledgeTreeFolder {
            let n = nodes[idx]
            return KnowledgeTreeFolder(
                name: n.name,
                path: n.path,
                folders: childrenMap[idx].map(build),
                pages: n.pages.map(toPageRow),
                attachments: n.attachments.map(toAttachment),
                count: Int(n.count),
                wordCount: Int(n.wordCount)
            )
        }
        return build(0)
    }

    static func fromEmbed(_ e: KnowledgeEmbed) -> KnEmbed {
        KnEmbed(
            refVal: e.ref,
            kind: e.kind,
            title: e.title,
            markdown: e.markdown,
            url: e.url,
            contentType: e.contentType,
            available: e.available,
            dataJson: e.data.map(encodeProps)
        )
    }

    static func toEmbed(_ e: KnEmbed) -> KnowledgeEmbed {
        KnowledgeEmbed(
            ref: e.refVal,
            kind: e.kind,
            title: e.title,
            markdown: e.markdown,
            url: e.url,
            contentType: e.contentType,
            available: e.available,
            data: e.dataJson.map(decodeProps)
        )
    }

    static func toPageInput(_ w: KnPageInput) -> KnowledgePageInput {
        KnowledgePageInput(
            title: w.title,
            path: w.path,
            bodyMd: w.bodyMd,
            properties: w.propertiesJson.map(decodeProps),
            audience: w.audience,
            baseVersionId: w.baseVersionId,
            note: w.note,
            template: w.template
        )
    }

    static func fromNetwork(_ n: KnowledgeNetwork) -> KnNetwork {
        KnNetwork(
            nodes: n.nodes.map { KnNetworkNode(id: $0.id, title: $0.title, path: $0.path, audience: $0.audience.rawValue) },
            links: n.links.map { KnNetworkLink(source: $0.source, target: $0.target, unresolved: $0.unresolved) }
        )
    }

    static func fromVaultEntry(_ e: KnowledgeVaultEntry) -> KnVaultEntry {
        KnVaultEntry(
            source: e.source,
            path: e.path,
            kind: e.kind,
            title: e.title,
            renamed: e.renamed,
            conflict: e.conflict,
            duplicate: e.duplicate,
            originalTitle: e.originalTitle,
            existingId: e.existingId,
            tags: e.tags,
            daily: e.daily,
            error: e.error,
            unsupported: e.unsupported
        )
    }

    static func toVaultEntry(_ e: KnVaultEntry) -> KnowledgeVaultEntry {
        KnowledgeVaultEntry(
            source: e.source,
            path: e.path,
            kind: e.kind,
            title: e.title,
            renamed: e.renamed,
            conflict: e.conflict,
            duplicate: e.duplicate,
            originalTitle: e.originalTitle,
            existingId: e.existingId,
            tags: e.tags,
            daily: e.daily,
            error: e.error,
            unsupported: e.unsupported
        )
    }
}

// MARK: - Knowledge Shell Domain Logic (Foundation-only for iOS-over-Tailscale portability)

public enum KnowledgeShellLogic: Sendable {
    public static let defaultAttachmentCapPerFolder = 8
    public static let importMaxBytes: Int64 = 2_000_000_000
    public static let maxOutlineLength = 4000

    // MARK: Routing

    public static func destination(for match: NativeRouteMatch) -> KnowledgeDestination {
        switch knShellDestination(
            screen: match.screen.rawValue,
            path: match.path,
            params: match.params,
            query: match.query
        ) {
        case .home: .home
        case .start(let kind): .start(KnowledgePageKind(rawValue: kind) ?? .document)
        case .search(let initialQuery): .search(initialQuery: initialQuery)
        case .connect: .connect
        case .graph: .graph
        case .base(let id): .base(id: id)
        case .folderBase(let folder): .folderBase(folder: folder)
        case .page(let id): .page(id: id)
        case .attachment(let id): .attachment(id: id)
        case .legacyWiki(let path): .legacyWiki(path: path)
        }
    }

    // MARK: Tree Building & Flattening

    public static let attachmentsFolderName = "attachments"

    public static func attachmentRoute(id: String) -> String {
        knShellAttachmentRoute(id: id)
    }

    public static func baseRoute(id: String) -> String {
        knShellBaseRoute(id: id)
    }

    public static func folderBaseRoute(folder: String) -> String {
        knShellFolderBaseRoute(folder: folder)
    }

    public static func markdownEmbedBlock(for refs: [String]) -> String {
        knShellMarkdownEmbedBlock(refs: refs)
    }

    /// Formats a sidebar drag item dropped into a Knowledge markdown editor:
    /// - `.page` -> `[[path]]` (or `![[path]]` when `optionHeld` is true)
    /// - `.attachment` -> `![[ref]]`
    /// - `.folder` -> `nil`
    public static func droppedMarkdown(for item: KnowledgeDragItem, optionHeld: Bool = false) -> String? {
        knShellDroppedMarkdown(item: item, optionHeld: optionHeld)
    }

    /// Formats a word count compactly for the Knowledge explorer sidebar (e.g. `42`, `1.2k`, `125k`, `1.2M`).
    /// Returns an empty string for `<= 0` so empty pages, decks, designs, and attachments stay uncluttered.
    public static func formatWordCount(_ count: Int) -> String {
        knShellFormatWordCount(count: Int64(count))
    }

    /// Exact human-readable tooltip for a word count (e.g. `1 word`, `1,234 words`).
    public static func formatWordCountTooltip(_ count: Int) -> String {
        knShellFormatWordCountTooltip(count: Int64(count))
    }

    /// Builds an Obsidian-style tree from flat page rows (folders first, Inbox prioritized at root, daily notes newest-first),
    /// placing Knowledge attachments in a top-level `attachments` folder when present (or always when `includeEmptyAttachmentsFolder` is true).
    public static func buildTree(
        from rows: [KnowledgePageRow],
        attachments: [KnowledgeAttachment] = [],
        prioritizeInbox: Bool = true,
        includeEmptyAttachmentsFolder: Bool = false
    ) -> KnowledgeTreeFolder {
        KnShellAdapters.toTree(knShellBuildTree(
            rows: rows.map(KnShellAdapters.fromPageRow),
            attachments: attachments.map(KnShellAdapters.fromAttachment),
            prioritizeInbox: prioritizeInbox,
            includeEmptyAttachmentsFolder: includeEmptyAttachmentsFolder
        ))
    }

    public static func flattenTree(
        _ root: KnowledgeTreeFolder,
        expanded: Set<String>,
        showAll: Set<String> = [],
        activeAttachmentId: String? = nil,
        attachmentCap: Int = defaultAttachmentCapPerFolder
    ) -> [KnowledgeExplorerRow] {
        knShellFlattenTree(
            rootNodes: KnShellAdapters.fromTree(root),
            expanded: Array(expanded),
            showAll: Array(showAll),
            activeAttachmentId: activeAttachmentId,
            attachmentCap: Int64(attachmentCap)
        ).map { row in
            let kind: KnowledgeExplorerRowKind = switch row.kind {
            case .folder(let folderNodes): .folder(KnShellAdapters.toTree(folderNodes))
            case .page(let page): .page(KnShellAdapters.toPageRow(page))
            case .attachment(let attachment): .attachment(KnShellAdapters.toAttachment(attachment))
            case .showMore(let folderPath, let hiddenCount):
                .showMore(folderPath: folderPath, hiddenCount: Int(hiddenCount))
            }
            return KnowledgeExplorerRow(id: row.id, depth: Int(row.depth), kind: kind)
        }
    }

    // MARK: Explorer Row Decor

    public static func sharedTitlePrefix(of titles: [String]) -> String? {
        knShellSharedTitlePrefix(titles: titles)
    }

    public static func explorerTitle(_ title: String, droppingPrefix prefix: String?) -> String {
        knShellExplorerTitle(title: title, droppingPrefix: prefix)
    }

    public static func explorerDecor(for root: KnowledgeTreeFolder) -> KnowledgeExplorerDecor {
        let decor = knShellExplorerDecor(rootNodes: KnShellAdapters.fromTree(root))
        return KnowledgeExplorerDecor(titlePrefixes: decor.titlePrefixes, sharedFolders: Set(decor.sharedFolders))
    }

    public static func filterAttachments(_ attachments: [KnowledgeAttachment], matching text: String) -> [KnowledgeAttachment] {
        knShellFilterAttachments(attachments: attachments.map(KnShellAdapters.fromAttachment), text: text)
            .map(KnShellAdapters.toAttachment)
    }

    public static func filterRows(_ rows: [KnowledgePageRow], matching text: String) -> [KnowledgePageRow] {
        knShellFilterRows(rows: rows.map(KnShellAdapters.fromPageRow), text: text)
            .map(KnShellAdapters.toPageRow)
    }

    public static func findFolder(at path: String, in root: KnowledgeTreeFolder) -> KnowledgeTreeFolder? {
        knShellFindFolder(path: path, rootNodes: KnShellAdapters.fromTree(root))
            .map(KnShellAdapters.toTree)
    }

    // MARK: Paths, Slugs, Rename, Duplicate & Drag-to-Move

    public static func slug(_ title: String) -> String {
        knShellSlug(title: title)
    }

    public static func pageHref(id: String, title: String = "") -> String {
        knShellPageHref(id: id, title: title)
    }

    public static func pageHref(for row: KnowledgePageRow) -> String {
        knShellPageHrefForRow(row: KnShellAdapters.fromPageRow(row))
    }

    public static func normalizeFolderPath(_ path: String) -> String {
        knShellNormalizeFolderPath(path: path)
    }

    public static func parentOf(_ path: String) -> String {
        knShellParentOf(path: path)
    }

    public static func nameOf(_ path: String) -> String {
        knShellNameOf(path: path)
    }

    public static func joinPath(_ folder: String, _ name: String) -> String {
        knShellJoinPath(folder: folder, name: name)
    }

    public static func ancestors(of path: String?) -> [String] {
        knShellAncestors(path: path)
    }

    public static func folderPaths(in root: KnowledgeTreeFolder) -> [String] {
        knShellFolderPaths(rootNodes: KnShellAdapters.fromTree(root))
    }

    public static func nameError(_ name: String) -> String? {
        knShellNameError(name: name)
    }

    /// Rewrites `path` when folder `from` moves to `to`; sibling paths with matching prefix (`NPCs2`) stay put.
    public static func movedPath(_ path: String, from: String, to: String) -> String {
        knShellMovedPath(path: path, from: from, to: to)
    }

    public static func moveTargets(
        folders: [String],
        path: String,
        isFolder: Bool,
        filter: String = ""
    ) -> [String] {
        knShellMoveTargets(folders: folders, path: path, isFolder: isFolder, filter: filter)
    }

    public static func planDrop(
        item: KnowledgeDragItem,
        ontoFolder destinationFolder: String,
        expanded: Set<String>
    ) -> KnowledgeMovePlan? {
        switch knShellPlanDrop(item: item, destinationFolder: destinationFolder, expanded: Array(expanded)) {
        case .movePage(let id, let newPath, let title):
            .movePage(id: id, newPath: newPath, title: title)
        case .moveFolder(let from, let to, let updatedExpanded):
            .moveFolder(from: from, to: to, updatedExpanded: Set(updatedExpanded))
        case nil:
            nil
        }
    }

    public static func planPageRename(page: KnowledgePageRow, newName: String) -> (title: String, path: String)? {
        guard let resp = knShellPlanPageRename(page: KnShellAdapters.fromPageRow(page), newName: newName) else {
            return nil
        }
        return (title: resp.title, path: resp.path)
    }

    public static func planFolderRename(
        folderPath: String,
        newName: String,
        expanded: Set<String>
    ) -> (from: String, to: String, updatedExpanded: Set<String>)? {
        guard let resp = knShellPlanFolderRename(
            folderPath: folderPath,
            newName: newName,
            expanded: Array(expanded)
        ) else { return nil }
        return (from: resp.from, to: resp.to, updatedExpanded: Set(resp.updatedExpanded))
    }

    public static func duplicatePageInput(from page: KnowledgePage, existingPaths: Set<String>) -> KnowledgePageInput {
        KnShellAdapters.toPageInput(knShellDuplicatePageInput(
            title: page.title,
            path: page.path,
            bodyMd: page.bodyMd,
            propertiesJson: KnShellAdapters.encodeProps(page.properties),
            audience: page.audience.rawValue,
            existingPaths: Array(existingPaths)
        ))
    }

    public static func nextUntitledPath(
        in folder: String,
        existingPaths: Set<String>,
        baseName: String = "Untitled"
    ) -> String {
        knShellNextUntitledPath(folder: folder, existingPaths: Array(existingPaths), baseName: baseName)
    }

    // MARK: Multi-Select & Bulk Plans

    public static func minimalDeletePlan(
        selectedRowIds: Set<String>,
        allPages: [KnowledgePageRow]
    ) -> (folders: [String], pageIds: [String], affectedPageCount: Int) {
        let resp = knShellMinimalDeletePlan(
            selectedRowIds: Array(selectedRowIds),
            allPages: allPages.map(KnShellAdapters.fromPageRow)
        )
        return (folders: resp.folders, pageIds: resp.pageIds, affectedPageCount: Int(resp.affectedPageCount))
    }

    public static func bulkMovePlan(
        selectedRowIds: Set<String>,
        intoFolder destinationFolder: String,
        allPages: [KnowledgePageRow]
    ) -> (folders: [(from: String, to: String)], pages: [(id: String, path: String)]) {
        let resp = knShellBulkMovePlan(
            selectedRowIds: Array(selectedRowIds),
            destinationFolder: destinationFolder,
            allPages: allPages.map(KnShellAdapters.fromPageRow)
        )
        return (
            folders: resp.folders.map { (from: $0.from, to: $0.to) },
            pages: resp.pages.map { (id: $0.id, path: $0.path) }
        )
    }

    public static func bulkAudienceTargets(
        selectedRowIds: Set<String>,
        allPages: [KnowledgePageRow],
        to audience: KnowledgeAudience
    ) -> [KnowledgePageRow] {
        knShellBulkAudienceTargets(
            selectedRowIds: Array(selectedRowIds),
            allPages: allPages.map(KnShellAdapters.fromPageRow),
            audience: audience.rawValue
        ).map(KnShellAdapters.toPageRow)
    }

    // MARK: Property & Tag Parsing

    public static func parsePropertyFilterValue(_ raw: String) -> JSONValue {
        KnShellAdapters.decodeJSONValue(knShellParsePropertyFilterValue(raw: raw)) ?? .string(raw)
    }

    public static func tags(of properties: [String: JSONValue]) -> [String] {
        knShellTagsOf(propertiesJson: KnShellAdapters.encodeProps(properties))
    }

    public static func extractTags(from rows: [KnowledgePageRow]) -> [(tag: String, count: Int)] {
        knShellExtractTags(rows: rows.map(KnShellAdapters.fromPageRow))
            .map { (tag: $0.tag, count: Int($0.count)) }
    }

    public static func extractPropertyKeys(from rows: [KnowledgePageRow]) -> [String] {
        knShellExtractPropertyKeys(rows: rows.map(KnShellAdapters.fromPageRow))
    }

    public static func visibleProperties(_ properties: [String: JSONValue]) -> [(key: String, value: JSONValue)] {
        knShellVisibleProperties(propertiesJson: KnShellAdapters.encodeProps(properties))
            .compactMap { entry in
                KnShellAdapters.decodeJSONValue(entry.valueJson).map { (key: entry.key, value: $0) }
            }
    }

    public static func formatPropertyValue(_ value: JSONValue) -> String {
        knShellFormatPropertyValue(valueJson: KnShellAdapters.encodeJSONValue(value))
    }

    // MARK: Home, Start, Connect, Capture & Presentation

    public static func greeting(for date: Date, calendar: Calendar = .current) -> String {
        knShellGreeting(hour: Int32(calendar.component(.hour, from: date)))
    }

    public static func firstName(from fullName: String?) -> String? {
        knShellFirstName(fullName: fullName)
    }

    public static func isoDay(_ date: Date, calendar: Calendar = .current) -> String {
        knShellIsoDay(
            year: Int32(calendar.component(.year, from: date)),
            month: Int32(calendar.component(.month, from: date)),
            day: Int32(calendar.component(.day, from: date))
        )
    }

    public static func isISODate(_ value: String) -> Bool {
        knShellIsIsoDate(value: value)
    }

    public static func relativeAgo(
        _ iso: String,
        now: Date = Date(),
        calendar: Calendar = .current,
        locale: Locale = Locale(identifier: "en_US_POSIX")
    ) -> String {
        guard let date = APIDate.parse(iso) else { return "" }
        let elapsed = now.timeIntervalSince(date)
        let sameDay = calendar.isDate(date, inSameDayAs: now)
        let isYesterday: Bool = {
            guard let yesterday = calendar.date(byAdding: .day, value: -1, to: now) else { return false }
            return calendar.isDate(date, inSameDayAs: yesterday)
        }()
        let formatter = DateFormatter()
        formatter.calendar = calendar
        formatter.timeZone = calendar.timeZone
        formatter.locale = locale
        let sameYear = calendar.component(.year, from: date) == calendar.component(.year, from: now)
        formatter.setLocalizedDateFormatFromTemplate(sameYear ? "MMM d" : "MMM d y")
        let fallback = formatter.string(from: date)
        return knShellRelativeAgo(
            elapsedSeconds: elapsed,
            isSameDay: sameDay,
            isYesterday: isYesterday,
            fallbackFormatted: fallback
        )
    }

    public static func isUntitled(_ title: String) -> Bool {
        knShellIsUntitled(title: title)
    }

    public static func displayTitle(for row: KnowledgePageRow) -> String {
        knShellDisplayTitle(row: KnShellAdapters.fromPageRow(row))
    }

    public static func folderDisplay(of path: String) -> String {
        knShellFolderDisplay(path: path)
    }

    public static func pageSymbol(for row: KnowledgePageRow) -> String {
        pageSymbol(kind: row.kind, hasQuery: row.properties["query"] != nil)
    }

    public static func pageSymbol(kind: KnowledgePageKind, hasQuery: Bool = false) -> String {
        knShellPageSymbol(kind: kind.rawValue, hasQuery: hasQuery)
    }

    public static func homeSummary(
        allPages: [KnowledgePageRow],
        recentPages: [KnowledgePageRow],
        inboxPages: [KnowledgePageRow],
        proposalPages: [KnowledgePageRow],
        network: KnowledgeNetwork? = nil
    ) -> KnowledgeHomeSummary {
        let resp = knShellHomeSummary(
            allPages: allPages.map(KnShellAdapters.fromPageRow),
            recentPages: recentPages.map(KnShellAdapters.fromPageRow),
            inboxPages: inboxPages.map(KnShellAdapters.fromPageRow),
            proposalPages: proposalPages.map(KnShellAdapters.fromPageRow),
            network: network.map(KnShellAdapters.fromNetwork)
        )
        var kindCounts: [KnowledgePageKind: Int] = [.document: 0, .sheet: 0, .deck: 0, .design: 0]
        for (k, v) in resp.kindCounts {
            if let kind = KnowledgePageKind(rawValue: k) {
                kindCounts[kind] = Int(v)
            }
        }
        return KnowledgeHomeSummary(
            pagesToReview: resp.pagesToReview.map(KnShellAdapters.toPageRow),
            inboxCaptures: resp.inboxCaptures.map(KnShellAdapters.toPageRow),
            agentProposals: resp.agentProposals.map(KnShellAdapters.toPageRow),
            latestPage: resp.latestPage.map(KnShellAdapters.toPageRow),
            otherRecentPages: resp.otherRecentPages.map(KnShellAdapters.toPageRow),
            kindCounts: kindCounts,
            topTags: resp.topTags.map { (tag: $0.tag, count: Int($0.count)) },
            unresolvedCount: Int(resp.unresolvedCount),
            orphanCount: Int(resp.orphanCount)
        )
    }

    static func isDefaultKindTitle(_ title: String) -> Bool {
        knShellIsDefaultKindTitle(title: title)
    }

    public static func isResumable(_ row: KnowledgePageRow) -> Bool {
        knShellIsResumable(row: KnShellAdapters.fromPageRow(row))
    }

    public static func recentDayGroups(
        _ rows: [KnowledgePageRow],
        now: Date = Date(),
        calendar: Calendar = .current
    ) -> [KnowledgeRecentGroup] {
        let yesterdayDate = calendar.date(byAdding: .day, value: -1, to: now)
        let buckets: [String] = rows.map { row in
            guard let date = APIDate.parse(row.updatedAt) else { return "EARLIER" }
            if calendar.isDate(date, inSameDayAs: now) { return "TODAY" }
            if let yesterdayDate, calendar.isDate(date, inSameDayAs: yesterdayDate) { return "YESTERDAY" }
            return "EARLIER"
        }
        return knShellRecentDayGroups(
            rows: rows.map(KnShellAdapters.fromPageRow),
            buckets: buckets
        ).compactMap { g in
            KnowledgeRecentGroup.Day(rawValue: g.day).map {
                KnowledgeRecentGroup(day: $0, rows: g.rows.map(KnShellAdapters.toPageRow))
            }
        }
    }

    public static func unresolvedTargets(in network: KnowledgeNetwork) -> [KnowledgeUnresolvedTarget] {
        knShellUnresolvedTargets(network: KnShellAdapters.fromNetwork(network))
    }

    // MARK: Start & Capture Helpers (web/lib/start.ts & capture.tsx)

    public static func isDeckBrief(_ s: String) -> Bool {
        knShellIsDeckBrief(s: s)
    }

    public static func isDesignBrief(_ s: String) -> Bool {
        knShellIsDesignBrief(s: s)
    }

    public static func designBriefTitle(_ s: String) -> String {
        knShellDesignBriefTitle(s: s)
    }

    public static func splitOutline(_ outline: String, title: String) -> (title: String, slides: String) {
        let resp = knShellSplitOutline(outline: outline, title: title)
        return (title: resp.title, slides: resp.slides)
    }

    public static func namedTemplates(from templates: [String: String]) -> [String] {
        knShellNamedTemplates(templates: templates)
    }

    public static func captureInput(from rawText: String) -> KnowledgePageInput? {
        knShellCaptureInput(rawText: rawText).map(KnShellAdapters.toPageInput)
    }

    // MARK: Page Editor Seam (LAZYAGENTS-288)

    public static func editorTarget(
        for page: KnowledgePage,
        query: [String: String] = [:]
    ) -> KnowledgePageContentTarget {
        knShellEditorTarget(
            id: page.id,
            title: page.title,
            kind: page.kind.rawValue,
            canvasId: page.canvasId,
            sheetWorkbookId: page.sheetWorkbookId,
            bodyMd: page.bodyMd,
            embeds: page.embeds.map(KnShellAdapters.fromEmbed),
            query: query
        )
    }

    // MARK: Obsidian Vault Import Helpers

    public static func normalizeImportFolder(_ raw: String) -> String {
        knShellNormalizeImportFolder(raw: raw)
    }

    public static func importStep(for job: KnowledgeImportJob?) -> KnowledgeImportStep {
        knShellImportStep(state: job?.state)
    }

    public static func isImportPolling(_ job: KnowledgeImportJob?) -> Bool {
        knShellIsImportPolling(state: job?.state)
    }

    public static func classifyImportEntry(_ entry: KnowledgeVaultEntry) -> KnowledgeImportEntryClassification {
        let resp = knShellClassifyImportEntry(entry: KnShellAdapters.fromVaultEntry(entry))
        return KnowledgeImportEntryClassification(
            filter: resp.filter,
            note: resp.note,
            symbol: resp.symbol,
            tone: Tone(rawValue: resp.tone) ?? .neutral
        )
    }

    public static func importFilterCounts(plan: KnowledgeVaultPlan?) -> [KnowledgeImportFilter: Int] {
        let raw = knShellImportFilterCounts(
            entries: plan?.entries.map(KnShellAdapters.fromVaultEntry) ?? [],
            unresolvedCount: Int64(plan?.unresolved.count ?? 0),
            hasPlan: plan != nil
        )
        var out: [KnowledgeImportFilter: Int] = [:]
        for f in KnowledgeImportFilter.allCases {
            out[f] = Int(raw[f.rawValue] ?? 0)
        }
        return out
    }

    public static func filteredImportEntries(
        plan: KnowledgeVaultPlan?,
        filter: KnowledgeImportFilter
    ) -> [KnowledgeVaultEntry] {
        knShellFilteredImportEntries(
            entries: plan?.entries.map(KnShellAdapters.fromVaultEntry) ?? [],
            hasPlan: plan != nil,
            filter: filter
        ).map(KnShellAdapters.toVaultEntry)
    }

    public static func importReportSummary(job: KnowledgeImportJob) -> KnowledgeImportReportSummary {
        let resp = knShellImportReportSummary(
            report: job.report?.map { KnImportResult(source: $0.source, status: $0.status, reason: $0.reason) }
        )
        return KnowledgeImportReportSummary(
            createdOrUpdated: Int(resp.createdOrUpdated),
            unchanged: Int(resp.unchanged),
            conflicts: Int(resp.conflicts),
            skippedOrFailed: Int(resp.skippedOrFailed),
            failures: resp.failures.map { KnowledgeImportResult(source: $0.source, status: $0.status, reason: $0.reason) }
        )
    }

    public static func formatByteCount(_ bytes: Int64) -> String {
        knShellFormatByteCount(bytes: bytes)
    }
}
