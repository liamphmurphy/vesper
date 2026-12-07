import Foundation
import VesperClient

// MARK: - Searchable Types

/// A searchable item type in the command palette: a filter chip (or More menu entry),
/// an `is:` filter token, and the `/search` kinds it maps to.
public enum CommandPaletteType: String, Codable, Sendable, CaseIterable, Hashable, Identifiable {
    case page
    case chat
    case space
    case people
    case workflow
    case memory
    case canvas
    case course
    case library
    case scheduled
    case artifact
    case app

    public var id: String { rawValue }

    /// Primary filter chips shown in the top bar (cycled with `Tab` / `⇧Tab`).
    public static let chipTypes: [CommandPaletteType] = [.page, .chat, .space, .people, .workflow]

    /// Secondary types shown inside the `More +` popover.
    public static let moreTypes: [CommandPaletteType] = allCases.filter { !chipTypes.contains($0) }

    public var label: String {
        switch self {
        case .page: "Pages"
        case .chat: "Chats"
        case .people: "People"
        case .memory: "Memories"
        case .canvas: "Canvases"
        case .course: "Courses"
        case .space: "Spaces"
        case .workflow: "Workflows"
        case .library: "Library"
        case .scheduled: "Scheduled"
        case .artifact: "Artifacts"
        case .app: "Apps"
        }
    }

    public var singularLabel: String {
        switch self {
        case .page: "Page"
        case .chat: "Chat"
        case .people: "Person"
        case .memory: "Memory"
        case .canvas: "Canvas"
        case .course: "Course"
        case .space: "Space"
        case .workflow: "Workflow"
        case .library: "Library item"
        case .scheduled: "Scheduled task"
        case .artifact: "Artifact"
        case .app: "App"
        }
    }

    /// Plural noun for "+ N more …" and empty-state copy.
    public var noun: String {
        switch self {
        case .page: "pages"
        case .chat: "chats"
        case .people: "people"
        case .memory: "memories"
        case .canvas: "canvases"
        case .course: "courses"
        case .space: "spaces"
        case .workflow: "workflows"
        case .library: "Library items"
        case .scheduled: "scheduled tasks"
        case .artifact: "artifacts"
        case .app: "apps"
        }
    }

    public var token: String { "is:\(rawValue)" }

    /// The `/search` kind strings covered by this type.
    public var searchKinds: [String] {
        switch self {
        case .page: ["page"]
        case .chat: ["chat"]
        case .people: ["persona", "agent"]
        case .memory: ["memory"]
        case .canvas: ["canvas"]
        case .course: ["course"]
        case .space: ["space"]
        case .workflow: ["workflow"]
        case .library: ["library"]
        case .scheduled: ["scheduled"]
        case .artifact: ["artifact"]
        case .app: []
        }
    }

    /// Single `API.SearchType` when one kind covers this type (nil for multi-kind `.people` or local `.app`).
    public var singleSearchType: API.SearchType? {
        guard searchKinds.count == 1, let first = searchKinds.first else { return nil }
        return API.SearchType(rawValue: first)
    }

    public var sfSymbol: String {
        switch self {
        case .page: "doc.text"
        case .chat: "bubble.left"
        case .people: "person.2"
        case .memory: "bookmark"
        case .canvas: "pencil.and.outline"
        case .course: "graduationcap"
        case .space: "folder"
        case .workflow: "point.3.connected.trianglepath.dotted"
        case .library: "books.vertical"
        case .scheduled: "clock"
        case .artifact: "doc.richtext"
        case .app: "square.grid.2x2"
        }
    }
}

// MARK: - Filter, Query & Link Models

public struct CommandPaletteFilters: Sendable, Equatable {
    public var text: String
    public var types: [CommandPaletteType]
    public var status: String?
    public var tokens: [String]

    public init(text: String = "", types: [CommandPaletteType] = [], status: String? = nil, tokens: [String] = []) {
        self.text = text
        self.types = types
        self.status = status
        self.tokens = tokens
    }
}

public typealias CommandPaletteTextPart = ShWsCpTextPart
public typealias CommandPaletteLink = ShWsCpLink
public typealias CommandPaletteMessageMatch = ShWsCpMessageMatch
public typealias CommandPaletteChatMatch = ShWsCpChatMatch

public enum CommandPaletteScopeTarget: Sendable, Equatable, Hashable {
    case knowledge
    case type(CommandPaletteType, label: String)

    public var label: String {
        switch self {
        case .knowledge: "Knowledge"
        case .type(_, let label): label
        }
    }
}

