import Foundation
import VesperClient

// MARK: - Explorer Mode, Destinations & Tree Models

public enum KnowledgeViewMode: String, Codable, Sendable, CaseIterable, Hashable {
    case yours
    case agent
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

public struct KnowledgeDragItem: Codable, Sendable, Equatable, Hashable {
    public enum ItemKind: String, Codable, Sendable, Hashable {
        case page
        case folder
        case attachment
    }

    public var kind: ItemKind
    public var id: String
    public var path: String
    public var title: String
    public var ref: String?
    public var contentType: String?
    public var url: String?

    public init(
        kind: ItemKind,
        id: String,
        path: String,
        title: String,
        ref: String? = nil,
        contentType: String? = nil,
        url: String? = nil
    ) {
        self.kind = kind
        self.id = id
        self.path = path
        self.title = title
        self.ref = ref
        self.contentType = contentType
        self.url = url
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
        let json = knCoreCall(
            op: "shell.drag_as_embed",
            inputJson: RustBridge.encode(KnowledgeShellRust.DragItemReq(item: self))
        )
        return RustBridge.decode(KnowledgeEmbed.self, from: json)
    }

    public func encodeDragPayload() -> String {
        let json = knCoreCall(
            op: "shell.drag_encode",
            inputJson: RustBridge.encode(KnowledgeShellRust.DragItemReq(item: self))
        )
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? ""
    }

    public static func decodeDragPayload(_ raw: String) -> KnowledgeDragItem? {
        let json = knCoreCall(
            op: "shell.drag_decode",
            inputJson: RustBridge.encode(KnowledgeShellRust.RawReq(raw: raw))
        )
        return RustBridge.decode(KnowledgeDragItem.self, from: json)
    }
}

public enum KnowledgeMovePlan: Sendable, Equatable {
    case movePage(id: String, newPath: String, title: String?)
    case moveFolder(from: String, to: String, updatedExpanded: Set<String>)
}

/// Multi-select state for explorer rows (`"f:<path>"` or `"p:<id>"`): click, ⌘-click toggle, ⇧-click range.
public struct KnowledgeSelection: Equatable, Sendable {
    public enum Modifier: Sendable { case none, toggle, extend }

    public private(set) var selected: Set<String> = []
    public private(set) var focused: String?
    public private(set) var anchor: String?

    public init() {}

    private var wireState: KnowledgeShellRust.SelectionWire {
        KnowledgeShellRust.SelectionWire(selected: Array(selected), focused: focused, anchor: anchor)
    }

    private mutating func apply(_ wire: KnowledgeShellRust.SelectionWire) {
        selected = Set(wire.selected)
        focused = wire.focused
        anchor = wire.anchor
    }

    public mutating func click(_ id: String, in ids: [String], modifier: Modifier = .none) {
        let modStr: String
        switch modifier {
        case .none: modStr = "none"
        case .toggle: modStr = "toggle"
        case .extend: modStr = "extend"
        }
        let json = knCoreCall(
            op: "shell.selection_click",
            inputJson: RustBridge.encode(KnowledgeShellRust.SelectionClickReq(
                state: wireState,
                id: id,
                ids: ids,
                modifier: modStr
            ))
        )
        if let next = RustBridge.decode(KnowledgeShellRust.SelectionWire.self, from: json) {
            apply(next)
        }
    }

    public mutating func selectAll(_ ids: [String]) {
        let json = knCoreCall(
            op: "shell.selection_select_all",
            inputJson: RustBridge.encode(KnowledgeShellRust.SelectionIdsReq(state: wireState, ids: ids))
        )
        if let next = RustBridge.decode(KnowledgeShellRust.SelectionWire.self, from: json) {
            apply(next)
        }
    }

    public mutating func clear() {
        selected = []
        focused = nil
        anchor = nil
    }

    public mutating func prune(to ids: [String]) {
        let json = knCoreCall(
            op: "shell.selection_prune",
            inputJson: RustBridge.encode(KnowledgeShellRust.SelectionIdsReq(state: wireState, ids: ids))
        )
        if let next = RustBridge.decode(KnowledgeShellRust.SelectionWire.self, from: json) {
            apply(next)
        }
    }

