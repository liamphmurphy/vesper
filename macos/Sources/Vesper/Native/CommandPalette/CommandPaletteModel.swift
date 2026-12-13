import AppKit
import Foundation
import Observation
import VesperCore

// MARK: - Row, Section & Preview Models

enum PaletteRowTone: Equatable {
    case neutral
    case human
    case run
    case accent
    case purple
}

struct PaletteAttachRef: Equatable {
    var kind: String
    var idOrKey: String
    var label: String
    var project: String?
}

struct PaletteCommandPreview: Equatable {
    var category: String
    var title: String
    var description: String
    var shortcut: String?
    var contextLabel: String?
    var contextValue: String?
}

enum PalettePreview: Equatable {
    case inbox(API.InboxItem)
    case page(id: String, path: String, title: String, isKnowledge: Bool, row: KnowledgePageRow?)
    case chat(CommandPaletteChatMatch)
    case message(chat: CommandPaletteChatMatch, message: CommandPaletteMessageMatch)
    case command(PaletteCommandPreview)
    case item(label: String, title: String, detail: String?, updatedAt: String?)
}

struct PalettePreviewAction: Identifiable {
    let id: String
    let label: String
    let keys: String
    var tone: Tone = .secondary
    let run: () -> Void

    enum Tone {
        case primary
        case approve
        case danger
        case secondary
    }
}

struct PaletteRow: Identifiable {
    let id: String
    var title: String
    var subtitle: String?
    var subtitleSnippet: [CommandPaletteTextPart]?
    var meta: String?
    var metaTone: String?
    var shortcut: String?
    var sfSymbol: String
    var tone: PaletteRowTone = .neutral
    var href: String?
    var recent: CommandPaletteLink?
    var score: Double = 0
    var highlightTitle: Bool = false
    var type: CommandPaletteType?
    var preview: PalettePreview?
    var attach: PaletteAttachRef?
    var chat: CommandPaletteChatMatch?
    var message: CommandPaletteMessageMatch?
    var moreOf: CommandPaletteType?
    var facet: String?
    var customAppSlug: String?
    /// Precomputed title highlight (local fuzzy matches mark the exact characters nucleo
    /// matched); when nil the view falls back to word matching on `highlightTitle`.
    var titleMatchParts: [CommandPaletteTextPart]?
    var isChildMessage: Bool { message != nil }
    var perform: (() -> Void)?
}

struct PaletteSection: Identifiable {
    let id: String
    var label: String?
    var count: Int?
    var tone: PaletteRowTone = .neutral
    var rows: [PaletteRow]
}

/// A target the palette can match locally by title, index-aligned with the `PlMatcher`
/// candidates. `type` is nil for recents that aren't a chat, page or space.
struct PaletteLocalItem: Equatable {
    var type: CommandPaletteType?
    var id: String
    var title: String
    var subtitle: String?
    var href: String?
    var updatedAt: String?
    var path: String? = nil
    var kindLabel: String? = nil

    var candidate: PlCandidate {
        PlCandidate(
            id: id,
            kind: type?.rawValue ?? "recent",
            title: title,
            subtitle: subtitle,
            href: href,
            updatedAt: updatedAt
        )
    }

    /// A recent visit, typed when its href is a chat, Knowledge page or space so it shares
    /// that target's row id (and dedupes against it).
    static func fromRecent(_ link: CommandPaletteLink) -> PaletteLocalItem {
        let route = link.href.split(separator: "?", maxSplits: 1).first.map(String.init) ?? link.href
        let parts = route.split(separator: "/").map(String.init)
        if parts.count >= 2 {
            let id = parts[1]
            switch parts[0] {
            case "chat":
                return PaletteLocalItem(type: .chat, id: id, title: link.title, subtitle: nil, href: "/chat/\(id)", updatedAt: nil, kindLabel: link.kind)
            case "knowledge":
                return PaletteLocalItem(type: .page, id: id, title: link.title, subtitle: nil, href: link.href, updatedAt: nil, path: link.title, kindLabel: link.kind)
            case "spaces" where id != "new":
                return PaletteLocalItem(type: .space, id: id, title: link.title, subtitle: "space", href: "/spaces/\(id)", updatedAt: nil, kindLabel: link.kind)
            default:
                break
            }
        }
        return PaletteLocalItem(type: nil, id: link.id, title: link.title, subtitle: link.meta, href: link.href, updatedAt: nil, kindLabel: link.kind)
    }
}

// MARK: - Model

/// View model for the native SwiftUI Command Palette (`⌘K` / `⇧⌘K`).
@MainActor
@Observable
final class CommandPaletteModel {
    enum Mode: Equatable {
        case root
        case commands
        case projects
    }

    // Callbacks wired by CommandPaletteController
    @ObservationIgnored var onClose: ((_ restoreFocus: Bool) -> Void)?
    @ObservationIgnored var onNavigate: ((_ path: String, _ newTab: Bool) -> Void)?
    @ObservationIgnored var onOpenSettings: ((_ destination: SettingsDestination?) -> Void)?
    @ObservationIgnored var onShowShortcuts: (() -> Void)?
    @ObservationIgnored var onNewWindow: (() -> Void)?
    @ObservationIgnored var onOpenCustomAppWindow: ((_ slug: String) -> Void)?
    @ObservationIgnored var onToggleSidebar: (() -> Void)?
    @ObservationIgnored var onToggleInspector: (() -> Void)?
    @ObservationIgnored var onToast: ((_ title: String, _ tone: ToastTone) -> Void)?
    @ObservationIgnored var storeProvider: (() -> QueryStore?)?
    @ObservationIgnored var clientProvider: (() -> APIClient?)?

    // Theme & focus trigger
    var theme: ThemeTokens = ThemeTokens(mode: .dark)
    var focusTick: Int = 0

    // Interactive state
    var query: String = "" {
        didSet {
            guard query != oldValue else { return }
            handleQueryEdited()
        }
    }
    var mode: Mode = .root
    var scope: CommandPaletteScopeTarget?
    var chip: CommandPaletteType?
    var facet: String?
    var knowledgeKind: KnowledgePageKind?
    var includeAgent: Bool = false
    var scopeToProject: Bool = false
    var expandedChatId: String?
    var moreMenuOpen: Bool = false
    var activeIndex: Int = 0
    var actionError: String?

    // Route & remembered project context
    var hostPath: String = "/"
    var hostSearch: String = ""
    var routeProject: String?
    var rememberedProject: String?

    // Search & Knowledge results
    var isSearching: Bool = false
    var searchError: String?
    /// Keyword-only results (`semantic=false`): the first server answer for a query.
    var allSearchResponse: API.SearchResponse?
    var singleTypeSearchResponse: API.SearchResponse?
    /// Fused keyword + semantic results, fetched after the keyword ones. Hits only it has
    /// show in their own late "Related" section.
    var semanticSearchResponse: API.SearchResponse?
    var isLoadingRelated: Bool = false
    var knowledgePages: [KnowledgePageRow] = []
    var knowledgeError: String?

    /// Local fuzzy title matches for the current query (Rust `PlMatcher`), computed
    /// synchronously on every keystroke so rows show before the server answers.
    var localMatches: [PlMatch] = []

    // Persisted recents
    var recent: [CommandPaletteLink] = []

    /// How long typing settles before a server search. Local matches don't wait.
    static let serverDebounce: Duration = .milliseconds(60)
    static let localMatchLimit: UInt32 = 40
    static let topHitsCap = 6
    static let relatedCap = 6

    // Local matcher state
    @ObservationIgnored private let localMatcher = PlMatcher()
    /// Index-aligned with the matcher's candidates (observed: rows are built from it).
    private var localItems: [PaletteLocalItem] = []
    @ObservationIgnored private var localCandidatesGeneration = 0
    @ObservationIgnored private var isOpen = false

    // Cached sections (see `sections`)
    @ObservationIgnored private var sectionsCache: [PaletteSection] = []
    @ObservationIgnored private var flatRowsCache: [PaletteRow] = []
    @ObservationIgnored private var rowIndexCache: [String: Int] = [:]
    @ObservationIgnored private var sectionsDirty = true
    /// Bumped when an input of `sections` changes; the only thing a cached read observes.
    private var sectionsVersion = 0

    // Internal debouncing & request tracking
    @ObservationIgnored private var searchTask: Task<Void, Never>?
    /// The request key `searchTask` serves ("" when none).
    @ObservationIgnored private var searchTaskKey: String = ""
    /// The query+kind `semanticSearchResponse` answers (observed: Related reads it).
    private var semanticResponseKey: String = ""
    @ObservationIgnored private var lastRequestedQuery: String = ""
    @ObservationIgnored private var lastRequestedKey: String = ""
    /// The query `allSearchResponse` answers. Picking a
    /// type chip only needs that type's results, so the all-types search is
    /// reused while this still matches instead of being sent again.
    @ObservationIgnored private var allResponseKey: String = ""
    @ObservationIgnored private var previewLoadedKeys: Set<String> = []

    private static let recentDefaultsKey = "VesperNativeCommandPaletteRecent"
    private static let rememberedProjectKey = "VesperNativeCommandPaletteProject"
    private static let includeAgentKey = "VesperNativeCommandPaletteIncludeAgent"

    init() {
        self.recent = CommandPaletteLogic.parseRecent(data: UserDefaults.standard.data(forKey: Self.recentDefaultsKey))
        self.rememberedProject = UserDefaults.standard.string(forKey: Self.rememberedProjectKey)
        // On unless the person turned it off: persona-made pages are theirs too,
        // and hiding them by default made ⌘K miss Knowledge written in chats.
        self.includeAgent = UserDefaults.standard.object(forKey: Self.includeAgentKey) as? Bool ?? true
    }

    // MARK: - Lifecycle

    func open(request: CommandPaletteRequest, theme: ThemeTokens) {
        self.theme = theme
        self.hostPath = request.path ?? "/"
        self.hostSearch = request.search ?? ""
        self.routeProject = CommandPaletteLogic.projectFromRoute(path: hostPath, search: hostSearch)
        self.scope = CommandPaletteLogic.resolveScope(request: request)
        if let inc = request.includeAgent {
            self.includeAgent = inc
        }
        self.mode = .root
        self.chip = nil
        self.facet = nil
        self.knowledgeKind = nil
        self.expandedChatId = nil
        self.moreMenuOpen = false
        self.activeIndex = 0
        self.actionError = nil
        self.searchError = nil
        self.knowledgeError = nil
        self.allSearchResponse = nil
        self.singleTypeSearchResponse = nil
        self.semanticSearchResponse = nil
        self.semanticResponseKey = ""
        self.isLoadingRelated = false
        self.scopeToProject = false
        self.previewLoadedKeys.removeAll()
        self.recent = CommandPaletteLogic.parseRecent(data: UserDefaults.standard.data(forKey: Self.recentDefaultsKey))
        self.isOpen = true

        let initialQuery = request.query ?? ""
        if initialQuery.hasPrefix(">") && scope == nil {
            self.mode = .commands
            self.query = String(initialQuery.dropFirst()).trimmingCharacters(in: .whitespaces)
        } else {
            self.query = initialQuery
        }

        prefetchSupportingData()
        reloadLocalCandidates()
        scheduleSearch(immediate: true)
        focusTick &+= 1
    }