public typealias CommandPalettePageContext = ShWsCpPageContext

public enum CommandPaletteShortcut: Sendable, Equatable {
    case commandPalette
    case quickSwitcher
    case scopedCommandPalette
    case focusSearch
}

public enum CommandPaletteShortcutAction: Sendable, Equatable {
    case commandPalette(CommandPaletteScope)
    case knowledgeQuickSwitcher
}

public typealias CommandPaletteFacet = ShWsCpFacet

public struct CommandPaletteRankedGroup<Item> {
    public var type: CommandPaletteType
    public var items: [Item]
    public var total: Int
    public var more: Int

    public init(type: CommandPaletteType, items: [Item], total: Int, more: Int) {
        self.type = type
        self.items = items
        self.total = total
        self.more = more
    }
}

extension CommandPaletteRankedGroup: Sendable where Item: Sendable {}

// MARK: - Panel Layout Geometry

/// Pure screen-space geometry for the floating Command Palette `NSPanel`.
public typealias CommandPaletteRect = ShWsCpRect

public enum CommandPaletteLayout {
    public static let defaultWidth: Double = 920
    public static let defaultHeight: Double = 520
    public static let minWidth: Double = 540
    public static let minHeight: Double = 360
    public static let screenMargin: Double = 16
    public static let splitPreviewThreshold: Double = 820

    public static func panelFrame(
        preferredWidth: Double = defaultWidth,
        preferredHeight: Double = defaultHeight,
        window: CommandPaletteRect?,
        visibleScreen: CommandPaletteRect
    ) -> CommandPaletteRect {
        shWsCpPanelFrame(
            preferredWidth: preferredWidth,
            preferredHeight: preferredHeight,
            window: window,
            visibleScreen: visibleScreen
        )
    }
}

// MARK: - Core Logic

/// Backed by Rust core (`shell/workspace/command_palette.rs`).
public enum CommandPaletteLogic {
    public static let maxRecent = 8
    public static let perGroupCap = 3

    public static func parseFilters(_ query: String) -> CommandPaletteFilters {
        let res = shWsCpParseFilters(query: query)
        return CommandPaletteFilters(
            text: res.text,
            types: res.types.compactMap(CommandPaletteType.init(rawValue:)),
            status: res.status,
            tokens: res.tokens
        )
    }

    public static func removeToken(_ query: String, token: String) -> String {
        shWsCpRemoveToken(query: query, token: token)
    }

    public static func stripTypeFilters(from query: String) -> String {
        shWsCpStripTypeFilters(query: query)
    }

    public static func ticketKeyFrom(_ query: String, project: String? = nil) -> String? {
        shWsCpTicketKeyFrom(query: query, project: project)
    }

    public static func parseKnowledgeQuery(_ raw: String) -> (text: String, tag: String) {
        let q = shWsCpParseKnowledgeQuery(raw: raw)
        return (q.text, q.tag)
    }

    public static func knowledgeFolder(_ path: String) -> String {
        shWsCpKnowledgeFolder(path: path)
    }

    public static func stepChip(_ current: CommandPaletteType?, back: Bool = false) -> CommandPaletteType? {
        shWsCpStepChip(current: current?.rawValue, back: back).flatMap(CommandPaletteType.init(rawValue:))
    }

    public static func stepKnowledgeKind(_ current: KnowledgePageKind?, back: Bool = false) -> KnowledgePageKind? {
        shWsCpStepKnowledgeKind(current: current?.rawValue, back: back).flatMap(KnowledgePageKind.init(rawValue:))
    }

    // MARK: - Scope & Page Context

    public static func isKnowledgeRoute(_ route: String) -> Bool {
        shWsCpIsKnowledgeRoute(route: route)
    }

    public static func resolveShortcut(_ shortcut: CommandPaletteShortcut, route: String?) -> CommandPaletteShortcutAction {
        let rawKey: String = switch shortcut {
        case .commandPalette: "commandPalette"
        case .quickSwitcher: "quickSwitcher"
        case .scopedCommandPalette: "scopedCommandPalette"
        case .focusSearch: "focusSearch"
        }
        switch shWsCpResolveShortcut(shortcut: rawKey, route: route) {
        case .knowledgeQuickSwitcher:
            return .knowledgeQuickSwitcher
        case .commandPalette(let scope):
            return .commandPalette(CommandPaletteScope(rawValue: scope) ?? .all)
        }
    }

