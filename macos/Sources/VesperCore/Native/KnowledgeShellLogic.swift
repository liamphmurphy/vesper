import Foundation
import VesperClient

// MARK: - Explorer Mode, Destinations & Tree Models

public typealias KnowledgeDestination = KnDestination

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

extension KnExplorerDecor {
    public init(titlePrefixes: [String: String] = [:], sharedFolders: Set<String> = []) {
        self.init(titlePrefixes: titlePrefixes, sharedFolders: Array(sharedFolders))
    }
}

// MARK: - Drag-to-Move & Multi-Select Models

public typealias KnowledgeDragItem = KnDragItem

extension KnDragItem {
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
}

// MARK: - Search Filter & Query Builder

extension KnSearchFilter {
    public func buildQuery() -> KnowledgePageQuery {
        let q = knShellSearchBuildQuery(filter: self)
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
        if requiresPostQuery() {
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

extension KnUnresolvedSource: Identifiable {}

extension KnUnresolvedTarget: Identifiable {
    public var id: String { name.lowercased() }
}

extension KnImportFilter {
    public var label: String { knShellImportFilterLabel(filter: self) }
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

    static func fromTree(_ root: KnowledgeTreeFolder) -> [KnTreeFolderNode] {
        var out: [KnTreeFolderNode] = []
        func walk(_ folder: KnowledgeTreeFolder, parent: UInt32?) {
            let idx = UInt32(out.count)
            out.append(KnTreeFolderNode(
                name: folder.name,
                path: folder.path,
                parentIndex: parent,
                pages: folder.pages.map(fromPageRow),
                attachments: folder.attachments,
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
                attachments: n.attachments,
                count: Int(n.count),
                wordCount: Int(n.wordCount)
            )
        }
        return build(0)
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
}

// MARK: - Knowledge Shell Domain Logic (Foundation-only for iOS-over-Tailscale portability)

public enum KnowledgeShellLogic: Sendable {
    // MARK: Routing

    public static func destination(for match: NativeRouteMatch) -> KnowledgeDestination {
        knShellDestination(screen: match.screen.rawValue, path: match.path, params: match.params, query: match.query)
    }

    // MARK: Tree Building & Flattening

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
            attachments: attachments,
            prioritizeInbox: prioritizeInbox,
            includeEmptyAttachmentsFolder: includeEmptyAttachmentsFolder
        ))
    }

    // MARK: Explorer Row Decor

    public static func filterRows(_ rows: [KnowledgePageRow], matching text: String) -> [KnowledgePageRow] {
        knShellFilterRows(rows: rows.map(KnShellAdapters.fromPageRow), text: text)
            .map(KnShellAdapters.toPageRow)
    }

    public static func findFolder(at path: String, in root: KnowledgeTreeFolder) -> KnowledgeTreeFolder? {
        knShellFindFolder(path: path, rootNodes: KnShellAdapters.fromTree(root))
            .map(KnShellAdapters.toTree)
    }

    // MARK: Paths, Slugs, Rename, Duplicate & Drag-to-Move

    public static func folderPaths(in root: KnowledgeTreeFolder) -> [String] {
        knShellFolderPaths(rootNodes: KnShellAdapters.fromTree(root))
    }

    // MARK: Property & Tag Parsing

    public static func tags(of properties: [String: JSONValue]) -> [String] {
        knShellTagsOf(propertiesJson: KnShellAdapters.encodeProps(properties))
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

    public static func isoDay(_ date: Date, calendar: Calendar = .current) -> String {
        knShellIsoDay(
            year: Int32(calendar.component(.year, from: date)),
            month: Int32(calendar.component(.month, from: date)),
            day: Int32(calendar.component(.day, from: date))
        )
    }

    public static func displayTitle(for row: KnowledgePageRow) -> String {
        knShellDisplayTitle(row: KnShellAdapters.fromPageRow(row))
    }

    public static func pageSymbol(for row: KnowledgePageRow) -> String {
        pageSymbol(kind: row.kind, hasQuery: row.properties["query"] != nil)
    }

    public static func pageSymbol(kind: KnowledgePageKind, hasQuery: Bool = false) -> String {
        knShellPageSymbol(kind: kind, hasQuery: hasQuery)
    }
}
