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

public struct CommandPaletteTextPart: Sendable, Equatable {
    public var text: String
    public var match: Bool

    public init(text: String, match: Bool) {
        self.text = text
        self.match = match
    }
}

public struct CommandPaletteLink: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var title: String
    public var meta: String?
    public var href: String
    public var kind: String
    public var status: String?

    public init(id: String, title: String, meta: String? = nil, href: String, kind: String, status: String? = nil) {
        self.id = id
        self.title = title
        self.meta = meta
        self.href = href
        self.kind = kind
        self.status = status
    }

    fileprivate var rust: ShWsCpLink {
        ShWsCpLink(id: id, title: title, meta: meta, href: href, kind: kind, status: status)
    }

    fileprivate init(_ raw: ShWsCpLink) {
        self.id = raw.id
        self.title = raw.title
        self.meta = raw.meta
        self.href = raw.href
        self.kind = raw.kind
        self.status = raw.status
    }
}

public struct CommandPaletteMessageMatch: Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var href: String
    public var snippet: String
    public var author: String
    public var at: String?

    public init(id: String, href: String, snippet: String, author: String, at: String? = nil) {
        self.id = id
        self.href = href
        self.snippet = snippet
        self.author = author
        self.at = at
    }
}

public struct CommandPaletteChatMatch: Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var title: String
    public var href: String
    public var persona: String?
    public var at: String?
    public var score: Double
    public var titled: Bool
    public var messages: [CommandPaletteMessageMatch]

    public init(
        id: String,
        title: String,
        href: String,
        persona: String? = nil,
        at: String? = nil,
        score: Double,
        titled: Bool,
        messages: [CommandPaletteMessageMatch] = []
    ) {
        self.id = id
        self.title = title
        self.href = href
        self.persona = persona
        self.at = at
        self.score = score
        self.titled = titled
        self.messages = messages
    }
}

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

public enum CommandPalettePageContext: Sendable, Equatable, Hashable {
    case artifact(id: String)
    case knowledge(id: String)
    case wiki(path: String)
    case customApp(slug: String)
}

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

public struct CommandPaletteFacet: Sendable, Equatable, Hashable, Identifiable {
    public var id: String { value }
    public var value: String
    public var count: Int

    public init(value: String, count: Int) {
        self.value = value
        self.count = count
    }
}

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
public struct CommandPaletteRect: Sendable, Equatable {
    public var x: Double
    public var y: Double
    public var width: Double
    public var height: Double

    public init(x: Double, y: Double, width: Double, height: Double) {
        self.x = x
        self.y = y
        self.width = width
        self.height = height
    }

    public var minX: Double { x }
    public var maxX: Double { x + width }
    public var midX: Double { x + width / 2 }
    public var minY: Double { y }
    public var maxY: Double { y + height }

    fileprivate var rust: ShWsCpRect { ShWsCpRect(x: x, y: y, width: width, height: height) }
    fileprivate init(_ r: ShWsCpRect) { self.x = r.x; self.y = r.y; self.width = r.width; self.height = r.height }
}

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
        CommandPaletteRect(shWsCpPanelFrame(
            preferredWidth: preferredWidth,
            preferredHeight: preferredHeight,
            window: window?.rust,
            visibleScreen: visibleScreen.rust
        ))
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
        switch shWsCpPageContext(rawPath: rawPath) {
        case .artifact(let id): return .artifact(id: id)
        case .knowledge(let id): return .knowledge(id: id)
        case .wiki(let path): return .wiki(path: path)
        case .customApp(let slug): return .customApp(slug: slug)
        case nil: return nil
        }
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
        shWsCpSnippetParts(snippet: snippet).map { CommandPaletteTextPart(text: $0.text, match: $0.isMatch) }
    }

    public static func matchParts(text: String, query: String) -> [CommandPaletteTextPart] {
        shWsCpMatchParts(text: text, query: query).map { CommandPaletteTextPart(text: $0.text, match: $0.isMatch) }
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
        )).map(CommandPaletteLink.init)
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
        return shWsCpGroupChats(hits: inputs).map { chat in
            CommandPaletteChatMatch(
                id: chat.id,
                title: chat.title,
                href: chat.href,
                persona: chat.persona,
                at: chat.at,
                score: chat.score,
                titled: chat.titled,
                messages: chat.messages.map {
                    CommandPaletteMessageMatch(id: $0.id, href: $0.href, snippet: $0.snippet, author: $0.author, at: $0.at)
                }
            )
        }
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
        shWsCpFacets(values: values).map { CommandPaletteFacet(value: $0.value, count: Int($0.count)) }
    }

    // MARK: - Recents

    public static func pushRecent(_ list: [CommandPaletteLink], item: CommandPaletteLink, max maxCount: Int = maxRecent) -> [CommandPaletteLink] {
        shWsCpPushRecent(list: list.map(\.rust), item: item.rust, maxCount: Int64(maxCount)).map(CommandPaletteLink.init)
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