    func close(restoreFocus: Bool = true) {
        isOpen = false
        cancelSearch()
        moreMenuOpen = false
        onClose?(restoreFocus)
    }

    func updateTheme(_ next: ThemeTokens) {
        self.theme = next
    }

    // MARK: - Derived State

    var isKnowledgeMode: Bool {
        if case .knowledge = scope { return true }
        return false
    }

    var scopedType: CommandPaletteType? {
        if case .type(let t, _) = scope { return t }
        return nil
    }

    var isCommandsMode: Bool { mode == .commands }
    var isProjectsMode: Bool { mode == .projects }

    var filters: CommandPaletteFilters {
        guard mode == .root && !isKnowledgeMode else { return CommandPaletteFilters(text: query.trimmingCharacters(in: .whitespaces)) }
        return CommandPaletteLogic.parseFilters(query)
    }

    var shownTypes: [CommandPaletteType]? {
        if let scopedType { return [scopedType] }
        let typed = filters.types
        if !typed.isEmpty { return typed }
        if let chip { return [chip] }
        return nil
    }

    var oneType: CommandPaletteType? {
        guard let shownTypes, shownTypes.count == 1 else { return nil }
        return shownTypes[0]
    }

    var searchText: String {
        guard mode == .root && !isKnowledgeMode else { return "" }
        return filters.text
    }

    var highlightQuery: String {
        if isKnowledgeMode {
            return CommandPaletteLogic.parseKnowledgeQuery(query).text
        }
        return mode == .root ? filters.text : query.trimmingCharacters(in: .whitespaces)
    }

    var activeProject: String? {
        if let routeProject, !routeProject.isEmpty { return routeProject }
        if let rememberedProject, !rememberedProject.isEmpty { return rememberedProject }
        return nil
    }

    var scopedProjectFilter: String? {
        scopeToProject ? activeProject : nil
    }

    var chatSpaces: [API.ChatSpace] {
        SpacesLogic.sortSpacesByActivity(store?.entry(API.listChatSpaces()).data?.spaces ?? [])
    }

    var activeSpaceIdFromHost: String? {
        let parts = hostPath.split(separator: "/").map(String.init)
        if parts.count >= 2 && parts[0] == "spaces" && parts[1] != "new" {
            return parts[1]
        }
        if parts.count >= 2 && parts[0] == "chat" {
            return store?.entry(API.getChat(id: parts[1])).data?.space?.id
        }
        return nil
    }

    var activeSpaceName: String? {
        if let sid = activeSpaceIdFromHost, let matched = chatSpaces.first(where: { $0.id == sid }) {
            return matched.name
        }
        return nil
    }

    var personas: [API.Persona] {
        store?.entry(API.listPersonas()).data?.personas ?? []
    }

    var defaultPersona: API.Persona? {
        personas.first(where: \.isDefault) ?? personas.first
    }

    var customApps: [API.CustomAppSummary] {
        store?.entry(API.listCustomApps()).data?.apps ?? []
    }

    var pageContext: CommandPalettePageContext? {
        CommandPaletteLogic.pageContext(path: hostPath)
    }

    var currentKnowledgePage: KnowledgePage? {
        guard case .knowledge(let id) = pageContext else { return nil }
        return store?.entry(KnowledgeAPI.getPage(id: id)).data
    }

    var currentWikiPage: API.Artifact? {
        guard case .wiki(let path) = pageContext else { return nil }
        return store?.entry(API.getWikiPage(path: path)).data
    }

    var currentCustomApp: API.CustomAppDetail? {
        guard case .customApp(let slug) = pageContext else { return nil }
        return store?.entry(API.getCustomApp(slug: slug)).data
    }

    var counts: [CommandPaletteType: Int] {
        var out = CommandPaletteLogic.typeCounts(allSearchResponse?.counts)
        let appCount = matchingApps.count
        if appCount > 0 { out[.app] = appCount }
        return out
    }

    var totalSearchCount: Int {
        counts.values.reduce(0, +)
    }

    var moreTypesWithResults: [CommandPaletteType] {
        CommandPaletteType.moreTypes.filter { (counts[$0] ?? 0) > 0 }
    }

    var moreTypesWithoutResults: [CommandPaletteType] {
        CommandPaletteType.moreTypes.filter { (counts[$0] ?? 0) == 0 }
    }

    var activeMoreType: CommandPaletteType? {
        guard let oneType, CommandPaletteType.moreTypes.contains(oneType) else { return nil }
        return oneType
    }

    var inputPlaceholder: String {
        switch mode {
        case .projects:
            return "Switch to space…"
        case .commands:
            return "Type a command…"
        case .root:
            if isKnowledgeMode { return "Search Knowledge pages, #tags…" }
            if let scopedType { return "Search \(scopedType.noun)…" }
            return "Search everything, or type @ people  > commands"
        }
    }

    // MARK: - Facets

    var activeFacets: [CommandPaletteFacet] {
        if isKnowledgeMode {
            let values = knowledgePages.map { CommandPaletteLogic.knowledgeFolder($0.path) }
            return CommandPaletteLogic.facets(values)
        }
        guard mode == .root, !searchText.isEmpty, let oneType else { return [] }
        let rows = searchRowsByType[oneType] ?? []
        return CommandPaletteLogic.facets(rows.map(\.facet))
    }

    var showFacets: Bool {
        if isKnowledgeMode {
            let parsed = CommandPaletteLogic.parseKnowledgeQuery(query)
            return activeFacets.count > 1 || ((!parsed.text.isEmpty || !parsed.tag.isEmpty) && !activeFacets.isEmpty)
        }
        return mode == .root && !searchText.isEmpty && oneType != nil && !activeFacets.isEmpty
    }

    var facetAnyLabel: String {
        if isKnowledgeMode || oneType == .page { return "Any folder" }
        if oneType == .chat { return "Anyone" }
        return "All"
    }

    // MARK: - Sections & Rows

    /// The palette's rows, cached: rebuilt only after something they're built from changes
    /// (query, filters, results, local matches, recents, store entries…), not on every render
    /// or arrow key. The build runs under `withObservationTracking`, so every input it reads,
    /// the model's own state and `QueryStore` entries alike, is tracked without listing them;
    /// the first change marks the cache dirty and bumps `sectionsVersion`, which is all a
    /// cached read observes, so SwiftUI re-renders and the next read rebuilds.
    var sections: [PaletteSection] {
        _ = sectionsVersion
        if sectionsDirty { rebuildSections() }
        return sectionsCache
    }

    var flatRows: [PaletteRow] {
        _ = sections
        return flatRowsCache
    }

    /// Position of a row in `flatRows`, for the view (avoids a linear search per row).
    func rowIndex(of id: String) -> Int? {
        _ = sections
        return rowIndexCache[id]
    }

    private func rebuildSections() {
        // Cleared before building: an input that changes mid-build marks it dirty again.
        sectionsDirty = false
        let built = withObservationTracking {
            buildSections()
        } onChange: { [weak self] in
            // Fires (once) in the willSet of the first input that changes, normally on the
            // main actor; the flag is read on the next `sections` access, after the set.
            if Thread.isMainThread {
                MainActor.assumeIsolated { self?.invalidateSections() }
            } else {
                Task { @MainActor [weak self] in self?.invalidateSections() }
            }
        }
        sectionsCache = built
        flatRowsCache = built.flatMap(\.rows)
        var index: [String: Int] = [:]
        index.reserveCapacity(flatRowsCache.count)
        for (i, row) in flatRowsCache.enumerated() where index[row.id] == nil {
            index[row.id] = i
        }
        rowIndexCache = index
    }

    private func invalidateSections() {
        guard !sectionsDirty else { return }
        sectionsDirty = true
        sectionsVersion &+= 1
    }

    private func buildSections() -> [PaletteSection] {
        switch mode {
        case .projects:
            return buildProjectSections()
        case .commands:
            return buildCommandSections(query: query.trimmingCharacters(in: .whitespaces))
        case .root:
            if isKnowledgeMode {
                return buildKnowledgeSections()
            }
            if searchText.isEmpty && oneType == nil && filters.status == nil && scopedType == nil {
                return buildIdleSections()
            }
            return buildSearchSections()
        }
    }

    var clampedActiveIndex: Int {
        let count = flatRows.count
        guard count > 0 else { return 0 }
        return min(max(activeIndex, 0), count - 1)
    }

    var selectedRow: PaletteRow? {
        let rows = flatRows
        guard !rows.isEmpty else { return nil }
        return rows[clampedActiveIndex]
    }

    // MARK: - Store Access

    var store: QueryStore? { storeProvider?() }

    private func prefetchSupportingData() {
        guard let store else { return }
        store.load(API.getBootstrap())
        store.load(API.listChatSpaces())
        store.load(API.listPersonas())
        store.load(API.listCustomApps())
        store.load(API.listInbox())
        store.load(API.listChats(archived: false))
        store.load(Self.localPagesRequest)
        if isKnowledgeMode {
            store.load(KnowledgeAPI.listAttachments())
        }

        switch pageContext {
        case .knowledge(let id):
            store.load(KnowledgeAPI.getPage(id: id))
        case .wiki(let path):
            store.load(API.getWikiPage(path: path))
        case .customApp(let slug):
            store.load(API.getCustomApp(slug: slug))
        case .artifact, .none:
            break
        }
    }

    // MARK: - Local Title Matching

    /// The pages list the Knowledge editor and Space inspector already load (shared cache entry).
    static let localPagesRequest = KnowledgeAPI.listPages(includeAgent: true, limit: 200)

    /// Loads the titles the palette already has (chats, pages, personas, spaces, recents) into
    /// the Rust matcher, then re-matches the current query. Runs on open and again whenever one
    /// of those lists changes while the palette is open (store entries landing after open,
    /// recents updated), via observation tracking.
    func reloadLocalCandidates() {
        localCandidatesGeneration &+= 1
        let generation = localCandidatesGeneration
        let items = withObservationTracking {
            collectLocalItems()
        } onChange: { [weak self] in
            Task { @MainActor [weak self] in
                guard let self, self.isOpen, generation == self.localCandidatesGeneration else { return }
                self.reloadLocalCandidates()
            }
        }
        localItems = items
        localMatcher.setCandidates(candidates: items.map(\.candidate))
        runLocalMatch()
    }

    private func collectLocalItems() -> [PaletteLocalItem] {
        var items: [PaletteLocalItem] = []
        let chats = (store?.entry(API.listChats(archived: false)).data?.chats ?? []).filter { $0.parentChatId == nil }
        for c in chats {
            let title = c.title.isEmpty ? "Untitled chat" : c.title
            items.append(PaletteLocalItem(
                type: .chat, id: c.id, title: title,
                subtitle: c.persona?.name ?? "Assistant",
                href: "/chat/\(c.id)",
                updatedAt: c.lastMessageAt ?? c.updatedAt
            ))
        }
        for p in store?.entry(Self.localPagesRequest).data?.rows ?? [] {
            let folder = CommandPaletteLogic.knowledgeFolder(p.path)
            items.append(PaletteLocalItem(
                type: .page, id: p.id, title: p.title.isEmpty ? "Untitled" : p.title,
                subtitle: folder.isEmpty ? nil : folder,
                href: CommandPaletteLogic.knowledgePageHref(id: p.id),
                updatedAt: p.updatedAt, path: p.path
            ))
        }
        for p in personas {
            items.append(PaletteLocalItem(type: .people, id: p.id, title: p.name, subtitle: "persona", href: nil, updatedAt: nil))
        }
        for sp in chatSpaces {
            items.append(PaletteLocalItem(type: .space, id: sp.id, title: sp.name, subtitle: "space", href: "/spaces/\(sp.id)", updatedAt: nil))
        }
        for link in recent {
            items.append(PaletteLocalItem.fromRecent(link))
        }
        return items
    }