    public static func pageScope(path rawPath: String, search: String? = nil) -> CommandPaletteScopeTarget? {
        switch shWsCpPageScope(rawPath: rawPath, search: search) {
        case .knowledge:
            return .knowledge
        case .typeTarget(let targetType, let label):
            guard let t = CommandPaletteType(rawValue: targetType) else { return nil }
            return .type(t, label: label)
        case nil:
            return nil
        }
    }

    public static func resolveScope(request: CommandPaletteRequest) -> CommandPaletteScopeTarget? {
        switch request.scope {
        case .knowledge:
            return .knowledge
        case .type:
            if let raw = request.scopeType, let type = CommandPaletteType(rawValue: raw) {
                return .type(type, label: request.scopeLabel ?? type.label)
            }
            return nil
        case .page:
            return pageScope(path: request.path ?? "/", search: request.search)
        case .all, .none:
            return nil
        }
    }

    public static func pageContext(path rawPath: String) -> CommandPalettePageContext? {
        shWsCpPageContext(rawPath: rawPath)
    }

    public static func projectOfKey(_ key: String) -> String {
        shWsCpProjectOfKey(key: key)
    }

    public static func projectFromRoute(path: String, search: String? = nil) -> String? {
        shWsCpProjectFromRoute(path: path, search: search)
    }

    public static func attachQuery(project: String?, kind: String, idOrKey: String, title: String?) -> String {
        shWsCpAttachQuery(project: project, kind: kind, idOrKey: idOrKey, title: title)
    }

    public static func knowledgePageHref(id: String) -> String {
        "/knowledge/\(id)"
    }

    // MARK: - Text Matching & Excerpts

    public static func snippetParts(_ snippet: String) -> [CommandPaletteTextPart] {
        shWsCpSnippetParts(snippet: snippet)
    }

    public static func matchParts(text: String, query: String) -> [CommandPaletteTextPart] {
        shWsCpMatchParts(text: text, query: query)
    }

    public static func foundInBody(snippet: String, title: String) -> Bool {
        shWsCpFoundInBody(snippet: snippet, title: title)
    }

    public static func plainExcerpt(_ md: String, max maxLength: Int) -> String {
        shWsCpPlainExcerpt(md: md, maxLength: Int64(maxLength))
    }

    public static func matchesWords(_ text: String, query: String) -> Bool {
        shWsCpMatchesWords(text: text, query: query)
    }

    public static func startsWords(_ text: String, query: String) -> Bool {
        shWsCpStartsWords(text: text, query: query)
    }

    public static func personaMatches<P>(_ personas: [P], name: (P) -> String, query: String) -> [P] {
        let indices = shWsCpRankPersonaIndices(names: personas.map(name), query: query)
        return indices.compactMap { idx in
            let i = Int(idx)
            return personas.indices.contains(i) ? personas[i] : nil
        }
    }

    public static func appMatches<A>(_ apps: [A], searchable: (A) -> String, query: String) -> [A] {
        let indices = shWsCpFilterAppIndices(searchables: apps.map(searchable), query: query)
        return indices.compactMap { idx in
            let i = Int(idx)
            return apps.indices.contains(i) ? apps[i] : nil
        }
    }

    // MARK: - Search Hit Mapping & Ranking

    public static func typeOf(_ target: API.LinkTarget) -> CommandPaletteType {
        let raw = shWsCpTypeOf(kind: target.kind.rawValue, artifactType: target.artifactType?.rawValue)
        return CommandPaletteType(rawValue: raw) ?? .artifact
    }

    public static func typeCounts(_ counts: [String: Int]?) -> [CommandPaletteType: Int] {
        guard let counts else { return [:] }
        let res = shWsCpTypeCounts(counts: counts.mapValues(Int64.init))
        var out: [CommandPaletteType: Int] = [:]
        for (k, v) in res {
            if let t = CommandPaletteType(rawValue: k) {
                out[t] = Int(v)
            }
        }
        return out
    }

    public static func linkFromTarget(_ target: API.LinkTarget) -> CommandPaletteLink? {
        shWsCpLinkFromTarget(target: ShWsCpLinkTargetInput(
            id: target.id,
            kind: target.kind.rawValue,
            artifactType: target.artifactType?.rawValue,
            title: target.title,
            path: target.path,
            displayId: target.displayId,
            href: target.href,
            status: target.status
        ))
    }