    public func targets(for id: String, in ids: [String]) -> [String] {
        let json = knCoreCall(
            op: "shell.selection_targets",
            inputJson: RustBridge.encode(KnowledgeShellRust.SelectionTargetsReq(state: wireState, id: id, ids: ids))
        )
        return RustBridge.decode(KnowledgeShellRust.StringsResp.self, from: json)?.values ?? [id]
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

    private var wire: KnowledgeShellRust.SearchFilterWire {
        KnowledgeShellRust.SearchFilterWire(
            text: text,
            tag: tag,
            folder: folder,
            property_key: propertyKey,
            property_value: propertyValue,
            audience: audience?.rawValue,
            kind: kind?.rawValue,
            orphans_only: orphansOnly,
            unresolved_only: unresolvedOnly,
            include_agent: includeAgent,
            limit: limit,
            offset: offset
        )
    }

    public var hasActiveFilters: Bool {
        let json = knCoreCall(
            op: "shell.search_has_active_filters",
            inputJson: RustBridge.encode(KnowledgeShellRust.SearchFilterReq(filter: wire))
        )
        return RustBridge.decode(KnowledgeShellRust.BoolResp.self, from: json)?.value ?? false
    }

    /// The `POST /api/v1/knowledge/query` endpoint is required when filtering by `properties` key=value.
    public var requiresPostQuery: Bool {
        let json = knCoreCall(
            op: "shell.search_requires_post_query",
            inputJson: RustBridge.encode(KnowledgeShellRust.SearchFilterReq(filter: wire))
        )
        return RustBridge.decode(KnowledgeShellRust.BoolResp.self, from: json)?.value ?? false
    }

    public func buildQuery() -> KnowledgePageQuery {
        let json = knCoreCall(
            op: "shell.search_build_query",
            inputJson: RustBridge.encode(KnowledgeShellRust.SearchFilterReq(filter: wire))
        )
        guard let q = RustBridge.decode(KnowledgeShellRust.PageQueryResp.self, from: json) else {
            return KnowledgePageQuery(limit: limit)
        }
        return KnowledgePageQuery(
            text: q.text,
            folder: q.folder,
            tag: q.tag,
            audience: q.audience.flatMap(KnowledgeAudience.init(rawValue:)),
            properties: q.properties,
            orphans: q.orphans,
            unresolved: q.unresolved,
            includeAgent: q.include_agent,
            kind: q.kind.flatMap(KnowledgePageKind.init(rawValue:)),
            limit: q.limit,
            offset: q.offset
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
        let json = knCoreCall(
            op: "shell.search_matches_client_side_property_key",
            inputJson: RustBridge.encode(KnowledgeShellRust.SearchMatchesPropKeyReq(filter: wire, row: row))
        )
        return RustBridge.decode(KnowledgeShellRust.BoolResp.self, from: json)?.value ?? true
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

public struct KnowledgeUnresolvedSource: Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var title: String

    public init(id: String, title: String) {
        self.id = id
        self.title = title
    }
}

public struct KnowledgeUnresolvedTarget: Sendable, Equatable, Hashable, Identifiable {
    public var id: String { name.lowercased() }
    public var name: String
    public var sources: [KnowledgeUnresolvedSource]

    public init(name: String, sources: [KnowledgeUnresolvedSource]) {
        self.name = name
        self.sources = sources
    }
}

/// Target for `KnowledgePageEditorSlot` (seam for LAZYAGENTS-288).
public enum KnowledgePageContentTarget: Sendable, Equatable {
    case sheet(workbookId: String, hostedPath: String)
    case deck(canvasId: String, hostedPath: String)
    case design(canvasId: String, hostedPath: String)
    case pdf(sourcePath: String, title: String)
    case hostedPage(hostedPath: String)
}

public enum KnowledgeImportFilter: String, Sendable, CaseIterable, Hashable {
    case all
    case renamed
    case conflicts
    case unresolved
    case files
    case skipped

    public var label: String {
        let json = knCoreCall(
            op: "shell.import_filter_label",
            inputJson: RustBridge.encode(KnowledgeShellRust.TextReq(text: rawValue))
        )
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? "All"
    }
}

public enum KnowledgeImportStep: Int, Sendable, Equatable {
    case upload = 0
    case review = 1
    case importing = 2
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

// MARK: - Rust Wire Bridge Helpers

private enum KnowledgeShellRust {
    struct StringResp: Decodable { let value: String }
    struct OptStringResp: Decodable { let value: String? }
    struct BoolResp: Decodable { let value: Bool }
    struct IntResp: Decodable { let value: Int }
    struct StringsResp: Decodable { let values: [String] }
    struct ValueResp: Decodable { let value: JSONValue }

    struct DragItemReq: Encodable { let item: KnowledgeDragItem }
    struct RawReq: Encodable { let raw: String }
    struct TextReq: Encodable { let text: String }
    struct IdReq: Encodable { let id: String }
    struct FolderReq: Encodable { let folder: String }
    struct RefsReq: Encodable { let refs: [String] }
    struct CountReq: Encodable { let count: Int }
    struct BytesReq: Encodable { let bytes: Int64 }
    struct HourReq: Encodable { let hour: Int }
    struct IsoDayReq: Encodable { let year: Int; let month: Int; let day: Int }
    struct OptPathReq: Encodable { let path: String? }
    struct OptStateReq: Encodable { let state: String? }

    struct SelectionWire: Codable {
        let selected: [String]
        let focused: String?
        let anchor: String?
    }
    struct SelectionClickReq: Encodable {
        let state: SelectionWire
        let id: String
        let ids: [String]
        let modifier: String
    }
    struct SelectionIdsReq: Encodable { let state: SelectionWire; let ids: [String] }
    struct SelectionTargetsReq: Encodable { let state: SelectionWire; let id: String; let ids: [String] }

    struct SearchFilterWire: Encodable {
        let text: String
        let tag: String
        let folder: String
        let property_key: String
        let property_value: String
        let audience: String?
        let kind: String?
        let orphans_only: Bool
        let unresolved_only: Bool
        let include_agent: Bool
        let limit: Int
        let offset: Int
    }
    struct SearchFilterReq: Encodable { let filter: SearchFilterWire }
    struct SearchMatchesPropKeyReq: Encodable { let filter: SearchFilterWire; let row: KnowledgePageRow }
    struct PageQueryResp: Decodable {
        let text: String?
        let folder: String?
        let tag: String?
        let audience: String?
        let properties: [String: JSONValue]?
        let orphans: Bool?
        let unresolved: Bool?
        let include_agent: Bool?
        let kind: String?
        let limit: Int?
        let offset: Int?
    }

    struct DestinationReq: Encodable {
        let screen: String
        let path: String
        let params: [String: String]
        let query: [String: String]
    }
    struct DestinationResp: Decodable {
        let type: String
        let kind: String?
        let initial_query: String?
        let id: String?
        let folder: String?
        let path: String?

        func toModel() -> KnowledgeDestination {
            switch type {
            case "start":
                return .start(kind.flatMap(KnowledgePageKind.init(rawValue:)) ?? .document)
            case "search":
                return .search(initialQuery: initial_query)
            case "connect":
                return .connect
            case "graph":
                return .graph
            case "base":
                return .base(id: id ?? "")
            case "folder_base":
                return .folderBase(folder: folder ?? "")
            case "page":
                return .page(id: id ?? "")
            case "attachment":
                return .attachment(id: id ?? "")
            case "legacy_wiki":
                return .legacyWiki(path: path ?? "")
            default:
                return .home
            }
        }
    }

    struct DroppedMarkdownReq: Encodable { let item: KnowledgeDragItem; let option_held: Bool }

    struct TreeFolderWire: Codable {
        let name: String
        let path: String
        let folders: [TreeFolderWire]
        let pages: [KnowledgePageRow]
        let attachments: [KnowledgeAttachment]
        let count: Int
        let word_count: Int

        init(from folder: KnowledgeTreeFolder) {
            self.name = folder.name
            self.path = folder.path
            self.folders = folder.folders.map(TreeFolderWire.init(from:))
            self.pages = folder.pages
            self.attachments = folder.attachments
            self.count = folder.count
            self.word_count = folder.wordCount
        }

        func toModel() -> KnowledgeTreeFolder {
            KnowledgeTreeFolder(
                name: name,
                path: path,
                folders: folders.map { $0.toModel() },
                pages: pages,
                attachments: attachments,
                count: count,
                wordCount: word_count
            )
        }
    }

    struct BuildTreeReq: Encodable {
        let rows: [KnowledgePageRow]
        let attachments: [KnowledgeAttachment]
        let prioritize_inbox: Bool
        let include_empty_attachments_folder: Bool
    }
    struct FlattenTreeReq: Encodable {
        let root: TreeFolderWire
        let expanded: [String]
        let show_all: [String]
        let active_attachment_id: String?
        let attachment_cap: Int
    }
    struct ExplorerRowKindWire: Decodable {
        let type: String
        let folder: TreeFolderWire?
        let page: KnowledgePageRow?
        let attachment: KnowledgeAttachment?
        let folder_path: String?
        let hidden_count: Int?

        func toModel() -> KnowledgeExplorerRowKind? {
            switch type {
            case "folder": return folder.map { .folder($0.toModel()) }
            case "page": return page.map { .page($0) }
            case "attachment": return attachment.map { .attachment($0) }
            case "show_more": return .showMore(folderPath: folder_path ?? "", hiddenCount: hidden_count ?? 0)
            default: return nil
            }
        }
    }
    struct ExplorerRowWire: Decodable {
        let id: String
        let depth: Int
        let kind: ExplorerRowKindWire
    }
    struct TreeReq: Encodable { let root: TreeFolderWire }
    struct TitlesReq: Encodable { let titles: [String] }
    struct ExplorerTitleReq: Encodable { let title: String; let dropping_prefix: String? }
    struct ExplorerDecorResp: Decodable {
        let title_prefixes: [String: String]
        let shared_folders: [String]
    }
    struct FilterAttachmentsReq: Encodable { let attachments: [KnowledgeAttachment]; let text: String }
    struct FilterRowsReq: Encodable { let rows: [KnowledgePageRow]; let text: String }
    struct FindFolderReq: Encodable { let path: String; let root: TreeFolderWire }
    struct PageHrefReq: Encodable { let id: String; let title: String }
    struct RowReq: Encodable { let row: KnowledgePageRow }
    struct JoinPathReq: Encodable { let folder: String; let name: String }
    struct MovedPathReq: Encodable { let path: String; let from: String; let to: String }
    struct MoveTargetsReq: Encodable { let folders: [String]; let path: String; let is_folder: Bool; let filter: String }
    struct PlanDropReq: Encodable { let item: KnowledgeDragItem; let destination_folder: String; let expanded: [String] }
    struct MovePlanResp: Decodable {
        let type: String
        let id: String?
        let new_path: String?
        let title: String?
        let from: String?
        let to: String?
        let updated_expanded: [String]?

        func toModel() -> KnowledgeMovePlan? {
            switch type {
            case "move_page":
                return .movePage(id: id ?? "", newPath: new_path ?? "", title: title)
            case "move_folder":
                return .moveFolder(from: from ?? "", to: to ?? "", updatedExpanded: Set(updated_expanded ?? []))
            default:
                return nil
            }
        }
    }
    struct PlanPageRenameReq: Encodable { let page: KnowledgePageRow; let new_name: String }
    struct PageRenameResp: Decodable { let title: String; let path: String }
    struct PlanFolderRenameReq: Encodable { let folder_path: String; let new_name: String; let expanded: [String] }
    struct FolderRenameResp: Decodable { let from: String; let to: String; let updated_expanded: [String] }
    struct DuplicatePageReq: Encodable {
        let title: String
        let path: String?
        let body_md: String?
        let properties: [String: JSONValue]
        let audience: String
        let existing_paths: [String]
    }
    struct PageInputResp: Decodable {
        let title: String?
        let path: String?
        let body_md: String?
        let properties: [String: JSONValue]?
        let audience: String?
        let base_version_id: String?
        let note: String?
        let template: String?

        func toModel() -> KnowledgePageInput {
            KnowledgePageInput(
                title: title,
                path: path,
                bodyMd: body_md,
                properties: properties,
                audience: audience,
                baseVersionId: base_version_id,
                note: note,
                template: template
            )
        }
    }
    struct NextUntitledPathReq: Encodable { let folder: String; let existing_paths: [String]; let base_name: String }
    struct MinimalDeletePlanReq: Encodable { let selected_row_ids: [String]; let all_pages: [KnowledgePageRow] }
    struct MinimalDeletePlanResp: Decodable { let folders: [String]; let page_ids: [String]; let affected_page_count: Int }
    struct BulkMovePlanReq: Encodable { let selected_row_ids: [String]; let destination_folder: String; let all_pages: [KnowledgePageRow] }
    struct FolderMoveWire: Decodable { let from: String; let to: String }
    struct PageMoveWire: Decodable { let id: String; let path: String }
    struct BulkMovePlanResp: Decodable { let folders: [FolderMoveWire]; let pages: [PageMoveWire] }
    struct BulkAudienceTargetsReq: Encodable { let selected_row_ids: [String]; let all_pages: [KnowledgePageRow]; let audience: String }
    struct PropertiesReq: Encodable { let properties: [String: JSONValue] }
    struct RowsOnlyReq: Encodable { let rows: [KnowledgePageRow] }
    struct ValueOnlyReq: Encodable { let value: JSONValue }
    struct TagCountResp: Decodable { let tag: String; let count: Int }
    struct PropertyEntryResp: Decodable { let key: String; let value: JSONValue }
    struct RelativeAgoReq: Encodable {
        let elapsed_seconds: Double
        let is_same_day: Bool
        let is_yesterday: Bool
        let fallback_formatted: String
    }
    struct PageSymbolReq: Encodable { let kind: String; let has_query: Bool }
    struct HomeSummaryReq: Encodable {
        let all_pages: [KnowledgePageRow]
        let recent_pages: [KnowledgePageRow]
        let inbox_pages: [KnowledgePageRow]
        let proposal_pages: [KnowledgePageRow]
        let network: KnowledgeNetwork?
    }
    struct HomeSummaryResp: Decodable {
        let pages_to_review: [KnowledgePageRow]
        let inbox_captures: [KnowledgePageRow]
        let agent_proposals: [KnowledgePageRow]
        let latest_page: KnowledgePageRow?
        let other_recent_pages: [KnowledgePageRow]
        let kind_counts: [String: Int]
        let top_tags: [TagCountResp]
        let unresolved_count: Int
        let orphan_count: Int
    }
    struct RecentDayGroupsReq: Encodable { let rows: [KnowledgePageRow]; let buckets: [String] }
    struct RecentGroupResp: Decodable { let day: String; let rows: [KnowledgePageRow] }
    struct NetworkReq: Encodable { let network: KnowledgeNetwork }
    struct UnresolvedSourceResp: Decodable { let id: String; let title: String }
    struct UnresolvedTargetResp: Decodable { let name: String; let sources: [UnresolvedSourceResp] }
    struct SplitOutlineReq: Encodable { let outline: String; let title: String }
    struct SplitOutlineResp: Decodable { let title: String; let slides: String }
    struct TemplatesReq: Encodable { let templates: [String: String] }
    struct EditorTargetReq: Encodable {
        let id: String
        let title: String
        let kind: String
        let canvas_id: String?
        let sheet_workbook_id: String?
        let body_md: String?
        let embeds: [KnowledgeEmbed]
        let query: [String: String]
    }
    struct EditorTargetResp: Decodable {
        let type: String
        let workbook_id: String?
        let canvas_id: String?
        let hosted_path: String?
        let source_path: String?
        let title: String?

        func toModel() -> KnowledgePageContentTarget {
            switch type {
            case "sheet": return .sheet(workbookId: workbook_id ?? "", hostedPath: hosted_path ?? "")
            case "deck": return .deck(canvasId: canvas_id ?? "", hostedPath: hosted_path ?? "")
            case "design": return .design(canvasId: canvas_id ?? "", hostedPath: hosted_path ?? "")
            case "pdf": return .pdf(sourcePath: source_path ?? "", title: title ?? "PDF")
            default: return .hostedPage(hostedPath: hosted_path ?? "")
            }
        }
    }
    struct ImportEntryReq: Encodable { let entry: KnowledgeVaultEntry }
    struct ImportEntryClassResp: Decodable { let filter: String; let note: String; let symbol: String; let tone: String }
    struct OptPlanReq: Encodable { let plan: KnowledgeVaultPlan? }
    struct FilteredImportEntriesReq: Encodable { let plan: KnowledgeVaultPlan?; let filter: String }
    struct ImportJobReq: Encodable { let job: KnowledgeImportJob }
    struct ImportReportSummaryResp: Decodable {
        let created_or_updated: Int
        let unchanged: Int
        let conflicts: Int
        let skipped_or_failed: Int
        let failures: [KnowledgeImportResult]
    }
}

// MARK: - Knowledge Shell Domain Logic (Foundation-only for iOS-over-Tailscale portability)

public enum KnowledgeShellLogic: Sendable {
    public static let defaultAttachmentCapPerFolder = 8
    public static let importMaxBytes: Int64 = 2_000_000_000
    public static let maxOutlineLength = 4000

    // MARK: Routing

    public static func destination(for match: NativeRouteMatch) -> KnowledgeDestination {
        let json = knCoreCall(
            op: "shell.destination",
            inputJson: RustBridge.encode(KnowledgeShellRust.DestinationReq(
                screen: match.screen.rawValue,
                path: match.path,
                params: match.params,
                query: match.query
            ))
        )
        return RustBridge.decode(KnowledgeShellRust.DestinationResp.self, from: json)?.toModel() ?? .home
    }

    // MARK: Tree Building & Flattening

    public static let attachmentsFolderName = "attachments"

    public static func attachmentRoute(id: String) -> String {
        let json = knCoreCall(op: "shell.attachment_route", inputJson: RustBridge.encode(KnowledgeShellRust.IdReq(id: id)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? "/knowledge/attachments/\(id)"
    }

    public static func baseRoute(id: String) -> String {
        let json = knCoreCall(op: "shell.base_route", inputJson: RustBridge.encode(KnowledgeShellRust.IdReq(id: id)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? "/knowledge/bases/\(id)"
    }

    public static func folderBaseRoute(folder: String) -> String {
        let json = knCoreCall(op: "shell.folder_base_route", inputJson: RustBridge.encode(KnowledgeShellRust.FolderReq(folder: folder)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? "/knowledge/bases"
    }

    public static func markdownEmbedBlock(for refs: [String]) -> String {
        let json = knCoreCall(op: "shell.markdown_embed_block", inputJson: RustBridge.encode(KnowledgeShellRust.RefsReq(refs: refs)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? ""
    }

    /// Formats a sidebar drag item dropped into a Knowledge markdown editor:
    /// - `.page` -> `[[path]]` (or `![[path]]` when `optionHeld` is true)
    /// - `.attachment` -> `![[ref]]`
    /// - `.folder` -> `nil`
    public static func droppedMarkdown(for item: KnowledgeDragItem, optionHeld: Bool = false) -> String? {
        let json = knCoreCall(
            op: "shell.dropped_markdown",
            inputJson: RustBridge.encode(KnowledgeShellRust.DroppedMarkdownReq(item: item, option_held: optionHeld))
        )
        return RustBridge.decode(KnowledgeShellRust.OptStringResp.self, from: json)?.value
    }

    /// Formats a word count compactly for the Knowledge explorer sidebar (e.g. `42`, `1.2k`, `125k`, `1.2M`).
    /// Returns an empty string for `<= 0` so empty pages, decks, designs, and attachments stay uncluttered.
    public static func formatWordCount(_ count: Int) -> String {
        let json = knCoreCall(op: "shell.format_word_count", inputJson: RustBridge.encode(KnowledgeShellRust.CountReq(count: count)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? ""
    }

    /// Exact human-readable tooltip for a word count (e.g. `1 word`, `1,234 words`).
    public static func formatWordCountTooltip(_ count: Int) -> String {
        let json = knCoreCall(op: "shell.format_word_count_tooltip", inputJson: RustBridge.encode(KnowledgeShellRust.CountReq(count: count)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? "\(count) words"
    }

    /// Builds an Obsidian-style tree from flat page rows (folders first, Inbox prioritized at root, daily notes newest-first),
    /// placing Knowledge attachments in a top-level `attachments` folder when present (or always when `includeEmptyAttachmentsFolder` is true).
    public static func buildTree(
        from rows: [KnowledgePageRow],
        attachments: [KnowledgeAttachment] = [],
        prioritizeInbox: Bool = true,
        includeEmptyAttachmentsFolder: Bool = false
    ) -> KnowledgeTreeFolder {
        let json = knCoreCall(
            op: "shell.build_tree",
            inputJson: RustBridge.encode(KnowledgeShellRust.BuildTreeReq(
                rows: rows,
                attachments: attachments,
                prioritize_inbox: prioritizeInbox,
                include_empty_attachments_folder: includeEmptyAttachmentsFolder
            ))
        )
        return RustBridge.decode(KnowledgeShellRust.TreeFolderWire.self, from: json)?.toModel()
            ?? KnowledgeTreeFolder(name: "", path: "")
    }

    public static func flattenTree(
        _ root: KnowledgeTreeFolder,
        expanded: Set<String>,
        showAll: Set<String> = [],
        activeAttachmentId: String? = nil,
        attachmentCap: Int = defaultAttachmentCapPerFolder
    ) -> [KnowledgeExplorerRow] {
        let json = knCoreCall(
            op: "shell.flatten_tree",
            inputJson: RustBridge.encode(KnowledgeShellRust.FlattenTreeReq(
                root: KnowledgeShellRust.TreeFolderWire(from: root),
                expanded: Array(expanded),
                show_all: Array(showAll),
                active_attachment_id: activeAttachmentId,
                attachment_cap: attachmentCap
            ))
        )
        let decoded = RustBridge.decode([KnowledgeShellRust.ExplorerRowWire].self, from: json) ?? []
        return decoded.compactMap { row in
            row.kind.toModel().map { KnowledgeExplorerRow(id: row.id, depth: row.depth, kind: $0) }
        }
    }

    // MARK: Explorer Row Decor

    /// The leading label most of a folder's titles share, separator included (`"ADR - "`), or nil.
    /// A narrow sidebar truncates `ADR - Project spaces` and `ADR - Provider routing` to the same
    /// text, so the explorer hides the label. It must lead at least three titles and half the folder;
    /// dated titles (`2026-11-24 \u{2014} \u{2026}`) differ per page and so never qualify.
    public static func sharedTitlePrefix(of titles: [String]) -> String? {
        let json = knCoreCall(op: "shell.shared_title_prefix", inputJson: RustBridge.encode(KnowledgeShellRust.TitlesReq(titles: titles)))
        return RustBridge.decode(KnowledgeShellRust.OptStringResp.self, from: json)?.value
    }

    /// A page title as its explorer row shows it, without its folder's shared prefix.
    public static func explorerTitle(_ title: String, droppingPrefix prefix: String?) -> String {
        let json = knCoreCall(
            op: "shell.explorer_title",
            inputJson: RustBridge.encode(KnowledgeShellRust.ExplorerTitleReq(title: title, dropping_prefix: prefix))
        )
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? title
    }

    public static func explorerDecor(for root: KnowledgeTreeFolder) -> KnowledgeExplorerDecor {
        let json = knCoreCall(
            op: "shell.explorer_decor",
            inputJson: RustBridge.encode(KnowledgeShellRust.TreeReq(root: KnowledgeShellRust.TreeFolderWire(from: root)))
        )
        guard let resp = RustBridge.decode(KnowledgeShellRust.ExplorerDecorResp.self, from: json) else {
            return KnowledgeExplorerDecor()
        }
        return KnowledgeExplorerDecor(titlePrefixes: resp.title_prefixes, sharedFolders: Set(resp.shared_folders))
    }

    public static func filterAttachments(_ attachments: [KnowledgeAttachment], matching text: String) -> [KnowledgeAttachment] {
        let json = knCoreCall(
            op: "shell.filter_attachments",
            inputJson: RustBridge.encode(KnowledgeShellRust.FilterAttachmentsReq(attachments: attachments, text: text))
        )
        return RustBridge.decode([KnowledgeAttachment].self, from: json) ?? attachments
    }

    public static func filterRows(_ rows: [KnowledgePageRow], matching text: String) -> [KnowledgePageRow] {
        let json = knCoreCall(
            op: "shell.filter_rows",
            inputJson: RustBridge.encode(KnowledgeShellRust.FilterRowsReq(rows: rows, text: text))
        )
        return RustBridge.decode([KnowledgePageRow].self, from: json) ?? rows
    }

    public static func findFolder(at path: String, in root: KnowledgeTreeFolder) -> KnowledgeTreeFolder? {
        let json = knCoreCall(
            op: "shell.find_folder",
            inputJson: RustBridge.encode(KnowledgeShellRust.FindFolderReq(
                path: path,
                root: KnowledgeShellRust.TreeFolderWire(from: root)
            ))
        )
        return RustBridge.decode(KnowledgeShellRust.TreeFolderWire.self, from: json)?.toModel()
    }

    // MARK: Paths, Slugs, Rename, Duplicate & Drag-to-Move

    public static func slug(_ title: String) -> String {
        let json = knCoreCall(op: "shell.slug", inputJson: RustBridge.encode(KnowledgeShellRust.TextReq(text: title)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? ""
    }

    public static func pageHref(id: String, title: String = "") -> String {
        let json = knCoreCall(op: "shell.page_href", inputJson: RustBridge.encode(KnowledgeShellRust.PageHrefReq(id: id, title: title)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? "/knowledge/\(id)"
    }

    /// Returns the navigation href for a Knowledge explorer row.
    /// Sheets, designs and slide decks open in their dedicated full-screen editors so their
    /// own sidebar and inspector own the window chrome instead of stacking a second panel next
    /// to the Knowledge explorer.
    public static func pageHref(for row: KnowledgePageRow) -> String {
        let json = knCoreCall(op: "shell.page_href_for_row", inputJson: RustBridge.encode(KnowledgeShellRust.RowReq(row: row)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? pageHref(id: row.id, title: row.title)
    }

    public static func normalizeFolderPath(_ path: String) -> String {
        let json = knCoreCall(op: "shell.normalize_folder_path", inputJson: RustBridge.encode(KnowledgeShellRust.TextReq(text: path)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? ""
    }

    public static func parentOf(_ path: String) -> String {
        let json = knCoreCall(op: "shell.parent_of", inputJson: RustBridge.encode(KnowledgeShellRust.TextReq(text: path)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? ""
    }

    public static func nameOf(_ path: String) -> String {
        let json = knCoreCall(op: "shell.name_of", inputJson: RustBridge.encode(KnowledgeShellRust.TextReq(text: path)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? path
    }

    public static func joinPath(_ folder: String, _ name: String) -> String {
        let json = knCoreCall(op: "shell.join_path", inputJson: RustBridge.encode(KnowledgeShellRust.JoinPathReq(folder: folder, name: name)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? name
    }

    public static func ancestors(of path: String?) -> [String] {
        let json = knCoreCall(op: "shell.ancestors", inputJson: RustBridge.encode(KnowledgeShellRust.OptPathReq(path: path)))
        return RustBridge.decode(KnowledgeShellRust.StringsResp.self, from: json)?.values ?? []
    }

    public static func folderPaths(in root: KnowledgeTreeFolder) -> [String] {
        let json = knCoreCall(
            op: "shell.folder_paths",
            inputJson: RustBridge.encode(KnowledgeShellRust.TreeReq(root: KnowledgeShellRust.TreeFolderWire(from: root)))
        )
        return RustBridge.decode(KnowledgeShellRust.StringsResp.self, from: json)?.values ?? []
    }

    public static func nameError(_ name: String) -> String? {
        let json = knCoreCall(op: "shell.name_error", inputJson: RustBridge.encode(KnowledgeShellRust.TextReq(text: name)))
        return RustBridge.decode(KnowledgeShellRust.OptStringResp.self, from: json)?.value
    }

    /// Rewrites `path` when folder `from` moves to `to`; sibling paths with matching prefix (`NPCs2`) stay put.
    public static func movedPath(_ path: String, from: String, to: String) -> String {
        let json = knCoreCall(op: "shell.moved_path", inputJson: RustBridge.encode(KnowledgeShellRust.MovedPathReq(path: path, from: from, to: to)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? path
    }

    public static func moveTargets(
        folders: [String],
        path: String,
        isFolder: Bool,
        filter: String = ""
    ) -> [String] {
        let json = knCoreCall(
            op: "shell.move_targets",
            inputJson: RustBridge.encode(KnowledgeShellRust.MoveTargetsReq(folders: folders, path: path, is_folder: isFolder, filter: filter))
        )
        return RustBridge.decode(KnowledgeShellRust.StringsResp.self, from: json)?.values ?? []
    }

    public static func planDrop(
        item: KnowledgeDragItem,
        ontoFolder destinationFolder: String,
        expanded: Set<String>
    ) -> KnowledgeMovePlan? {
        let json = knCoreCall(
            op: "shell.plan_drop",
            inputJson: RustBridge.encode(KnowledgeShellRust.PlanDropReq(
                item: item,
                destination_folder: destinationFolder,
                expanded: Array(expanded)
            ))
        )
        return RustBridge.decode(KnowledgeShellRust.MovePlanResp.self, from: json)?.toModel()
    }

    public static func planPageRename(page: KnowledgePageRow, newName: String) -> (title: String, path: String)? {
        let json = knCoreCall(
            op: "shell.plan_page_rename",
            inputJson: RustBridge.encode(KnowledgeShellRust.PlanPageRenameReq(page: page, new_name: newName))
        )
        guard let resp = RustBridge.decode(KnowledgeShellRust.PageRenameResp.self, from: json) else { return nil }
        return (title: resp.title, path: resp.path)
    }

    public static func planFolderRename(
        folderPath: String,
        newName: String,
        expanded: Set<String>
    ) -> (from: String, to: String, updatedExpanded: Set<String>)? {
        let json = knCoreCall(
            op: "shell.plan_folder_rename",
            inputJson: RustBridge.encode(KnowledgeShellRust.PlanFolderRenameReq(
                folder_path: folderPath,
                new_name: newName,
                expanded: Array(expanded)
            ))
        )
        guard let resp = RustBridge.decode(KnowledgeShellRust.FolderRenameResp.self, from: json) else { return nil }
        return (from: resp.from, to: resp.to, updatedExpanded: Set(resp.updated_expanded))
    }

    public static func duplicatePageInput(from page: KnowledgePage, existingPaths: Set<String>) -> KnowledgePageInput {
        let json = knCoreCall(
            op: "shell.duplicate_page_input",
            inputJson: RustBridge.encode(KnowledgeShellRust.DuplicatePageReq(
                title: page.title,
                path: page.path,
                body_md: page.bodyMd,
                properties: page.properties,
                audience: page.audience.rawValue,
                existing_paths: Array(existingPaths)
            ))
        )
        return RustBridge.decode(KnowledgeShellRust.PageInputResp.self, from: json)?.toModel()
            ?? KnowledgePageInput(title: "Untitled copy", path: "Untitled copy", bodyMd: page.bodyMd ?? "")
    }

    public static func nextUntitledPath(
        in folder: String,
        existingPaths: Set<String>,
        baseName: String = "Untitled"
    ) -> String {
        let json = knCoreCall(
            op: "shell.next_untitled_path",
            inputJson: RustBridge.encode(KnowledgeShellRust.NextUntitledPathReq(
                folder: folder,
                existing_paths: Array(existingPaths),
                base_name: baseName
            ))
        )
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? baseName
    }

    // MARK: Multi-Select & Bulk Plans

    public static func minimalDeletePlan(
        selectedRowIds: Set<String>,
        allPages: [KnowledgePageRow]
    ) -> (folders: [String], pageIds: [String], affectedPageCount: Int) {
        let json = knCoreCall(
            op: "shell.minimal_delete_plan",
            inputJson: RustBridge.encode(KnowledgeShellRust.MinimalDeletePlanReq(
                selected_row_ids: Array(selectedRowIds),
                all_pages: allPages
            ))
        )
        guard let resp = RustBridge.decode(KnowledgeShellRust.MinimalDeletePlanResp.self, from: json) else {
            return (folders: [], pageIds: [], affectedPageCount: 0)
        }
        return (folders: resp.folders, pageIds: resp.page_ids, affectedPageCount: resp.affected_page_count)
    }

    public static func bulkMovePlan(
        selectedRowIds: Set<String>,
        intoFolder destinationFolder: String,
        allPages: [KnowledgePageRow]
    ) -> (folders: [(from: String, to: String)], pages: [(id: String, path: String)]) {
        let json = knCoreCall(
            op: "shell.bulk_move_plan",
            inputJson: RustBridge.encode(KnowledgeShellRust.BulkMovePlanReq(
                selected_row_ids: Array(selectedRowIds),
                destination_folder: destinationFolder,
                all_pages: allPages
            ))
        )
        guard let resp = RustBridge.decode(KnowledgeShellRust.BulkMovePlanResp.self, from: json) else {
            return (folders: [], pages: [])
        }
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
        let json = knCoreCall(
            op: "shell.bulk_audience_targets",
            inputJson: RustBridge.encode(KnowledgeShellRust.BulkAudienceTargetsReq(
                selected_row_ids: Array(selectedRowIds),
                all_pages: allPages,
                audience: audience.rawValue
            ))
        )
        return RustBridge.decode([KnowledgePageRow].self, from: json) ?? []
    }

    // MARK: Property & Tag Parsing

    public static func parsePropertyFilterValue(_ raw: String) -> JSONValue {
        let json = knCoreCall(
            op: "shell.parse_property_filter_value",
            inputJson: RustBridge.encode(KnowledgeShellRust.RawReq(raw: raw))
        )
        return RustBridge.decode(KnowledgeShellRust.ValueResp.self, from: json)?.value ?? .string(raw)
    }

    public static func tags(of properties: [String: JSONValue]) -> [String] {
        let json = knCoreCall(
            op: "shell.tags_of",
            inputJson: RustBridge.encode(KnowledgeShellRust.PropertiesReq(properties: properties))
        )
        return RustBridge.decode(KnowledgeShellRust.StringsResp.self, from: json)?.values ?? []
    }

    public static func extractTags(from rows: [KnowledgePageRow]) -> [(tag: String, count: Int)] {
        let json = knCoreCall(
            op: "shell.extract_tags",
            inputJson: RustBridge.encode(KnowledgeShellRust.RowsOnlyReq(rows: rows))
        )
        let decoded = RustBridge.decode([KnowledgeShellRust.TagCountResp].self, from: json) ?? []
        return decoded.map { (tag: $0.tag, count: $0.count) }
    }

    public static func extractPropertyKeys(from rows: [KnowledgePageRow]) -> [String] {
        let json = knCoreCall(
            op: "shell.extract_property_keys",
            inputJson: RustBridge.encode(KnowledgeShellRust.RowsOnlyReq(rows: rows))
        )
        return RustBridge.decode(KnowledgeShellRust.StringsResp.self, from: json)?.values ?? []
    }

    public static func visibleProperties(_ properties: [String: JSONValue]) -> [(key: String, value: JSONValue)] {
        let json = knCoreCall(
            op: "shell.visible_properties",
            inputJson: RustBridge.encode(KnowledgeShellRust.PropertiesReq(properties: properties))
        )
        let decoded = RustBridge.decode([KnowledgeShellRust.PropertyEntryResp].self, from: json) ?? []
        return decoded.map { (key: $0.key, value: $0.value) }
    }

    public static func formatPropertyValue(_ value: JSONValue) -> String {
        let json = knCoreCall(
            op: "shell.format_property_value",
            inputJson: RustBridge.encode(KnowledgeShellRust.ValueOnlyReq(value: value))
        )
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? ""
    }

    // MARK: Home, Start, Connect, Capture & Presentation

    public static func greeting(for date: Date, calendar: Calendar = .current) -> String {
        let hour = calendar.component(.hour, from: date)
        let json = knCoreCall(op: "shell.greeting", inputJson: RustBridge.encode(KnowledgeShellRust.HourReq(hour: hour)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? "Good evening"
    }

    public static func firstName(from fullName: String?) -> String? {
        let json = knCoreCall(op: "shell.first_name", inputJson: RustBridge.encode(KnowledgeShellRust.OptPathReq(path: fullName)))
        return RustBridge.decode(KnowledgeShellRust.OptStringResp.self, from: json)?.value
    }

    public static func isoDay(_ date: Date, calendar: Calendar = .current) -> String {
        let y = calendar.component(.year, from: date)
        let m = calendar.component(.month, from: date)
        let d = calendar.component(.day, from: date)
        let json = knCoreCall(op: "shell.iso_day", inputJson: RustBridge.encode(KnowledgeShellRust.IsoDayReq(year: y, month: m, day: d)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? ""
    }

    public static func isISODate(_ value: String) -> Bool {
        let json = knCoreCall(op: "shell.is_iso_date", inputJson: RustBridge.encode(KnowledgeShellRust.TextReq(text: value)))
        return RustBridge.decode(KnowledgeShellRust.BoolResp.self, from: json)?.value ?? false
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
        let json = knCoreCall(
            op: "shell.relative_ago",
            inputJson: RustBridge.encode(KnowledgeShellRust.RelativeAgoReq(
                elapsed_seconds: elapsed,
                is_same_day: sameDay,
                is_yesterday: isYesterday,
                fallback_formatted: fallback
            ))
        )
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? fallback
    }

    public static func isUntitled(_ title: String) -> Bool {
        let json = knCoreCall(op: "shell.is_untitled", inputJson: RustBridge.encode(KnowledgeShellRust.TextReq(text: title)))
        return RustBridge.decode(KnowledgeShellRust.BoolResp.self, from: json)?.value ?? false
    }

    public static func displayTitle(for row: KnowledgePageRow) -> String {
        let json = knCoreCall(op: "shell.display_title", inputJson: RustBridge.encode(KnowledgeShellRust.RowReq(row: row)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? "Untitled"
    }

    public static func folderDisplay(of path: String) -> String {
        let json = knCoreCall(op: "shell.folder_display", inputJson: RustBridge.encode(KnowledgeShellRust.TextReq(text: path)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? "Top level"
    }

    public static func pageSymbol(for row: KnowledgePageRow) -> String {
        pageSymbol(kind: row.kind, hasQuery: row.properties["query"] != nil)
    }

    public static func pageSymbol(kind: KnowledgePageKind, hasQuery: Bool = false) -> String {
        let json = knCoreCall(
            op: "shell.page_symbol",
            inputJson: RustBridge.encode(KnowledgeShellRust.PageSymbolReq(kind: kind.rawValue, has_query: hasQuery))
        )
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? "doc.text"
    }

    public static func homeSummary(
        allPages: [KnowledgePageRow],
        recentPages: [KnowledgePageRow],
        inboxPages: [KnowledgePageRow],
        proposalPages: [KnowledgePageRow],
        network: KnowledgeNetwork? = nil
    ) -> KnowledgeHomeSummary {
        let json = knCoreCall(
            op: "shell.home_summary",
            inputJson: RustBridge.encode(KnowledgeShellRust.HomeSummaryReq(
                all_pages: allPages,
                recent_pages: recentPages,
                inbox_pages: inboxPages,
                proposal_pages: proposalPages,
                network: network
            ))
        )
        guard let resp = RustBridge.decode(KnowledgeShellRust.HomeSummaryResp.self, from: json) else {
            return KnowledgeHomeSummary(
                pagesToReview: [],
                inboxCaptures: inboxPages,
                agentProposals: proposalPages,
                latestPage: nil,
                otherRecentPages: recentPages,
                kindCounts: [.document: 0, .sheet: 0, .deck: 0, .design: 0],
                topTags: [],
                unresolvedCount: 0,
                orphanCount: 0
            )
        }
        var kindCounts: [KnowledgePageKind: Int] = [.document: 0, .sheet: 0, .deck: 0, .design: 0]
        for (k, v) in resp.kind_counts {
            if let kind = KnowledgePageKind(rawValue: k) {
                kindCounts[kind] = v
            }
        }
        return KnowledgeHomeSummary(
            pagesToReview: resp.pages_to_review,
            inboxCaptures: resp.inbox_captures,
            agentProposals: resp.agent_proposals,
            latestPage: resp.latest_page,
            otherRecentPages: resp.other_recent_pages,
            kindCounts: kindCounts,
            topTags: resp.top_tags.map { (tag: $0.tag, count: $0.count) },
            unresolvedCount: resp.unresolved_count,
            orphanCount: resp.orphan_count
        )
    }

    /// The names new sheets, decks and designs get ("Untitled sheet", "Untitled deck 2"),
    /// which `isUntitled` doesn't cover because it's about documents.
    static func isDefaultKindTitle(_ title: String) -> Bool {
        let json = knCoreCall(op: "shell.is_default_kind_title", inputJson: RustBridge.encode(KnowledgeShellRust.TextReq(text: title)))
        return RustBridge.decode(KnowledgeShellRust.BoolResp.self, from: json)?.value ?? false
    }

    /// Whether "Pick up where you left off" may offer this page. A page with nothing past its
    /// title is usually one just created or created by mistake, not work in progress. A new page's
    /// body is often just its title as a heading, which the word count includes, so a document
    /// needs prose (a summary) or more words than its title. Sheets, decks and designs carry no
    /// word count, so a named one counts; an untitled empty one doesn't.
    public static func isResumable(_ row: KnowledgePageRow) -> Bool {
        let json = knCoreCall(op: "shell.is_resumable", inputJson: RustBridge.encode(KnowledgeShellRust.RowReq(row: row)))
        return RustBridge.decode(KnowledgeShellRust.BoolResp.self, from: json)?.value ?? false
    }

    /// Splits recently edited pages, newest first, into Today, Yesterday and Earlier
    /// (in the given calendar), dropping empty groups. Rows keep their order.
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
        let json = knCoreCall(
            op: "shell.recent_day_groups",
            inputJson: RustBridge.encode(KnowledgeShellRust.RecentDayGroupsReq(rows: rows, buckets: buckets))
        )
        let decoded = RustBridge.decode([KnowledgeShellRust.RecentGroupResp].self, from: json) ?? []
        return decoded.compactMap { g in
            KnowledgeRecentGroup.Day(rawValue: g.day).map { KnowledgeRecentGroup(day: $0, rows: g.rows) }
        }
    }

    public static func unresolvedTargets(in network: KnowledgeNetwork) -> [KnowledgeUnresolvedTarget] {
        let json = knCoreCall(
            op: "shell.unresolved_targets",
            inputJson: RustBridge.encode(KnowledgeShellRust.NetworkReq(network: network))
        )
        let decoded = RustBridge.decode([KnowledgeShellRust.UnresolvedTargetResp].self, from: json) ?? []
        return decoded.map { t in
            KnowledgeUnresolvedTarget(
                name: t.name,
                sources: t.sources.map { KnowledgeUnresolvedSource(id: $0.id, title: $0.title) }
            )
        }
    }

    // MARK: Start & Capture Helpers (web/lib/start.ts & capture.tsx)

    public static func isDeckBrief(_ s: String) -> Bool {
        let json = knCoreCall(op: "shell.is_deck_brief", inputJson: RustBridge.encode(KnowledgeShellRust.TextReq(text: s)))
        return RustBridge.decode(KnowledgeShellRust.BoolResp.self, from: json)?.value ?? false
    }

    public static func isDesignBrief(_ s: String) -> Bool {
        let json = knCoreCall(op: "shell.is_design_brief", inputJson: RustBridge.encode(KnowledgeShellRust.TextReq(text: s)))
        return RustBridge.decode(KnowledgeShellRust.BoolResp.self, from: json)?.value ?? false
    }

    public static func designBriefTitle(_ s: String) -> String {
        let json = knCoreCall(op: "shell.design_brief_title", inputJson: RustBridge.encode(KnowledgeShellRust.TextReq(text: s)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? ""
    }

    public static func splitOutline(_ outline: String, title: String) -> (title: String, slides: String) {
        let json = knCoreCall(
            op: "shell.split_outline",
            inputJson: RustBridge.encode(KnowledgeShellRust.SplitOutlineReq(outline: outline, title: title))
        )
        guard let resp = RustBridge.decode(KnowledgeShellRust.SplitOutlineResp.self, from: json) else {
            return (title: "", slides: "")
        }
        return (title: resp.title, slides: resp.slides)
    }

    public static func namedTemplates(from templates: [String: String]) -> [String] {
        let json = knCoreCall(
            op: "shell.named_templates",
            inputJson: RustBridge.encode(KnowledgeShellRust.TemplatesReq(templates: templates))
        )
        return RustBridge.decode(KnowledgeShellRust.StringsResp.self, from: json)?.values ?? []
    }

    public static func captureInput(from rawText: String) -> KnowledgePageInput? {
        let json = knCoreCall(op: "shell.capture_input", inputJson: RustBridge.encode(KnowledgeShellRust.TextReq(text: rawText)))
        return RustBridge.decode(KnowledgeShellRust.PageInputResp.self, from: json)?.toModel()
    }

    // MARK: Page Editor Seam (LAZYAGENTS-288)

    /// Chooses the hosted or native view for a `KnowledgePage`:
    /// - `.deck` -> `/apps/slides/<canvasId>`
    /// - `.design` -> `/apps/designs/<canvasId>`
    /// - standalone PDF embed page -> native `PDFViewerView`
    /// - legacy Doc with `canvasId` and empty markdown body -> `/apps/docs/<canvasId>`
    /// - all other Knowledge pages -> `/knowledge/<id>?embed=1`
    public static func editorTarget(
        for page: KnowledgePage,
        query: [String: String] = [:]
    ) -> KnowledgePageContentTarget {
        let json = knCoreCall(
            op: "shell.editor_target",
            inputJson: RustBridge.encode(KnowledgeShellRust.EditorTargetReq(
                id: page.id,
                title: page.title,
                kind: page.kind.rawValue,
                canvas_id: page.canvasId,
                sheet_workbook_id: page.sheetWorkbookId,
                body_md: page.bodyMd,
                embeds: page.embeds,
                query: query
            ))
        )
        return RustBridge.decode(KnowledgeShellRust.EditorTargetResp.self, from: json)?.toModel()
            ?? .hostedPage(hostedPath: "/knowledge/\(page.id)?embed=1")
    }

    // MARK: Obsidian Vault Import Helpers

    public static func normalizeImportFolder(_ raw: String) -> String {
        let json = knCoreCall(op: "shell.normalize_import_folder", inputJson: RustBridge.encode(KnowledgeShellRust.TextReq(text: raw)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? ""
    }

    public static func importStep(for job: KnowledgeImportJob?) -> KnowledgeImportStep {
        let json = knCoreCall(op: "shell.import_step", inputJson: RustBridge.encode(KnowledgeShellRust.OptStateReq(state: job?.state)))
        let raw = RustBridge.decode(KnowledgeShellRust.IntResp.self, from: json)?.value ?? 0
        return KnowledgeImportStep(rawValue: raw) ?? .upload
    }

    public static func isImportPolling(_ job: KnowledgeImportJob?) -> Bool {
        let json = knCoreCall(op: "shell.is_import_polling", inputJson: RustBridge.encode(KnowledgeShellRust.OptStateReq(state: job?.state)))
        return RustBridge.decode(KnowledgeShellRust.BoolResp.self, from: json)?.value ?? false
    }

    public static func classifyImportEntry(_ entry: KnowledgeVaultEntry) -> KnowledgeImportEntryClassification {
        let json = knCoreCall(
            op: "shell.classify_import_entry",
            inputJson: RustBridge.encode(KnowledgeShellRust.ImportEntryReq(entry: entry))
        )
        guard let resp = RustBridge.decode(KnowledgeShellRust.ImportEntryClassResp.self, from: json) else {
            return KnowledgeImportEntryClassification(filter: .all, note: "", symbol: "checkmark.circle", tone: .done)
        }
        return KnowledgeImportEntryClassification(
            filter: KnowledgeImportFilter(rawValue: resp.filter) ?? .all,
            note: resp.note,
            symbol: resp.symbol,
            tone: Tone(rawValue: resp.tone) ?? .neutral
        )
    }

    public static func importFilterCounts(plan: KnowledgeVaultPlan?) -> [KnowledgeImportFilter: Int] {
        let json = knCoreCall(
            op: "shell.import_filter_counts",
            inputJson: RustBridge.encode(KnowledgeShellRust.OptPlanReq(plan: plan))
        )
        let raw = RustBridge.decode([String: Int].self, from: json) ?? [:]
        var out: [KnowledgeImportFilter: Int] = [:]
        for f in KnowledgeImportFilter.allCases {
            out[f] = raw[f.rawValue] ?? 0
        }
        return out
    }

    public static func filteredImportEntries(
        plan: KnowledgeVaultPlan?,
        filter: KnowledgeImportFilter
    ) -> [KnowledgeVaultEntry] {
        let json = knCoreCall(
            op: "shell.filtered_import_entries",
            inputJson: RustBridge.encode(KnowledgeShellRust.FilteredImportEntriesReq(plan: plan, filter: filter.rawValue))
        )
        return RustBridge.decode([KnowledgeVaultEntry].self, from: json) ?? []
    }

    public static func importReportSummary(job: KnowledgeImportJob) -> KnowledgeImportReportSummary {
        let json = knCoreCall(
            op: "shell.import_report_summary",
            inputJson: RustBridge.encode(KnowledgeShellRust.ImportJobReq(job: job))
        )
        guard let resp = RustBridge.decode(KnowledgeShellRust.ImportReportSummaryResp.self, from: json) else {
            return KnowledgeImportReportSummary(createdOrUpdated: 0, unchanged: 0, conflicts: 0, skippedOrFailed: 0, failures: [])
        }
        return KnowledgeImportReportSummary(
            createdOrUpdated: resp.created_or_updated,
            unchanged: resp.unchanged,
            conflicts: resp.conflicts,
            skippedOrFailed: resp.skipped_or_failed,
            failures: resp.failures
        )
    }

    public static func formatByteCount(_ bytes: Int64) -> String {
        let json = knCoreCall(op: "shell.format_byte_count", inputJson: RustBridge.encode(KnowledgeShellRust.BytesReq(bytes: bytes)))
        return RustBridge.decode(KnowledgeShellRust.StringResp.self, from: json)?.value ?? "1 MB"
    }
}