    /// Re-matches the current query against the loaded titles. Synchronous: one FFI call.
    func runLocalMatch() {
        let q = (mode == .root && !isKnowledgeMode) ? currentSearchQuery : ""
        let next = q.isEmpty ? [] : localMatcher.matches(query: q, limit: Self.localMatchLimit)
        if next != localMatches { localMatches = next }
    }

    /// Rows for the local matches, best first, one per target, optionally narrowed to `types`.
    /// Personas are left out: they surface as "Chat with …" rows instead.
    private func localRows(types: [CommandPaletteType]?) -> [PaletteRow] {
        var seen = Set<String>()
        var rows: [PaletteRow] = []
        for m in localMatches {
            let i = Int(m.index)
            guard localItems.indices.contains(i) else { continue }
            let item = localItems[i]
            if item.type == .people { continue }
            if let types {
                guard let t = item.type, types.contains(t) else { continue }
            }
            let row = localRow(item, positions: m.positions)
            guard seen.insert(row.id).inserted else { continue }
            if let href = row.href, !seen.insert("href:\(href)").inserted { continue }
            rows.append(row)
        }
        return rows
    }

    /// Persona ids the local matcher found, best first.
    private var localPersonaIds: [String] {
        localMatches.compactMap { m in
            let i = Int(m.index)
            guard localItems.indices.contains(i), localItems[i].type == .people else { return nil }
            return localItems[i].id
        }
    }

    private func localRow(_ item: PaletteLocalItem, positions: [UInt32]) -> PaletteRow {
        let parts = Self.titleParts(item.title, positions: positions)
        switch item.type {
        case .chat?:
            let match = CommandPaletteChatMatch(
                id: item.id, title: item.title, href: item.href ?? "/chat/\(item.id)",
                persona: item.subtitle, at: item.updatedAt, score: 0, titled: true
            )
            var row = chatRow(match)
            row.titleMatchParts = parts
            return row
        case .page?:
            let href = item.href ?? CommandPaletteLogic.knowledgePageHref(id: item.id)
            let path = item.path ?? item.title
            return PaletteRow(
                id: "page-\(item.id)",
                title: item.title,
                subtitle: [item.subtitle, "page"].compactMap { $0 }.joined(separator: " · "),
                meta: item.updatedAt.map { APIDate.shortAgo($0) },
                sfSymbol: CommandPaletteType.page.sfSymbol,
                href: href,
                recent: CommandPaletteLink(id: item.id, title: path.isEmpty ? item.title : path, meta: "page", href: href, kind: "Pages"),
                highlightTitle: true,
                type: .page,
                preview: .page(id: item.id, path: path, title: item.title, isKnowledge: true, row: nil),
                attach: PaletteAttachRef(kind: "page", idOrKey: item.id, label: item.title, project: nil),
                facet: item.subtitle,
                titleMatchParts: parts
            )
        default:
            let type = item.type
            let href = item.href
            let rowId = type.map { "\($0.rawValue)-\(item.id)" } ?? "recent-\(href ?? item.id)"
            let customAppSlug: String?
            if let href, case .customApp(let slug) = CommandPaletteLogic.pageContext(path: href) {
                customAppSlug = slug
            } else {
                customAppSlug = nil
            }
            return PaletteRow(
                id: rowId,
                title: item.title,
                subtitle: item.subtitle,
                meta: item.updatedAt.map { APIDate.shortAgo($0) },
                sfSymbol: type?.sfSymbol ?? Self.symbolForKindLabel(item.kindLabel ?? ""),
                href: href,
                recent: href.map { CommandPaletteLink(id: item.id, title: item.title, meta: item.subtitle, href: $0, kind: item.kindLabel ?? type?.label ?? "Recent") },
                highlightTitle: true,
                type: type,
                preview: .item(label: type?.singularLabel ?? (item.kindLabel ?? "Recent"), title: item.title, detail: item.subtitle, updatedAt: item.updatedAt),
                customAppSlug: customAppSlug,
                titleMatchParts: parts
            )
        }
    }

    /// Highlight runs for `title` from nucleo's matched offsets (grapheme clusters, which are
    /// Swift `Character`s).
    static func titleParts(_ title: String, positions: [UInt32]) -> [CommandPaletteTextPart]? {
        guard !positions.isEmpty else { return nil }
        let matched = Set(positions.map(Int.init))
        var parts: [CommandPaletteTextPart] = []
        var run = ""
        var runMatches = false
        for (i, ch) in title.enumerated() {
            let isMatch = matched.contains(i)
            if isMatch != runMatches, !run.isEmpty {
                parts.append(CommandPaletteTextPart(text: run, match: runMatches))
                run = ""
            }
            runMatches = isMatch
            run.append(ch)
        }
        if !run.isEmpty {
            parts.append(CommandPaletteTextPart(text: run, match: runMatches))
        }
        return parts
    }

    func ensurePreviewLoaded(for row: PaletteRow?) {
        guard let store, let preview = row?.preview else { return }
        switch preview {
        case .page(let id, let path, _, let isKnowledge, _):
            if isKnowledge, !id.isEmpty {
                let token = "kpage:\(id)"
                if previewLoadedKeys.insert(token).inserted {
                    store.load(KnowledgeAPI.getPage(id: id))
                }
            } else if !path.isEmpty {
                let token = "wiki:\(path)"
                if previewLoadedKeys.insert(token).inserted {
                    store.load(API.getWikiPage(path: path))
                }
            }
            if !id.isEmpty {
                let blToken = "backlinks:\(id)"
                if previewLoadedKeys.insert(blToken).inserted {
                    store.load(API.getBacklinks(kind: .artifact, id: id))
                }
            }
        case .chat(let chat):
            let token = "chat:\(chat.id)"
            if previewLoadedKeys.insert(token).inserted {
                store.load(API.listChatMessages(id: chat.id, limit: 8))
            }
        case .message(let chat, _):
            let token = "chat:\(chat.id)"
            if previewLoadedKeys.insert(token).inserted {
                store.load(API.listChatMessages(id: chat.id, limit: 20))
            }
        case .inbox, .command, .item:
            break
        }
    }

    // MARK: - Query Editing & Debounced Search

    private func handleQueryEdited() {
        activeIndex = 0
        expandedChatId = nil
        actionError = nil

        // Leading ">" in global root mode smoothly converts into the inline Commands pill.
        if mode == .root && scope == nil && query.hasPrefix(">") {
            mode = .commands
            chip = nil
            facet = nil
            moreMenuOpen = false
            query = String(query.dropFirst()).trimmingCharacters(in: .whitespaces)
            return
        }

        // Local title matches first, synchronously, so this keystroke's frame has rows.
        runLocalMatch()
        scheduleSearch(immediate: false)
    }

    private func cancelSearch() {
        searchTask?.cancel()
        searchTask = nil
        searchTaskKey = ""
        isLoadingRelated = false
    }

    /// Debounces (`serverDebounce`) and sends the server search for the current input.
    /// Global searches go in two phases on one task: keyword hits (`semantic=false`) first,
    /// then the fused keyword+semantic results for the Related section. Cancelling the task
    /// (any newer search) stops both, and each phase checks for cancellation before it
    /// writes, so a stale response never lands.
    func scheduleSearch(immediate: Bool) {
        if isKnowledgeMode {
            cancelSearch()
            let parsed = CommandPaletteLogic.parseKnowledgeQuery(query)
            let reqKey = "k|\(parsed.text)|\(parsed.tag)|\(knowledgeKind?.rawValue ?? "")|\(includeAgent)"
            if reqKey == lastRequestedKey && !knowledgePages.isEmpty && !immediate { return }
            isSearching = true
            knowledgeError = nil
            searchTask = Task { @MainActor [weak self] in
                if !immediate {
                    try? await Task.sleep(for: Self.serverDebounce)
                }
                guard let self, !Task.isCancelled else { return }
                await self.runKnowledgeQuery(text: parsed.text, tag: parsed.tag, key: reqKey)
            }
            return
        }

        guard mode == .root else {
            cancelSearch()
            isSearching = false
            return
        }

        let q = currentSearchQuery
        guard !q.isEmpty else {
            cancelSearch()
            isSearching = false
            searchError = nil
            allSearchResponse = nil
            singleTypeSearchResponse = nil
            semanticSearchResponse = nil
            semanticResponseKey = ""
            lastRequestedQuery = ""
            lastRequestedKey = ""
            allResponseKey = ""
            return
        }

        let kind = oneType?.singleSearchType
        let proj = scopedProjectFilter
        let reqKey = "s|\(q)|\(proj ?? "")|\(kind?.rawValue ?? "")"
        var keywordCached = false
        // Edits that don't change the search (trailing spaces) keep the results.
        if reqKey == lastRequestedKey && allSearchResponse != nil && !immediate {
            isSearching = false
            // This search's own task may still be fetching Related; let it finish.
            if searchTaskKey == reqKey { return }
            cancelSearch()
            if semanticResponseKey == Self.semanticKey(query: q, kind: kind) { return }
            // Keyword hits are current but Related isn't: fetch only that, now.
            keywordCached = true
        }
        cancelSearch()
        isSearching = !keywordCached
        searchError = nil
        let debounce = !(immediate || keywordCached)
        searchTaskKey = reqKey
        searchTask = Task { @MainActor [weak self] in
            if debounce {
                try? await Task.sleep(for: Self.serverDebounce)
            }
            guard let self, !Task.isCancelled else { return }
            await self.runGlobalSearch(query: q, project: proj, kind: kind, key: reqKey, keywordCached: keywordCached)
        }
    }