    public static func groupChats(_ hits: [API.SearchHit]) -> [CommandPaletteChatMatch] {
        let inputs = hits.map { hit in
            ShWsCpSearchHitInput(
                targetId: hit.target.id,
                targetKind: hit.target.kind.rawValue,
                targetTitle: hit.target.title,
                targetHref: hit.target.href,
                targetAnchor: hit.target.anchor,
                score: hit.score,
                snippet: hit.snippet,
                detail: hit.detail,
                updatedAt: hit.updatedAt
            )
        }
        return shWsCpGroupChats(hits: inputs)
    }

    public static func rankGroups<Item>(
        _ groups: [(type: CommandPaletteType, items: [Item])],
        score: (Item) -> Double,
        cap: Int = perGroupCap,
        counts: [CommandPaletteType: Int] = [:]
    ) -> [CommandPaletteRankedGroup<Item>] {
        let nonEmpty: [(index: Int, best: Double)] = groups.enumerated().compactMap { index, group in
            guard !group.items.isEmpty else { return nil }
            let best = group.items.map(score).max() ?? 0
            return (index, best)
        }
        let ordered = shWsCpRankGroupOrder(groups: nonEmpty.map {
            ShWsCpGroupScoreInput(index: Int64($0.index), bestScore: $0.best)
        })
        return ordered.compactMap { idx in
            let i = Int(idx)
            guard groups.indices.contains(i) else { return nil }
            let group = groups[i]
            let total = max(counts[group.type] ?? 0, group.items.count)
            let slice = Array(group.items.prefix(cap))
            return CommandPaletteRankedGroup(
                type: group.type,
                items: slice,
                total: total,
                more: max(0, total - slice.count)
            )
        }
    }

    public static func facets(_ values: [String?]) -> [CommandPaletteFacet] {
        shWsCpFacets(values: values)
    }

    // MARK: - Recents

    public static func pushRecent(_ list: [CommandPaletteLink], item: CommandPaletteLink, max maxCount: Int = maxRecent) -> [CommandPaletteLink] {
        shWsCpPushRecent(list: list, item: item, maxCount: Int64(maxCount))
    }

    public static func parseRecent(data: Data?) -> [CommandPaletteLink] {
        guard let data, let decoded = try? JSONDecoder().decode([CommandPaletteLink].self, from: data) else {
            return []
        }
        return Array(decoded.filter { $0.href.hasPrefix("/") && !$0.title.isEmpty }.prefix(maxRecent))
    }

    // MARK: - Contrast Helper

    public static func prefersLightText(onAccentHex hex: String) -> Bool {
        shWsCpPrefersLightText(hex: hex)
    }
}

extension ShWsCpTextPart {
    public var match: Bool { isMatch }

    public init(text: String, match: Bool) {
        self.init(text: text, isMatch: match)
    }
}

extension ShWsCpLink: Identifiable, Codable {
    private enum CodingKeys: String, CodingKey {
        case id, title, meta, href, kind, status
    }

    public init(id: String, title: String, meta: String? = nil, href: String, kind: String) {
        self.init(id: id, title: title, meta: meta, href: href, kind: kind, status: nil)
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            id: try c.decode(String.self, forKey: .id),
            title: try c.decode(String.self, forKey: .title),
            meta: try c.decodeIfPresent(String.self, forKey: .meta),
            href: try c.decode(String.self, forKey: .href),
            kind: try c.decode(String.self, forKey: .kind),
            status: try c.decodeIfPresent(String.self, forKey: .status)
        )
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(id, forKey: .id)
        try c.encode(title, forKey: .title)
        try c.encodeIfPresent(meta, forKey: .meta)
        try c.encode(href, forKey: .href)
        try c.encode(kind, forKey: .kind)
        try c.encodeIfPresent(status, forKey: .status)
    }
}

extension ShWsCpMessageMatch: Identifiable {
    public init(id: String, href: String, snippet: String, author: String) {
        self.init(id: id, href: href, snippet: snippet, author: author, at: nil)
    }
}

extension ShWsCpChatMatch: Identifiable {
    public init(
        id: String,
        title: String,
        href: String,
        persona: String? = nil,
        at: String? = nil,
        score: Double,
        titled: Bool
    ) {
        self.init(id: id, title: title, href: href, persona: persona, at: at, score: score, titled: titled, messages: [])
    }
}

extension ShWsCpFacet: Identifiable {
    public var id: String { value }

    public init(value: String, count: Int) {
        self.init(value: value, count: Int64(count))
    }
}

extension ShWsCpRect {
    public var minX: Double { x }
    public var maxX: Double { x + width }
    public var midX: Double { x + width / 2 }
    public var minY: Double { y }
    public var maxY: Double { y + height }
}