    /// The text the server search and local matching run on (filters stripped).
    var currentSearchQuery: String {
        searchText.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private static func semanticKey(query: String, kind: API.SearchType?) -> String {
        "\(query)|\(kind?.rawValue ?? "")"
    }

    private func runGlobalSearch(
        query q: String,
        project: String?,
        kind: API.SearchType?,
        key: String,
        keywordCached: Bool
    ) async {
        guard let client = clientProvider?() else {
            isSearching = false
            return
        }
        // Global search has no "Agent knowledge" chip, so it always covers
        // pages personas wrote; the server leaves them out unless asked.
        let includeAgent = true

        // Phase 1: keyword hits only. They come back fast and fill the typed groups.
        if !keywordCached {
            do {
                _ = project
                let allKey = q
                let cachedAll = allResponseKey == allKey ? allSearchResponse : nil
                switch (kind, cachedAll) {
                case (let kind?, let cachedAll?):
                    let oneRes = try await client.send(API.search(q: q, includeAgent: includeAgent, kind: kind, semantic: false))
                    guard !Task.isCancelled else { return }
                    allSearchResponse = cachedAll
                    singleTypeSearchResponse = oneRes
                case (let kind?, nil):
                    async let allReq = client.send(API.search(q: q, includeAgent: includeAgent, semantic: false))
                    async let oneReq = client.send(API.search(q: q, includeAgent: includeAgent, kind: kind, semantic: false))
                    let (allRes, oneRes) = try await (allReq, oneReq)
                    guard !Task.isCancelled else { return }
                    allSearchResponse = allRes
                    singleTypeSearchResponse = oneRes
                case (nil, let cachedAll?):
                    allSearchResponse = cachedAll
                    singleTypeSearchResponse = nil
                case (nil, nil):
                    let allRes = try await client.send(API.search(q: q, includeAgent: includeAgent, semantic: false))
                    guard !Task.isCancelled else { return }
                    allSearchResponse = allRes
                    singleTypeSearchResponse = nil
                }
                allResponseKey = allKey
                lastRequestedQuery = q
                lastRequestedKey = key
                isSearching = false
                ensurePreviewLoaded(for: selectedRow)
            } catch is CancellationError {
                return
            } catch {
                guard !Task.isCancelled else { return }
                searchError = "Search failed. Try again."
                isSearching = false
                return
            }
        }

        // Phase 2: fused keyword + semantic. Only hits phase 1 didn't have are shown, in
        // Related at the end, so rows already on screen keep their places.
        let semKey = Self.semanticKey(query: q, kind: kind)
        guard semanticResponseKey != semKey else { return }
        isLoadingRelated = true
        do {
            let fused = try await client.send(API.search(q: q, includeAgent: includeAgent, kind: kind))
            guard !Task.isCancelled else { return }
            semanticSearchResponse = fused
            semanticResponseKey = semKey
        } catch is CancellationError {
            return
        } catch {
            // Related is a bonus: keep the keyword results and say nothing.
            guard !Task.isCancelled else { return }
        }
        isLoadingRelated = false
    }

    private func runKnowledgeQuery(text: String, tag: String, key: String) async {
        guard let client = clientProvider?() else {
            isSearching = false
            return
        }
        do {
            let body = KnowledgePageQuery(
                text: text.isEmpty ? nil : text,
                tag: tag.isEmpty ? nil : tag,
                includeAgent: includeAgent ? true : nil,
                kind: knowledgeKind,
                limit: 30
            )
            let table = try await client.send(KnowledgeAPI.queryPages(body))
            guard !Task.isCancelled else { return }
            knowledgePages = table.rows
            lastRequestedKey = key
            isSearching = false
            ensurePreviewLoaded(for: selectedRow)
        } catch is CancellationError {
            return
        } catch {
            guard !Task.isCancelled else { return }
            knowledgeError = "Couldn’t search Knowledge pages."
            isSearching = false
        }
    }

    // MARK: - Filter & Mode Controls

    func pickType(_ next: CommandPaletteType?) {
        if mode != .root { mode = .root }
        let cleaned = CommandPaletteLogic.stripTypeFilters(from: query)
        if cleaned != query { query = cleaned }
        chip = next
        facet = nil
        expandedChatId = nil
        moreMenuOpen = false
        activeIndex = 0
        scheduleSearch(immediate: true)
        focusTick &+= 1
    }

    func pickKnowledgeKind(_ next: KnowledgePageKind?) {
        knowledgeKind = next
        facet = nil
        activeIndex = 0
        scheduleSearch(immediate: true)
        focusTick &+= 1
    }

    func toggleIncludeAgent() {
        includeAgent.toggle()
        UserDefaults.standard.set(includeAgent, forKey: Self.includeAgentKey)
        activeIndex = 0
        scheduleSearch(immediate: true)
        focusTick &+= 1
    }

    func toggleSpaceScope() {
        scopeToProject.toggle()
        activeIndex = 0
        scheduleSearch(immediate: true)
        focusTick &+= 1
    }

    func switchToGlobal() {
        scope = nil
        mode = .root
        chip = nil
        facet = nil
        knowledgeKind = nil
        activeIndex = 0
        scheduleSearch(immediate: true)
        focusTick &+= 1
    }

    func exitSubmode() {
        if mode != .root {
            mode = .root
            query = ""
            activeIndex = 0
            focusTick &+= 1
        } else if scope != nil {
            switchToGlobal()
        }
    }

    func removeFilterToken(_ token: String) {
        query = CommandPaletteLogic.removeToken(query, token: token)
        activeIndex = 0
        focusTick &+= 1
    }

    func pickFacet(_ next: String?) {
        facet = next
        activeIndex = 0
        focusTick &+= 1
    }

    // MARK: - Keyboard Navigation

    func moveUp() {
        let count = flatRows.count
        guard count > 0 else { return }
        activeIndex = (clampedActiveIndex - 1 + count) % count
        ensurePreviewLoaded(for: selectedRow)
    }

    func moveDown() {
        let count = flatRows.count
        guard count > 0 else { return }
        activeIndex = (clampedActiveIndex + 1) % count
        ensurePreviewLoaded(for: selectedRow)
    }

    func moveHome() {
        guard !flatRows.isEmpty else { return }
        activeIndex = 0
        ensurePreviewLoaded(for: selectedRow)
    }

    func moveEnd() {
        guard !flatRows.isEmpty else { return }
        activeIndex = flatRows.count - 1
        ensurePreviewLoaded(for: selectedRow)
    }

    func stepChip(back: Bool) {
        if isKnowledgeMode {
            pickKnowledgeKind(CommandPaletteLogic.stepKnowledgeKind(knowledgeKind, back: back))
        } else if mode == .root && scopedType == nil {
            pickType(CommandPaletteLogic.stepChip(oneType, back: back))
        }
    }

    func expandSelectedChat() -> Bool {
        guard let row = selectedRow, let chat = row.chat, !row.isChildMessage, !chat.messages.isEmpty else {
            return false
        }
        if expandedChatId != chat.id {
            expandedChatId = chat.id
            return true
        }
        return false
    }

    func collapseSelectedChat() -> Bool {
        guard let row = selectedRow, let chat = row.chat, expandedChatId == chat.id else {
            return false
        }
        let parentId = "chat-\(chat.id)"
        expandedChatId = nil
        if let idx = flatRows.firstIndex(where: { $0.id == parentId }) {
            activeIndex = idx
        }
        return true
    }

    func handleBackspaceOnEmpty() -> Bool {
        guard query.isEmpty else { return false }
        if mode != .root {
            mode = .root
            activeIndex = 0
            return true
        }
        if scope != nil {
            switchToGlobal()
            return true
        }
        if chip != nil {
            pickType(nil)
            return true
        }
        return false
    }

    func handleEscape() {
        if moreMenuOpen {
            moreMenuOpen = false
            return
        }
        close(restoreFocus: true)
    }

    func confirm(newTab: Bool = false, attach: Bool = false, createKnowledge: Bool = false) {
        if createKnowledge && isKnowledgeMode {
            let parsed = CommandPaletteLogic.parseKnowledgeQuery(query)
            let pageTitle = parsed.text.isEmpty ? "Untitled" : parsed.text
            createKnowledgePage(title: pageTitle, tag: parsed.tag)
            return
        }
        guard let row = selectedRow else { return }
        if attach {
            if let attachRef = row.attach {
                attachToChat(attachRef, recent: row.recent)
                return
            }
            if let slug = row.customAppSlug {
                openCustomAppStandalone(slug: slug, recent: row.recent)
                return
            }
        }
        activate(row, newTab: newTab)
    }

    func activate(_ row: PaletteRow, newTab: Bool = false) {
        if let moreType = row.moreOf {
            pickType(moreType)
            return
        }
        if let recentItem = row.recent {
            remember(recentItem)
        }
        if newTab, let href = row.href {
            close(restoreFocus: false)
            onNavigate?(href, true)
            return
        }
        if let perform = row.perform {
            perform()
            return
        }
        if let href = row.href {
            close(restoreFocus: false)
            onNavigate?(href, false)
        }
    }

    func approveSelected() -> Bool {
        guard case .inbox(let item) = selectedRow?.preview, item.kind == .approval else { return false }
        decideApproval(item: item, decision: .approve)
        return true
    }

    func denySelected() -> Bool {
        guard case .inbox(let item) = selectedRow?.preview, item.kind == .approval else { return false }
        decideApproval(item: item, decision: .deny)
        return true
    }

    // MARK: - Preview Actions

    func previewActions(for row: PaletteRow?) -> [PalettePreviewAction] {
        guard let row else { return [] }
        if case .inbox(let item) = row.preview, item.kind == .approval {
            return [
                PalettePreviewAction(id: "approve", label: "Approve", keys: "⌥A", tone: .approve) { [weak self] in
                    self?.decideApproval(item: item, decision: .approve)
                },
                PalettePreviewAction(id: "deny", label: "Deny", keys: "⌥D", tone: .danger) { [weak self] in
                    self?.decideApproval(item: item, decision: .deny)
                },
                PalettePreviewAction(id: "open", label: "Open", keys: "↵", tone: .secondary) { [weak self] in
                    self?.activate(row, newTab: false)
                },
            ]
        }

        var list: [PalettePreviewAction] = []
        let primaryLabel: String
        let primaryTone: PalettePreviewAction.Tone
        switch row.preview {
        case .inbox(let item):
            primaryLabel = "Open item"
            primaryTone = item.needsYou ? .approve : .primary
        case .page:
            primaryLabel = "Open page"
            primaryTone = .primary
        case .chat:
            primaryLabel = "Open chat"
            primaryTone = .primary
        case .message:
            primaryLabel = "Jump to message"
            primaryTone = .primary
        case .command:
            primaryLabel = "Run command"
            primaryTone = .primary
        case .item, .none:
            primaryLabel = row.moreOf != nil ? "Show all" : "Open"
            primaryTone = .primary
        }

        list.append(PalettePreviewAction(id: "primary", label: primaryLabel, keys: "↵", tone: primaryTone) { [weak self] in
            self?.activate(row, newTab: false)
        })

        if let attach = row.attach {
            list.append(PalettePreviewAction(id: "attach", label: "Attach to chat", keys: "⌥↵", tone: .secondary) { [weak self] in
                self?.attachToChat(attach, recent: row.recent)
            })
        } else if let slug = row.customAppSlug {
            list.append(PalettePreviewAction(id: "standalone", label: "Standalone window", keys: "⌥↵", tone: .secondary) { [weak self] in
                self?.openCustomAppStandalone(slug: slug, recent: row.recent)
            })
            list.append(PalettePreviewAction(id: "new-tab", label: "New tab", keys: "⌘↵", tone: .secondary) { [weak self] in
                self?.activate(row, newTab: true)
            })
        } else if row.href != nil {
            list.append(PalettePreviewAction(id: "new-tab", label: "New tab", keys: "⌘↵", tone: .secondary) { [weak self] in
                self?.activate(row, newTab: true)
            })
        }

        return list
    }

    // MARK: - Mutations

    private func remember(_ item: CommandPaletteLink) {
        recent = CommandPaletteLogic.pushRecent(recent, item: item)
        if let data = try? JSONEncoder().encode(recent) {
            UserDefaults.standard.set(data, forKey: Self.recentDefaultsKey)
        }
    }

    private func rememberProject(_ key: String) {
        rememberedProject = key
        UserDefaults.standard.set(key, forKey: Self.rememberedProjectKey)
    }

    private func openCustomAppStandalone(slug: String, recent recentItem: CommandPaletteLink? = nil) {
        if let recentItem { remember(recentItem) }
        close(restoreFocus: false)
        onOpenCustomAppWindow?(slug)
    }

    private func attachToChat(_ attach: PaletteAttachRef, recent recentItem: CommandPaletteLink?) {
        if let recentItem { remember(recentItem) }
        guard let client = clientProvider?() else { return }
        close(restoreFocus: false)
        Task { @MainActor [weak self] in
            do {
                let chat = try await client.send(API.createChat(body: API.NewChat()))
                let q = CommandPaletteLogic.attachQuery(project: nil, kind: attach.kind, idOrKey: attach.idOrKey, title: attach.label)
                self?.onNavigate?("/chat/\(chat.id)?\(q)", false)
            } catch {
                self?.onToast?("Couldn’t start a chat with that attached.", .error)
            }
        }
    }

    private func askInNewChat(prompt: String, personaId: String? = nil) {
        guard let client = clientProvider?() else { return }
        close(restoreFocus: false)
        Task { @MainActor [weak self] in
            do {
                let chat = try await client.send(API.createChat(body: API.NewChat(
                    message: API.NewChatMessage(body: prompt),
                    personaId: personaId
                )))
                self?.onNavigate?("/chat/\(chat.id)", false)
            } catch {
                self?.onToast?("Couldn’t start the chat.", .error)
            }
        }
    }

    private func createKnowledgePage(title: String, tag: String = "") {
        guard let client = clientProvider?() else { return }
        close(restoreFocus: false)
        Task { @MainActor [weak self] in
            do {
                let props: [String: JSONValue]? = tag.isEmpty ? nil : ["tags": .array([.string(tag)])]
                let page = try await client.send(KnowledgeAPI.createPage(KnowledgePageInput(
                    title: title,
                    path: "Inbox/\(title)",
                    properties: props
                )))
                self?.onNavigate?(CommandPaletteLogic.knowledgePageHref(id: page.id), false)
            } catch {
                self?.onToast?("Couldn’t create the page.", .error)
            }
        }
    }

    private func decideApproval(item: API.InboxItem, decision: API.DecideApprovalDecision) {
        guard let client = clientProvider?() else { return }
        let approvalId = item.id.hasPrefix("approval:") ? String(item.id.dropFirst("approval:".count)) : item.id
        close(restoreFocus: true)
        Task { @MainActor [weak self] in
            do {
                _ = try await client.send(API.decideApproval(id: approvalId, decision: decision, body: nil))
                self?.store?.load(API.listInbox())
                self?.onToast?(decision == .approve ? "Approved" : "Denied", .success)
            } catch {
                self?.onToast?("Couldn’t update approval.", .error)
            }
        }
    }

    // MARK: - Section Builders

    private func buildIdleSections() -> [PaletteSection] {
        var result: [PaletteSection] = []

        // 1. Needs you (up to 3 unresolved needs_you items from inbox)
        let inboxItems = (store?.entry(API.listInbox()).data?.items ?? [])
            .filter { $0.needsYou && !$0.resolved && !$0.read }
        if !inboxItems.isEmpty {
            let rows = inboxItems.prefix(3).map { item -> PaletteRow in
                let kindText = item.kind.rawValue.replacingOccurrences(of: "_", with: " ")
                let sub = [item.agent?.name, kindText]
                    .compactMap { $0 }
                    .joined(separator: " · ")
                return PaletteRow(
                    id: "inbox-\(item.id)",
                    title: item.title,
                    subtitle: sub,
                    meta: APIDate.shortAgo(item.createdAt),
                    sfSymbol: item.kind == .approval ? "checkmark.shield" : "exclamationmark.triangle",
                    tone: .human,
                    href: item.href,
                    preview: .inbox(item)
                )
            }
            result.append(PaletteSection(id: "needs-you", label: "Needs you", count: inboxItems.count, tone: .human, rows: rows))
        }

        // 2. Continue (most recent chat)
        let chats = (store?.entry(API.listChats(archived: false)).data?.chats ?? []).filter { $0.parentChatId == nil }
        if let latest = chats.first {
            let title = latest.title.isEmpty ? "Untitled chat" : latest.title
            let personaName = latest.persona?.name ?? "Assistant"
            let href = "/chat/\(latest.id)"
            let match = CommandPaletteChatMatch(
                id: latest.id,
                title: title,
                href: href,
                persona: personaName,
                at: latest.lastMessageAt ?? latest.updatedAt,
                score: 0,
                titled: true
            )
            let row = PaletteRow(
                id: "continue-\(latest.id)",
                title: title,
                subtitle: "\(personaName) · chat",
                meta: APIDate.shortAgo(latest.lastMessageAt ?? latest.updatedAt),
                sfSymbol: "bubble.left",
                href: href,
                recent: CommandPaletteLink(id: latest.id, title: title, meta: "chat", href: href, kind: "Chats"),
                type: .chat,
                preview: .chat(match),
                chat: match
            )
            result.append(PaletteSection(id: "continue", label: "Continue", rows: [row]))
        }

        // 4. Recent visits
        if !recent.isEmpty {
            let rows = recent.prefix(6).map { item -> PaletteRow in
                let symbol = Self.symbolForKindLabel(item.kind)
                let preview: PalettePreview
                if item.href.hasPrefix("/knowledge/") {
                    let id = String(item.href.dropFirst("/knowledge/".count)).split(separator: "/").first.map(String.init) ?? item.id
                    preview = .page(id: id, path: item.title, title: item.title, isKnowledge: true, row: nil)
                } else {
                    preview = .item(label: item.kind, title: item.title, detail: item.meta, updatedAt: nil)
                }
                let customAppSlug: String?
                if case .customApp(let slug) = CommandPaletteLogic.pageContext(path: item.href) {
                    customAppSlug = slug
                } else {
                    customAppSlug = nil
                }
                return PaletteRow(
                    id: "recent-\(item.href)",
                    title: item.title,
                    subtitle: item.meta,
                    sfSymbol: symbol,
                    href: item.href,
                    recent: item,
                    preview: preview,
                    customAppSlug: customAppSlug
                )
            }
            result.append(PaletteSection(id: "recent", label: "Recent", rows: rows))
        }

        // 5. Fallback quick actions if completely fresh
        if result.isEmpty {
            result.append(contentsOf: buildCommandSections(query: "").prefix(1))
        }

        return result
    }

    private struct AppJump {
        var label: String
        var href: String
        var aliases: String
        var kind: String
        var sfSymbol: String
        var customAppSlug: String? = nil
    }

    private var allAppJumps: [AppJump] {
        var items: [AppJump] = [
            AppJump(label: "Mission Control", href: "/mission", aliases: "cockpit fleet triage mail butler approvals prs", kind: "app", sfSymbol: "gauge.with.dots.needle.33percent"),
            AppJump(label: "Chat", href: "/chat", aliases: "messages assistant", kind: "app", sfSymbol: "bubble.left"),
            AppJump(label: "Spaces", href: "/spaces", aliases: "projects hubs repos", kind: "app", sfSymbol: "square.stack.3d.up"),
            AppJump(label: "Inbox", href: "/inbox", aliases: "needs you approvals", kind: "app", sfSymbol: "tray"),
            AppJump(label: "Knowledge", href: "/knowledge", aliases: "wiki notes pages", kind: "app", sfSymbol: "book"),
            AppJump(label: "Library", href: "/library", aliases: "files images links", kind: "app", sfSymbol: "books.vertical"),
            AppJump(label: "Learn", href: "/learn", aliases: "courses study", kind: "app", sfSymbol: "graduationcap"),
            AppJump(label: "Workflows", href: "/workflows", aliases: "automations", kind: "app", sfSymbol: "point.3.connected.trianglepath.dotted"),
            AppJump(label: "Scheduled", href: "/scheduled", aliases: "cron tasks", kind: "app", sfSymbol: "clock"),
            AppJump(label: "HTTP Client", href: "/http", aliases: "bruno api curl rest requests", kind: "tool", sfSymbol: "network"),
            AppJump(label: "Meeting Recorder", href: "/recorder", aliases: "audio voice memo transcript recording", kind: "app", sfSymbol: "mic"),
            AppJump(label: "PR Review Workbench", href: "/prs", aliases: "github pull requests pr diff review ci checks prereview", kind: "tool", sfSymbol: "arrow.triangle.pull"),
            AppJump(label: "Blind War Room", href: "/war-room", aliases: "war room debate red team decision ledger calibration brier personas", kind: "app", sfSymbol: "scalemass"),
            AppJump(label: "Eval Lab", href: "/evals", aliases: "benchmark replay regression harness compare", kind: "tool", sfSymbol: "rectangle.split.2x1"),
            AppJump(label: "Local & Offline Models", href: "/settings?section=local-models", aliases: "ollama mlx apple intelligence foundation models privacy lock", kind: "settings", sfSymbol: "cpu"),
            AppJump(label: "Documents", href: "/knowledge?kind=document", aliases: "docs", kind: "in Knowledge", sfSymbol: "doc.text"),
            AppJump(label: "Slides", href: "/knowledge?kind=deck", aliases: "decks presentations", kind: "in Knowledge", sfSymbol: "rectangle.stack"),
            AppJump(label: "Designs", href: "/knowledge?kind=design", aliases: "mockups wireframes", kind: "in Knowledge", sfSymbol: "square.on.circle"),
        ]
        for app in customApps {
            items.append(AppJump(
                label: app.name,
                href: "/apps/\(app.slug)",
                aliases: "\(app.slug) standalone",
                kind: "custom app",
                sfSymbol: SidebarIcons.symbolName(AppsHomeLogic.resolveIcon(app.icon)),
                customAppSlug: app.slug
            ))
        }
        return items
    }

    private var matchingApps: [AppJump] {
        guard mode == .root && !isKnowledgeMode else { return [] }
        if !searchText.isEmpty {
            return CommandPaletteLogic.appMatches(allAppJumps, searchable: { "\($0.label) \($0.aliases)" }, query: searchText)
        }
        if oneType == .app { return allAppJumps }
        return []
    }

    /// Keyword-hit rows by type (plus matching apps).
    private var searchRowsByType: [CommandPaletteType: [PaletteRow]] {
        let response = (oneType?.singleSearchType != nil) ? (singleTypeSearchResponse ?? allSearchResponse) : allSearchResponse
        let hits = searchText.isEmpty ? [] : (response?.hits ?? [])
        return rowsByType(hits: hits, includeApps: true)
    }

    /// Fused keyword + semantic rows the keyword search didn't return (nor `exclude`), in the
    /// server's order, for the late Related section. Empty until the fused response for the
    /// current query and type arrives.
    private func relatedRows(excluding exclude: Set<String>) -> [PaletteRow] {
        guard !searchText.isEmpty,
              let fused = semanticSearchResponse,
              semanticResponseKey == Self.semanticKey(query: currentSearchQuery, kind: oneType?.singleSearchType)
        else { return [] }
        let byType = rowsByType(hits: fused.hits, includeApps: false)
        // Server order: rank by each row's best hit position.
        var order: [String: Int] = [:]
        for (i, hit) in fused.hits.enumerated() {
            guard let id = hit.target.id ?? hit.target.href else { continue }
            if order[id] == nil { order[id] = i }
        }
        let rows = byType.values.flatMap { $0 }
            .filter { !Self.rowKeys($0).contains(where: exclude.contains) }
            .sorted { a, b in
                let ai = a.recent.flatMap { order[$0.id] } ?? Int.max
                let bi = b.recent.flatMap { order[$0.id] } ?? Int.max
                return ai == bi ? a.id < b.id : ai < bi
            }
        return Array(rows.prefix(Self.relatedCap))
    }

    /// The keys a row dedupes on: its id (`<type>-<target id>`) and its href.
    private static func rowKeys(_ row: PaletteRow) -> [String] {
        var keys = [row.id]
        if let href = row.href { keys.append("href:\(href)") }
        return keys
    }

    private func rowsByType(hits: [API.SearchHit], includeApps: Bool) -> [CommandPaletteType: [PaletteRow]] {
        var byType: [CommandPaletteType: [PaletteRow]] = [:]

        // Chats folded into one row per chat
        if shownTypes == nil || shownTypes?.contains(.chat) == true {
            let chatRows = CommandPaletteLogic.groupChats(hits).map { chatRow($0) }
            if !chatRows.isEmpty { byType[.chat] = chatRows }
        }

        for hit in hits {
            let type = CommandPaletteLogic.typeOf(hit.target)
            if type == .chat { continue }
            if let shownTypes, !shownTypes.contains(type) { continue }
            if let row = hitRow(hit, type: type) {
                byType[type, default: []].append(row)
            }
        }

        if includeApps && (shownTypes == nil || shownTypes?.contains(.app) == true) {
            let apps = matchingApps.map { app -> PaletteRow in
                PaletteRow(
                    id: "app-\(app.href)",
                    title: app.label,
                    subtitle: app.kind,
                    sfSymbol: app.sfSymbol,
                    href: app.href,
                    recent: CommandPaletteLink(id: app.href, title: app.label, meta: app.kind, href: app.href, kind: "Apps"),
                    score: 50,
                    highlightTitle: true,
                    type: .app,
                    preview: .item(label: app.kind.capitalized, title: app.label, detail: app.href, updatedAt: nil),
                    customAppSlug: app.customAppSlug
                )
            }
            if !apps.isEmpty { byType[.app] = apps }
        }

        return byType
    }

    private func buildSearchSections() -> [PaletteSection] {
        var result: [PaletteSection] = []

        // Chat with matching persona
        if (shownTypes == nil || shownTypes?.contains(.people) == true) && !searchText.isEmpty {
            var matchedPersonas = CommandPaletteLogic.personaMatches(personas, name: \.name, query: searchText)
            // Fuzzy local matches ("cdr" → "Coder") the word matcher misses.
            let wordMatched = Set(matchedPersonas.map(\.id))
            let byId = Dictionary(personas.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
            matchedPersonas += localPersonaIds.filter { !wordMatched.contains($0) }.compactMap { byId[$0] }
            if !matchedPersonas.isEmpty {
                let rows = matchedPersonas.prefix(3).map { p -> PaletteRow in
                    let href = "/chat?new&persona=\(p.id.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) ?? p.id)"
                    return PaletteRow(
                        id: "chat-with-\(p.id)",
                        title: "Chat with \(p.name)",
                        subtitle: "new chat",
                        sfSymbol: "bubble.left.and.text.bubble.right",
                        tone: .accent,
                        href: href,
                        highlightTitle: true,
                        type: .people,
                        preview: .command(PaletteCommandPreview(
                            category: "Persona",
                            title: "Chat with \(p.name)",
                            description: "Start a fresh conversation with \(p.name).",
                            shortcut: "↵",
                            contextLabel: "Persona",
                            contextValue: p.name
                        ))
                    )
                }
                result.append(PaletteSection(id: "start-chat", label: "Start a chat", rows: rows))
            }
        }

        var byType = searchRowsByType
        // Keys of every keyword hit and every local row placed, so Related adds only hits
        // the fused search alone found.
        var shownKeys = Set(byType.values.flatMap { $0 }.flatMap(Self.rowKeys))
        if let oneType {
            // Local title matches of this type first (a server row for the same target
            // takes its place), then the server's other rows.
            let local = searchText.isEmpty ? [] : localRows(types: [oneType])
            var rows = Self.mergeLocal(local, server: byType[oneType] ?? [])
            if let facet {
                rows = rows.filter { $0.facet == facet }
            }
            let expanded = expandChatRows(rows)
            shownKeys.formUnion(rows.flatMap(Self.rowKeys))
            if !expanded.isEmpty {
                result.append(PaletteSection(id: "type-\(oneType.rawValue)", label: oneType.label, count: max(counts[oneType] ?? 0, rows.count), rows: expanded))
            } else if searchText.isEmpty && oneType == .chat {
                let chats = (store?.entry(API.listChats(archived: false)).data?.chats ?? []).filter { $0.parentChatId == nil }
                if !chats.isEmpty {
                    let chatRows = chats.prefix(12).map { c -> PaletteRow in
                        let title = c.title.isEmpty ? "Untitled chat" : c.title
                        let personaName = c.persona?.name ?? "Assistant"
                        let href = "/chat/\(c.id)"
                        let match = CommandPaletteChatMatch(id: c.id, title: title, href: href, persona: personaName, at: c.lastMessageAt ?? c.updatedAt, score: 0, titled: true)
                        return PaletteRow(
                            id: "scoped-chat-\(c.id)",
                            title: title,
                            subtitle: "\(personaName) · chat",
                            meta: APIDate.shortAgo(c.lastMessageAt ?? c.updatedAt),
                            sfSymbol: "bubble.left",
                            href: href,
                            type: .chat,
                            preview: .chat(match),
                            chat: match
                        )
                    }
                    result.append(PaletteSection(id: "scoped-chats", label: "Recent chats", count: chatRows.count, rows: chatRows))
                }
            }
        } else if !searchText.isEmpty {
            // Top hits: local title matches, there from the first keystroke. When keyword
            // hits arrive, a server row for the same target replaces the local one in place
            // and leaves its typed group, so nothing above the fold jumps.
            let serverRows = byType.values.flatMap { $0 }
            var serverByKey: [String: PaletteRow] = [:]
            for row in serverRows {
                for key in Self.rowKeys(row) where serverByKey[key] == nil {
                    serverByKey[key] = row
                }
            }
            var topRows: [PaletteRow] = []
            var topKeys = Set<String>()
            for local in localRows(types: shownTypes) {
                let row = Self.rowKeys(local).lazy.compactMap { serverByKey[$0] }.first.map { server in
                    Self.adoptingHighlight(server, from: local)
                } ?? local
                let keys = Self.rowKeys(row) + Self.rowKeys(local)
                guard !keys.contains(where: topKeys.contains) else { continue }
                topKeys.formUnion(keys)
                topRows.append(row)
                if topRows.count == Self.topHitsCap { break }
            }
            var groupCounts = counts
            if !topRows.isEmpty {
                for type in Array(byType.keys) {
                    let before = byType[type]?.count ?? 0
                    byType[type]?.removeAll { Self.rowKeys($0).contains(where: topKeys.contains) }
                    let moved = before - (byType[type]?.count ?? 0)
                    if moved > 0, let c = groupCounts[type] {
                        groupCounts[type] = max(0, c - moved)
                    }
                }
                shownKeys.formUnion(topKeys)
                result.append(PaletteSection(id: "top-hits", label: "Top hits", rows: expandChatRows(topRows)))
            }

            let pairs = CommandPaletteType.allCases.compactMap { type -> (type: CommandPaletteType, items: [PaletteRow])? in
                guard let items = byType[type], !items.isEmpty else { return nil }
                return (type, items)
            }
            let ranked = CommandPaletteLogic.rankGroups(pairs, score: \.score, cap: CommandPaletteLogic.perGroupCap, counts: groupCounts)
            for group in ranked {
                var rows = expandChatRows(group.items)
                if group.more > 0 {
                    rows.append(PaletteRow(
                        id: "more-\(group.type.rawValue)",
                        title: "+ \(group.more) more \(group.type.noun)",
                        sfSymbol: "arrow.right",
                        tone: .accent,
                        moreOf: group.type
                    ))
                }
                result.append(PaletteSection(id: "group-\(group.type.rawValue)", label: group.type.label, count: group.total, rows: rows))
            }
        }

        // Fallback actions when searching globally
        if !searchText.isEmpty && scopedType == nil {
            let trimmed = searchText
            let fallbacks: [PaletteRow] = [
                PaletteRow(
                    id: "fallback-ask",
                    title: "Ask \(defaultPersona?.name ?? "Assistant"): “\(trimmed)”",
                    subtitle: "Start a new chat with this prompt",
                    sfSymbol: "sparkles",
                    tone: .accent,
                    preview: .command(PaletteCommandPreview(
                        category: "Action",
                        title: "Ask \(defaultPersona?.name ?? "Assistant")",
                        description: "Creates a new chat with \(defaultPersona?.name ?? "Assistant") and immediately sends “\(trimmed)”.",
                        shortcut: "↵",
                        contextLabel: "Prompt",
                        contextValue: trimmed
                    )),
                    perform: { [weak self] in
                        self?.askInNewChat(prompt: trimmed, personaId: self?.defaultPersona?.id)
                    }
                ),
            ]
            result.append(PaletteSection(id: "fallbacks", label: "Actions", rows: fallbacks))
        }

        // Related: semantic hits the keyword search didn't find. They arrive last, so they
        // go last: rows (and the selection index) already on screen never move.
        let related = relatedRows(excluding: shownKeys)
        if !related.isEmpty {
            result.append(PaletteSection(id: "related", label: "Related", tone: .purple, rows: related))
        }

        return result
    }

    /// Local rows first (each replaced in place by the server row for the same target),
    /// then the server rows no local row claimed, in server order.
    private static func mergeLocal(_ local: [PaletteRow], server: [PaletteRow]) -> [PaletteRow] {
        var serverByKey: [String: Int] = [:]
        for (i, row) in server.enumerated() {
            for key in rowKeys(row) where serverByKey[key] == nil {
                serverByKey[key] = i
            }
        }
        var used = Set<Int>()
        var merged: [PaletteRow] = []
        for row in local {
            if let i = rowKeys(row).lazy.compactMap({ serverByKey[$0] }).first {
                if used.insert(i).inserted {
                    merged.append(adoptingHighlight(server[i], from: row))
                }
            } else {
                merged.append(row)
            }
        }
        for (i, row) in server.enumerated() where !used.contains(i) {
            merged.append(row)
        }
        return merged
    }

    /// The server's row, keeping the local fuzzy highlight when the titles agree.
    private static func adoptingHighlight(_ server: PaletteRow, from local: PaletteRow) -> PaletteRow {
        var row = server
        if row.titleMatchParts == nil, row.title == local.title {
            row.titleMatchParts = local.titleMatchParts
        }
        return row
    }

    private func buildKnowledgeSections() -> [PaletteSection] {
        var result: [PaletteSection] = []
        let parsed = CommandPaletteLogic.parseKnowledgeQuery(query)

        var rows = knowledgePages.map { row -> PaletteRow in
            let title = row.title.isEmpty ? "Untitled" : row.title
            let folder = CommandPaletteLogic.knowledgeFolder(row.path)
            let kindLabel: String? = switch row.kind {
            case .sheet: "Sheet"
            case .deck: "Deck"
            case .design: "Design"
            case .document: nil
            }
            let audLabel: String? = switch row.audience {
            case .agent: "Agent"
            case .shared: "Shared"
            case .private: "Private"
            }
            let tags: [String] = {
                guard case .array(let vals) = row.properties["tags"] else { return [] }
                return vals.compactMap(\.stringValue).prefix(3).map { "#\($0)" }
            }()
            let sub = ([folder, kindLabel, audLabel].compactMap { $0 } + tags).joined(separator: " · ")
            let href = CommandPaletteLogic.knowledgePageHref(id: row.id)
            let symbol: String = switch row.kind {
            case .sheet: "tablecells"
            case .deck: "rectangle.stack"
            case .design: "square.on.circle"
            case .document: "doc.text"
            }
            return PaletteRow(
                id: "kpage-\(row.id)",
                title: title,
                subtitle: sub,
                meta: APIDate.shortAgo(row.updatedAt),
                sfSymbol: symbol,
                tone: row.kind == .design ? .purple : .neutral,
                href: href,
                recent: CommandPaletteLink(id: row.id, title: row.path.isEmpty ? title : row.path, meta: row.kind.rawValue, href: href, kind: "Pages"),
                highlightTitle: !parsed.text.isEmpty,
                type: .page,
                preview: .page(id: row.id, path: row.path, title: title, isKnowledge: true, row: row),
                attach: PaletteAttachRef(kind: "page", idOrKey: row.id, label: title, project: nil),
                facet: folder
            )
        }

        if let facet {
            rows = rows.filter { $0.facet == facet }
        }
        if !rows.isEmpty {
            result.append(PaletteSection(id: "knowledge-pages", label: nil, rows: rows))
        }

        if knowledgeKind == nil && parsed.tag.isEmpty && (facet == nil || facet == KnowledgeShellLogic.attachmentsFolderName) {
            let allAttachments = store?.entry(KnowledgeAPI.listAttachments()).data?.attachments ?? []
            let matchingAtts = KnowledgeShellLogic.filterAttachments(allAttachments, matching: parsed.text)
            if !matchingAtts.isEmpty {
                let attRows = matchingAtts.prefix(12).map { att -> PaletteRow in
                    let href = KnowledgeShellLogic.attachmentRoute(id: att.id)
                    let subtitle = "\(att.path) \u{00B7} \(att.usageSummary)"
                    return PaletteRow(
                        id: "katt-\(att.id)",
                        title: att.filename,
                        subtitle: subtitle,
                        sfSymbol: KnowledgeAttachmentActions.sfSymbol(for: att.contentType, filename: att.filename),
                        href: href,
                        recent: CommandPaletteLink(id: att.id, title: att.filename, meta: "attachment", href: href, kind: "Attachments"),
                        highlightTitle: !parsed.text.isEmpty,
                        preview: .item(label: "Attachment", title: att.filename, detail: subtitle, updatedAt: att.createdAt)
                    )
                }
                result.append(PaletteSection(id: "knowledge-attachments", label: "Attachments", count: matchingAtts.count, rows: attRows))
            }
        }

        if !parsed.text.isEmpty || !parsed.tag.isEmpty {
            let pageTitle = parsed.text.isEmpty ? "Untitled" : parsed.text
            let tagSuffix = parsed.tag.isEmpty ? "" : " tagged #\(parsed.tag)"
            let createRow = PaletteRow(
                id: "knowledge-create",
                title: "Create page “\(pageTitle)”\(tagSuffix)",
                subtitle: "New Knowledge note in Inbox",
                shortcut: "⇧↵",
                sfSymbol: "plus",
                tone: .accent,
                preview: .command(PaletteCommandPreview(
                    category: "Create",
                    title: "Create “\(pageTitle)”",
                    description: "Creates a new private Knowledge note in Inbox\(tagSuffix) and opens it immediately.",
                    shortcut: "⇧↵",
                    contextLabel: "Folder",
                    contextValue: "Inbox"
                )),
                perform: { [weak self] in
                    self?.createKnowledgePage(title: pageTitle, tag: parsed.tag)
                }
            )
            result.append(PaletteSection(id: "knowledge-create-sec", label: "Create", rows: [createRow]))
        }

        return result
    }

    private func buildCommandSections(query q: String) -> [PaletteSection] {
        let personaName = defaultPersona?.name ?? "Assistant"
        let projectLabel = activeSpaceName ?? activeProject ?? "all spaces"

        var createRows: [PaletteRow] = [
            PaletteRow(
                id: "cmd-new-chat",
                title: "New Chat with \(personaName)",
                subtitle: "Start a fresh conversation",
                shortcut: "⌘N",
                sfSymbol: "plus.bubble",
                tone: .accent,
                href: "/chat?new",
                highlightTitle: true,
                preview: .command(PaletteCommandPreview(
                    category: "Command · Create",
                    title: "New Chat with \(personaName)",
                    description: "Opens a new native SwiftUI chat with your active persona (\(personaName)) and focuses the composer.",
                    shortcut: "⌘N",
                    contextLabel: "Default persona",
                    contextValue: personaName
                ))
            ),
            PaletteRow(
                id: "cmd-new-page",
                title: "New Knowledge Page",
                subtitle: "Create a blank note in Knowledge",
                shortcut: "⇧⌘N",
                sfSymbol: "doc.badge.plus",
                highlightTitle: true,
                preview: .command(PaletteCommandPreview(
                    category: "Command · Create",
                    title: "New Knowledge Page",
                    description: "Creates a new private note in your Knowledge Inbox and opens it in the native editor.",
                    shortcut: "⇧⌘N",
                    contextLabel: "Location",
                    contextValue: "Knowledge / Inbox"
                )),
                perform: { [weak self] in
                    self?.createKnowledgePage(title: "Untitled")
                }
            ),
        ]

        // Contextual page commands
        var contextRows: [PaletteRow] = []
        if let page = currentKnowledgePage {
            let attach = PaletteAttachRef(kind: "page", idOrKey: page.id, label: page.title.isEmpty ? "Untitled" : page.title, project: nil)
            contextRows.append(PaletteRow(
                id: "cmd-attach-page",
                title: "New chat with “\(attach.label)” attached",
                subtitle: "Start a chat referencing this page",
                sfSymbol: "paperclip",
                highlightTitle: true,
                preview: .command(PaletteCommandPreview(
                    category: "Current Page",
                    title: "Attach “\(attach.label)” to chat",
                    description: "Creates a new chat with this Knowledge page attached as context.",
                    shortcut: "↵",
                    contextLabel: "Page",
                    contextValue: page.path ?? attach.label
                )),
                perform: { [weak self] in self?.attachToChat(attach, recent: nil) }
            ))
        } else if case .customApp(let slug) = pageContext {
            let appName = currentCustomApp?.name
                ?? customApps.first(where: { $0.slug == slug })?.name
                ?? slug
            contextRows.append(PaletteRow(
                id: "cmd-standalone-current-\(slug)",
                title: "Open \(appName) in Standalone Window",
                subtitle: "Chromeless window for /apps/\(slug)",
                sfSymbol: "macwindow.on.rectangle",
                tone: .accent,
                highlightTitle: true,
                preview: .command(PaletteCommandPreview(
                    category: "Current App",
                    title: "Open \(appName) in Standalone Window",
                    description: "Opens \(appName) in its own lightweight macOS window with Reload, Permissions, and Open in Vesper controls.",
                    shortcut: "↵",
                    contextLabel: "App",
                    contextValue: "/apps/\(slug)"
                )),
                perform: { [weak self] in self?.openCustomAppStandalone(slug: slug) }
            ))
        }

        var workspaceRows: [PaletteRow] = [
            PaletteRow(
                id: "cmd-switch-space",
                title: "Switch Space…",
                subtitle: "Currently: \(projectLabel)",
                shortcut: "⌘P",
                sfSymbol: "folder",
                highlightTitle: true,
                preview: .command(PaletteCommandPreview(
                    category: "Command · Workspace",
                    title: "Switch Space",
                    description: "Open a space hub.",
                    shortcut: "⌘P",
                    contextLabel: "Current",
                    contextValue: projectLabel
                )),
                perform: { [weak self] in
                    self?.mode = .projects
                    self?.query = ""
                    self?.activeIndex = 0
                    self?.focusTick &+= 1
                }
            ),
            PaletteRow(
                id: "cmd-new-window",
                title: "Open New Window",
                subtitle: "Create an independent Vesper window",
                shortcut: "⌥⌘N",
                sfSymbol: "macwindow.badge.plus",
                highlightTitle: true,
                preview: .command(PaletteCommandPreview(
                    category: "Command · Window",
                    title: "Open New Window",
                    description: "Opens another native Vesper window side-by-side.",
                    shortcut: "⌥⌘N",
                    contextLabel: "Scope",
                    contextValue: "Global"
                )),
                perform: { [weak self] in
                    self?.close(restoreFocus: false)
                    self?.onNewWindow?()
                }
            ),
            PaletteRow(
                id: "cmd-toggle-sidebar",
                title: "Toggle Sidebar",
                subtitle: "Show or hide the left navigation sidebar",
                shortcut: "⌥⌘S",
                sfSymbol: "sidebar.left",
                highlightTitle: true,
                preview: .command(PaletteCommandPreview(
                    category: "Command · Window",
                    title: "Toggle Sidebar",
                    description: "Collapses or expands the left sidebar in the active window.",
                    shortcut: "⌥⌘S",
                    contextLabel: "Scope",
                    contextValue: "Active window"
                )),
                perform: { [weak self] in
                    self?.close(restoreFocus: true)
                    self?.onToggleSidebar?()
                }
            ),
            PaletteRow(
                id: "cmd-toggle-inspector",
                title: "Toggle Right Inspector",
                subtitle: "Show or hide the right inspector panel",
                shortcut: "⌘\\",
                sfSymbol: "sidebar.right",
                highlightTitle: true,
                preview: .command(PaletteCommandPreview(
                    category: "Command · Window",
                    title: "Toggle Right Inspector",
                    description: "Collapses or expands the companion inspector pane on the right.",
                    shortcut: "⌘\\",
                    contextLabel: "Scope",
                    contextValue: "Active window"
                )),
                perform: { [weak self] in
                    self?.close(restoreFocus: true)
                    self?.onToggleInspector?()
                }
            ),
            PaletteRow(
                id: "cmd-appearance",
                title: "Appearance & Theme Settings",
                subtitle: "Palette, text size, dark or light mode",
                shortcut: "⌘,",
                sfSymbol: "paintpalette",
                highlightTitle: true,
                preview: .command(PaletteCommandPreview(
                    category: "Command · Settings",
                    title: "Appearance & Theme Settings",
                    description: "Open Vesper Settings to switch color palettes, text scale, or dark/light mode.",
                    shortcut: "⌘,",
                    contextLabel: "Window",
                    contextValue: "Settings"
                )),
                perform: { [weak self] in
                    self?.close(restoreFocus: false)
                    self?.onOpenSettings?(.pane(pane: .appearance))
                }
            ),
            PaletteRow(
                id: "cmd-shortcuts",
                title: "Keyboard Shortcuts",
                subtitle: "View all Vesper keyboard shortcuts",
                shortcut: "?",
                sfSymbol: "keyboard",
                highlightTitle: true,
                preview: .command(PaletteCommandPreview(
                    category: "Command · Help",
                    title: "Keyboard Shortcuts",
                    description: "Opens the keyboard shortcut reference sheet.",
                    shortcut: "?",
                    contextLabel: "Scope",
                    contextValue: "Global"
                )),
                perform: { [weak self] in
                    self?.close(restoreFocus: false)
                    self?.onShowShortcuts?()
                }
            ),
        ]

        var goToRows = allAppJumps.map { app -> PaletteRow in
            PaletteRow(
                id: "cmd-goto-\(app.href)",
                title: "Go to \(app.label)",
                subtitle: app.href,
                sfSymbol: app.sfSymbol,
                href: app.href,
                highlightTitle: true,
                preview: .command(PaletteCommandPreview(
                    category: "Command · Go to",
                    title: "Go to \(app.label)",
                    description: "Navigates the active tab to \(app.label) (\(app.href)).",
                    shortcut: "↵",
                    contextLabel: "Route",
                    contextValue: app.href
                )),
                customAppSlug: app.customAppSlug
            )
        }
        for app in customApps {
            goToRows.append(PaletteRow(
                id: "cmd-standalone-\(app.slug)",
                title: "Open \(app.name) in Standalone Window",
                subtitle: "/apps/\(app.slug) · standalone window",
                sfSymbol: "macwindow.on.rectangle",
                highlightTitle: true,
                preview: .command(PaletteCommandPreview(
                    category: "Command · Custom App",
                    title: "Open \(app.name) in Standalone Window",
                    description: "Launches or focuses \(app.name) in its dedicated standalone macOS window.",
                    shortcut: "↵",
                    contextLabel: "Custom App",
                    contextValue: "/apps/\(app.slug)"
                )),
                perform: { [weak self] in self?.openCustomAppStandalone(slug: app.slug) }
            ))
        }

        if !q.isEmpty {
            createRows = createRows.filter { CommandPaletteLogic.matchesWords("\($0.title) \($0.subtitle ?? "")", query: q) }
            contextRows = contextRows.filter { CommandPaletteLogic.matchesWords("\($0.title) \($0.subtitle ?? "")", query: q) }
            workspaceRows = workspaceRows.filter { CommandPaletteLogic.matchesWords("\($0.title) \($0.subtitle ?? "")", query: q) }
            goToRows = goToRows.filter { CommandPaletteLogic.matchesWords("\($0.title) \($0.subtitle ?? "")", query: q) }
        }

        var result: [PaletteSection] = []
        if !createRows.isEmpty { result.append(PaletteSection(id: "cmd-create", label: "Create", rows: createRows)) }
        if !contextRows.isEmpty { result.append(PaletteSection(id: "cmd-context", label: "Current page", rows: contextRows)) }
        if !workspaceRows.isEmpty { result.append(PaletteSection(id: "cmd-workspace", label: "Window & Workspace", rows: workspaceRows)) }
        if !goToRows.isEmpty { result.append(PaletteSection(id: "cmd-goto", label: "Go to", rows: goToRows)) }
        return result
    }

    private func buildProjectSections() -> [PaletteSection] {
        let q = query.trimmingCharacters(in: .whitespaces)
        let spaces = chatSpaces
        guard !spaces.isEmpty else { return [] }
        let activeSid = activeSpaceIdFromHost
        let matchedSpaces = spaces.filter { sp in
            q.isEmpty || CommandPaletteLogic.matchesWords("\(sp.name) \(sp.description)", query: q)
        }
        let openRows = matchedSpaces.map { sp -> PaletteRow in
            let isCurrent = sp.id == activeSid
            let subtitle = SpacesLogic.subtitle(for: sp)
            return PaletteRow(
                id: "space-\(sp.id)",
                title: sp.name,
                subtitle: subtitle.isEmpty ? "Space" : subtitle,
                meta: isCurrent ? "current" : (sp.chatCount > 0 ? "\(sp.chatCount) chats" : nil),
                metaTone: isCurrent ? "accent" : nil,
                sfSymbol: "square.stack.3d.up",
                tone: isCurrent ? .accent : .neutral,
                href: "/spaces/\(sp.id)",
                highlightTitle: !q.isEmpty,
                preview: .command(PaletteCommandPreview(
                    category: "Space",
                    title: sp.name,
                    description: sp.description.isEmpty ? "Open \(sp.name) Space hub." : sp.description,
                    shortcut: "↵",
                    contextLabel: "Chats",
                    contextValue: "\(sp.chatCount)"
                )),
                perform: { [weak self] in
                    self?.close(restoreFocus: false)
                    self?.onNavigate?("/spaces/\(sp.id)", false)
                }
            )
        }
        let newChatRows = matchedSpaces.prefix(6).map { sp -> PaletteRow in
            PaletteRow(
                id: "space-new-chat-\(sp.id)",
                title: "New chat in \(sp.name)",
                subtitle: "Start a fresh conversation with \(sp.name) context",
                sfSymbol: "square.and.pencil",
                tone: .neutral,
                highlightTitle: !q.isEmpty,
                preview: .command(PaletteCommandPreview(
                    category: "Space · Create",
                    title: "New chat in \(sp.name)",
                    description: "Creates a new conversation inside \(sp.name) with its shared instructions, repos, and Knowledge links.",
                    shortcut: "↵",
                    contextLabel: "Space",
                    contextValue: sp.name
                )),
                perform: { [weak self] in
                    self?.createChatInSpace(spaceId: sp.id, spaceName: sp.name)
                }
            )
        }
        var sections: [PaletteSection] = []
        if !openRows.isEmpty {
            sections.append(PaletteSection(id: "spaces", label: "Switch space", rows: openRows))
        }
        if !newChatRows.isEmpty {
            sections.append(PaletteSection(id: "spaces-new-chat", label: "New chat in space", rows: newChatRows))
        }
        return sections
    }

    private func createChatInSpace(spaceId: String, spaceName: String) {
        guard let client = clientProvider?() else { return }
        close(restoreFocus: false)
        Task { @MainActor [weak self] in
            do {
                let chat = try await client.send(API.createChat(body: API.NewChat(spaceId: spaceId)))
                self?.onNavigate?("/chat/\(chat.id)", false)
            } catch {
                self?.onToast?("Couldn\u{2019}t start a chat in \(spaceName).", .error)
            }
        }
    }

    // MARK: - Hit Row Mapping

    private func hitRow(_ hit: API.SearchHit, type: CommandPaletteType) -> PaletteRow? {
        let t = hit.target
        guard let link = CommandPaletteLogic.linkFromTarget(t) else { return nil }
        let at = hit.updatedAt.map { APIDate.shortAgo($0) }
        var attach: PaletteAttachRef?
        if t.kind == .artifact, let id = t.id, !id.isEmpty {
            let kind = t.artifactType == .note ? "page" : "artifact"
            attach = PaletteAttachRef(kind: kind, idOrKey: id, label: t.path ?? t.title, project: nil)
        }

        switch type {
        case .page:
            let folder = hit.detail ?? ""
            let bodyMatch = CommandPaletteLogic.foundInBody(snippet: hit.snippet, title: t.title)
            let snippet = bodyMatch ? CommandPaletteLogic.snippetParts(hit.snippet) : nil
            let sub = bodyMatch ? (folder.isEmpty ? nil : "\(folder) · ") : [folder.isEmpty ? nil : folder, "page"].compactMap { $0 }.joined(separator: " · ")
            let isKnowledge = link.href.hasPrefix("/knowledge/")
            return PaletteRow(
                id: "page-\(link.id)",
                title: t.title,
                subtitle: sub,
                subtitleSnippet: snippet,
                meta: at,
                sfSymbol: type.sfSymbol,
                href: link.href,
                recent: link,
                score: hit.score,
                highlightTitle: true,
                type: type,
                preview: .page(id: t.id ?? "", path: t.path ?? "", title: t.title, isKnowledge: isKnowledge, row: nil),
                attach: attach,
                facet: folder.isEmpty ? nil : folder
            )
        case .people:
            return PaletteRow(
                id: "people-\(link.id)",
                title: t.title,
                subtitle: "persona",
                meta: at,
                sfSymbol: type.sfSymbol,
                href: link.href,
                recent: link,
                score: hit.score,
                highlightTitle: true,
                type: type,
                preview: .item(label: "Persona", title: t.title, detail: hit.detail, updatedAt: hit.updatedAt)
            )
        default:
            let sub = [hit.detail, type == .artifact ? t.artifactType?.rawValue : t.kind.rawValue]
                .compactMap { $0 }
                .filter { !$0.isEmpty }
                .joined(separator: " · ")
            return PaletteRow(
                id: "\(type.rawValue)-\(link.id)",
                title: t.title,
                subtitle: sub.isEmpty ? nil : sub,
                meta: at,
                sfSymbol: type.sfSymbol,
                href: link.href,
                recent: link,
                score: hit.score,
                highlightTitle: true,
                type: type,
                preview: .item(label: type.singularLabel, title: t.title, detail: hit.detail ?? t.status, updatedAt: hit.updatedAt),
                attach: attach
            )
        }
    }

    private func chatRow(_ chat: CommandPaletteChatMatch) -> PaletteRow {
        let count = chat.messages.count
        let matched = count > 0 ? "\(count) \(count == 1 ? "message matches" : "messages match")" : "chat"
        let arrow = count > 0 ? (expandedChatId == chat.id ? "  ↓" : "  →") : ""
        let sub = [chat.persona, matched].compactMap { $0 }.joined(separator: " · ") + arrow
        return PaletteRow(
            id: "chat-\(chat.id)",
            title: chat.title,
            subtitle: sub,
            meta: chat.at.map { APIDate.shortAgo($0) },
            sfSymbol: "bubble.left",
            href: chat.href,
            recent: CommandPaletteLink(id: chat.id, title: chat.title, meta: "chat", href: chat.href, kind: "Chats"),
            score: chat.score,
            highlightTitle: chat.titled,
            type: .chat,
            preview: .chat(chat),
            chat: chat,
            facet: chat.persona
        )
    }

    private func expandChatRows(_ rows: [PaletteRow]) -> [PaletteRow] {
        rows.flatMap { row -> [PaletteRow] in
            guard let chat = row.chat, !row.isChildMessage, expandedChatId == chat.id else { return [row] }
            let children = chat.messages.map { msg -> PaletteRow in
                let author = msg.author.isEmpty ? "Message" : msg.author
                let time = msg.at.map { APIDate.timeline($0) } ?? ""
                let title = [author, time.isEmpty ? nil : time].compactMap { $0 }.joined(separator: " · ")
                return PaletteRow(
                    id: "msg-\(chat.id)-\(msg.id)",
                    title: title,
                    subtitleSnippet: CommandPaletteLogic.snippetParts(msg.snippet),
                    sfSymbol: "text.bubble",
                    href: msg.href,
                    type: .chat,
                    preview: .message(chat: chat, message: msg),
                    chat: chat,
                    message: msg
                )
            }
            return [row] + children
        }
    }

    // MARK: - Formatting Helpers

    static func statusLabel(_ raw: String) -> String {
        switch raw {
        case "in_progress": "in progress"
        case "in_review": "in review"
        default: raw.replacingOccurrences(of: "_", with: " ")
        }
    }

    static func symbolForKindLabel(_ kind: String) -> String {
        if let type = CommandPaletteType.allCases.first(where: { $0.label.caseInsensitiveCompare(kind) == .orderedSame }) {
            return type.sfSymbol
        }
        return "doc.text"
    }
}
