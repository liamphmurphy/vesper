import AppKit
import SwiftUI
import VesperCore

// MARK: - Controller

@MainActor
@Observable
final class KnowledgeShellController {
    private static let pinnedDefaultsKey = "VesperNativeKnowledgePinnedIds"
    private static let expandedDefaultsKey = "VesperNativeKnowledgeExpandedFolders"
    private static let inspectorOpenDefaultsKey = "VesperNativeKnowledgeInspectorOpen"
    private static let generalChatDefaultsKey = "VesperNativeKnowledgeGeneralChatId"

    var viewMode: KnowledgeViewMode = .yours {
        didSet {
            if viewMode != oldValue {
                allPagesCache = []
                selection.clear()
            }
        }
    }
    var treeFilter = ""
    var expandedFolders: Set<String> {
        didSet {
            UserDefaults.standard.set(Array(expandedFolders).sorted(), forKey: Self.expandedDefaultsKey)
        }
    }
    var showAllFolders: Set<String> = []
    var pinnedPageIds: [String] {
        didSet {
            UserDefaults.standard.set(pinnedPageIds, forKey: Self.pinnedDefaultsKey)
        }
    }
    var selection = KnowledgeSelection()
    var selectMode = false
    var inlineRenameRowId: String?
    var inlineRenameText = ""
    var searchFilter = KnowledgeSearchFilter()
    var inspectorOpen: Bool {
        didSet {
            UserDefaults.standard.set(inspectorOpen, forKey: Self.inspectorOpenDefaultsKey)
        }
    }
    var inspectorTabId: String = KnowledgeInspectorLogic.outlineTabId
    var generalChatId: String? {
        didSet {
            UserDefaults.standard.set(generalChatId, forKey: Self.generalChatDefaultsKey)
        }
    }
    var liveHeadingsPageId: String?
    var liveHeadings: [KnowledgeOutlineHeading] = []
    var headingJumpRequest: KnowledgeHeadingJumpRequest?
    /// Ask a Persona's draft for this page's chat composer; cleared once the composer has it.
    var chatPrefill: KnowledgeChatPrefill?
    var theme = ThemeTokens(mode: .light)
    var colorScheme: ColorScheme = .light
    var isWorking = false
    var sheet: KnowledgeSheetKind?
    var quickSwitcherOpen = false
    var activeDestination: KnowledgeDestination = .home
    var legacyResolutionError: String?
    var allPagesCache: [KnowledgePageRow] = []

    @ObservationIgnored private var syncedAudiencePageId: String?
    @ObservationIgnored private var headingJumpToken = 0
    @ObservationIgnored private var chatPrefillToken = 0
    @ObservationIgnored private var pendingVaultHeadingJump: (pageId: String, headingText: String, anchor: String)?
    @ObservationIgnored var selectedInlineEmbed: KnowledgeEmbed?
    @ObservationIgnored var selectedPageEmbeds: [KnowledgeEmbed] = []
    /// Saves the open editor's unsaved edits; the editor registers it while it is on screen.
    @ObservationIgnored private var pendingEditorSave: (pageId: String, save: @MainActor () async -> Void)?

    static let templatesRequest = KnowledgeAPI.getTemplates()
    static let slideStartersRequest = API.listSlideStarters()
    static let bootstrapRequest = API.getBootstrap()
    static let attachmentsRequest = KnowledgeAPI.listAttachments()
    static let basesRequest = KnowledgeBasesAPI.listBases()
    static let folderSyncsRequest = FolderSyncAPI.list()

    var headingsRequest: APIRequest<KnowledgeHeadingsResponse> {
        KnowledgeAPI.listHeadings(includeAgent: viewMode == .agent)
    }

    init() {
        let savedPins = UserDefaults.standard.stringArray(forKey: Self.pinnedDefaultsKey) ?? []
        self.pinnedPageIds = savedPins
        let savedExpanded = UserDefaults.standard.stringArray(forKey: Self.expandedDefaultsKey)
        self.expandedFolders = Set(savedExpanded ?? ["Daily"])
        self.inspectorOpen = UserDefaults.standard.bool(forKey: Self.inspectorOpenDefaultsKey)
        self.generalChatId = UserDefaults.standard.string(forKey: Self.generalChatDefaultsKey)
    }

    var treeListRequest: APIRequest<KnowledgePageTable> {
        let agent = viewMode == .agent
        return KnowledgeAPI.listPages(
            audience: agent ? .agent : nil,
            includeAgent: agent,
            limit: 200,
            offset: 0
        )
    }

    /// Enough for the resume card plus a Recent list that fills Home's first screen.
    static let recentPagesLimit = 16

    var recentPagesRequest: APIRequest<KnowledgePageTable> {
        Self.recentPagesRequest(agent: viewMode == .agent)
    }

    static func recentPagesRequest(agent: Bool) -> APIRequest<KnowledgePageTable> {
        KnowledgeAPI.listPages(
            audience: agent ? .agent : nil,
            includeAgent: agent,
            limit: recentPagesLimit,
            offset: 0
        )
    }

    var inboxPagesRequest: APIRequest<KnowledgePageTable> {
        KnowledgeAPI.listPages(folder: "Inbox", limit: 50)
    }

    var proposalsRequest: APIRequest<KnowledgePageTable> {
        KnowledgeAPI.listPages(folder: "Patterns/Proposed", audience: .agent, includeAgent: true, limit: 50)
    }

    var networkRequest: APIRequest<KnowledgeNetwork> {
        KnowledgeAPI.getNetwork(includeAgent: viewMode == .agent)
    }

    func rows(in context: NativeScreenContext) -> [KnowledgePageRow] {
        let entry = context.store.entry(treeListRequest)
        if entry.data?.hasMore == true && !allPagesCache.isEmpty {
            return allPagesCache
        }
        return entry.data?.rows ?? []
    }

    func attachments(in context: NativeScreenContext) -> [KnowledgeAttachment] {
        context.store.entry(Self.attachmentsRequest).data?.attachments ?? []
    }

    func bases(in context: NativeScreenContext) -> [KnowledgeBase] {
        context.store.entry(Self.basesRequest).data?.bases ?? []
    }

    func folderSyncs(in context: NativeScreenContext) -> [KnowledgeFolderSync] {
        context.store.entry(Self.folderSyncsRequest).data?.syncs ?? []
    }

    func openBase(id: String, in context: NativeScreenContext, newTab: Bool = false) {
        let href = KnowledgeShellLogic.baseRoute(id: id)
        if newTab {
            context.openInNewTab(href)
        } else {
            context.navigate(href)
        }
    }

    func openFolderBase(folder: String, in context: NativeScreenContext, newTab: Bool = false) {
        let href = KnowledgeShellLogic.folderBaseRoute(folder: folder)
        if newTab {
            context.openInNewTab(href)
        } else {
            context.navigate(href)
        }
    }

    func deleteBase(_ base: KnowledgeBase, in context: NativeScreenContext) async throws {
        let baseId = base.id
        _ = try await context.store.runMutation(invalidating: KnowledgeBasesAPI.invalidation) {
            try await KnowledgeBasesAPI.deleteBase(id: baseId, using: $0)
        }
        _ = await context.store.refetch(Self.basesRequest)
        if activeDestination.activeBaseId == base.id {
            context.navigate("/knowledge")
        }
        context.showToast(ToastItemModel(id: "knowledge.base.delete.\(base.id)", title: "Deleted \(base.name)", tone: .success))
    }

    func openAttachment(_ attachment: KnowledgeAttachment, in context: NativeScreenContext, newTab: Bool = false) {
        let href = KnowledgeShellLogic.attachmentRoute(id: attachment.id)
        if newTab {
            context.openInNewTab(href)
        } else {
            context.navigate(href)
        }
    }

    func previewAttachmentInQuickLook(_ attachment: KnowledgeAttachment, in context: NativeScreenContext) {
        let all = attachments(in: context)
        let items = all.map { att in
            QuickLookItem(
                url: context.resolvedURL(att.url)?.absoluteString ?? att.url,
                title: att.filename,
                filename: att.filename,
                contentType: att.contentType
            )
        }
        if let idx = all.firstIndex(where: { $0.id == attachment.id }), !items.isEmpty {
            context.showQuickLook(items, index: idx)
        } else {
            KnowledgeAttachmentActions.openFullscreen(
                url: attachment.url,
                title: attachment.filename,
                contentType: attachment.contentType,
                context: context
            )
        }
    }

    /// Spacebar Quick Look toggle for the currently selected inline embed or active attachment in `attachments/`.
    @discardableResult
    func toggleQuickLookForCurrentSelection(in context: NativeScreenContext) -> Bool {
        if let selected = selectedInlineEmbed,
           let rawURL = selected.url, !rawURL.isEmpty {
            let source = selectedPageEmbeds.isEmpty ? [selected] : selectedPageEmbeds
            let validEmbeds = source.filter { $0.url?.isEmpty == false }
            let items = validEmbeds.compactMap { emb -> QuickLookItem? in
                guard let url = emb.url, !url.isEmpty else { return nil }
                let title = (emb.title?.isEmpty == false ? emb.title! : emb.ref)
                return QuickLookItem(
                    url: context.resolvedURL(url)?.absoluteString ?? url,
                    title: title,
                    filename: title,
                    contentType: emb.contentType
                )
            }
            guard !items.isEmpty else { return false }
            let idx = validEmbeds.firstIndex(where: { $0.ref == selected.ref }) ?? 0
            context.toggleQuickLook(items, index: idx)
            return true
        }

        if let activeAttId = activeDestination.activeAttachmentId {
            let all = attachments(in: context)
            guard let idx = all.firstIndex(where: { $0.id == activeAttId }) else { return false }
            let items = all.map { att in
                QuickLookItem(
                    url: context.resolvedURL(att.url)?.absoluteString ?? att.url,
                    title: att.filename,
                    filename: att.filename,
                    contentType: att.contentType
                )
            }
            context.toggleQuickLook(items, index: idx)
            return true
        }

        return false
    }

    func pickFilesToUploadToAttachments(in context: NativeScreenContext) {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = true
        panel.prompt = "Upload"
        let done: (NSApplication.ModalResponse) -> Void = { response in
            guard response == .OK, !panel.urls.isEmpty else { return }
            self.uploadDroppedFilesToAttachments(panel.urls, in: context)
        }
        if let window = context.window()?.window {
            panel.beginSheetModal(for: window, completionHandler: done)
        } else {
            panel.begin(completionHandler: done)
        }
    }

    func renameAttachment(_ attachment: KnowledgeAttachment, to newName: String, in context: NativeScreenContext) async throws {
        let trimmed = newName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed != attachment.filename else { return }
        _ = try await context.store.mutate(
            KnowledgeAPI.renameAttachment(id: attachment.id, filename: trimmed),
            invalidating: KnowledgeAPI.invalidation
        )
        _ = await context.store.refetch(Self.attachmentsRequest)
        if activeDestination.activeAttachmentId == attachment.id {
            publishChrome(for: context)
        }
        context.showToast(ToastItemModel(id: "knowledge.att.rename.\(attachment.id)", title: "Renamed to \(trimmed)", tone: .success))
    }

    func deleteAttachment(_ attachment: KnowledgeAttachment, in context: NativeScreenContext) async throws {
        _ = try await context.store.mutate(
            KnowledgeAPI.deleteAttachment(id: attachment.id),
            invalidating: KnowledgeAPI.invalidation
        )
        _ = await context.store.refetch(Self.attachmentsRequest)
        if activeDestination.activeAttachmentId == attachment.id {
            context.navigate("/knowledge")
        }
        context.showToast(ToastItemModel(id: "knowledge.att.delete.\(attachment.id)", title: "Deleted \(attachment.filename)", tone: .success))
    }

    func jumpToHeading(pageId: String, heading: KnowledgeOutlineHeading) {
        headingJumpToken += 1
        headingJumpRequest = KnowledgeHeadingJumpRequest(
            token: headingJumpToken,
            pageId: pageId,
            heading: heading
        )
    }

    func jumpToVaultHeading(_ row: KnowledgeHeadingRow, in context: NativeScreenContext, newTab: Bool = false) {
        let href = KnowledgeShellLogic.pageHref(id: row.pageId, title: row.pageTitle)
        if newTab {
            context.openInNewTab(href)
            return
        }
        if activeDestination.activePageId == row.pageId {
            let headings = currentHeadings(for: row.pageId, loadedPage: context.store.entry(KnowledgeAPI.getPage(id: row.pageId)).data)
            if let matched = matchHeading(headings, text: row.heading, anchor: row.anchor) {
                jumpToHeading(pageId: row.pageId, heading: matched)
            }
            return
        }
        pendingVaultHeadingJump = (pageId: row.pageId, headingText: row.heading, anchor: row.anchor)
        context.navigate(href)
    }

    private func matchHeading(_ headings: [KnowledgeOutlineHeading], text: String, anchor: String) -> KnowledgeOutlineHeading? {
        if let exact = headings.first(where: { $0.text.caseInsensitiveCompare(text) == .orderedSame }) {
            return exact
        }
        let targetSlug = KnowledgeShellLogic.slug(anchor.isEmpty ? text : anchor)
        return headings.first { KnowledgeShellLogic.slug($0.text) == targetSlug }
    }

    func uploadDroppedFilesToAttachments(_ urls: [URL], in context: NativeScreenContext) {
        guard let client = context.store.client else { return }
        let fileURLs = urls.filter { url in
            guard url.isFileURL else { return false }
            var isDir: ObjCBool = false
            return FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir) && !isDir.boolValue
        }
        guard !fileURLs.isEmpty else { return }
        Task { @MainActor in
            var uploadedCount = 0
            for url in fileURLs {
                let filename = url.lastPathComponent
                do {
                    let data = try await Task.detached(priority: .userInitiated) {
                        try Data(contentsOf: url)
                    }.value
                    guard !data.isEmpty else { continue }
                    _ = try await client.send(KnowledgeAPI.uploadAsset(data: data, filename: filename))
                    uploadedCount += 1
                } catch {
                    showErrorToast(id: "knowledge.att.upload.\(filename)", title: "Couldn\u{2019}t upload \(filename)", error: error, in: context)
                }
            }
            if uploadedCount > 0 {
                reveal(folder: KnowledgeShellLogic.attachmentsFolderName)
                context.store.invalidate(KnowledgeAPI.invalidation)
                _ = await context.store.refetch(Self.attachmentsRequest)
                context.showToast(ToastItemModel(
                    id: "knowledge.att.upload.ok",
                    title: uploadedCount == 1 ? "Added to attachments/" : "Added \(uploadedCount) files to attachments/",
                    tone: .success
                ))
            }
        }
    }

    func loadFullTreeIfNeeded(in context: NativeScreenContext) async {
        let entry = context.store.entry(treeListRequest)
        guard entry.data?.hasMore == true, let client = context.store.client else {
            allPagesCache = []
            return
        }
        do {
            let full = try await KnowledgeAPI.fetchAllPages(includeAgent: viewMode == .agent, using: client)
            allPagesCache = full
        } catch {
            // Keep partial tree from the first 200-row page on transient failure.
        }
    }

    func pinnedPages(from allRows: [KnowledgePageRow]) -> [KnowledgePageRow] {
        let byId = Dictionary(allRows.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
        return pinnedPageIds.compactMap { byId[$0] }
    }

    func isPinned(_ id: String) -> Bool {
        pinnedPageIds.contains(id)
    }

    func togglePin(_ id: String) {
        if let idx = pinnedPageIds.firstIndex(of: id) {
            pinnedPageIds.remove(at: idx)
        } else {
            pinnedPageIds.append(id)
        }
    }

    func toggleFolder(_ path: String) {
        if expandedFolders.contains(path) {
            expandedFolders.remove(path)
        } else {
            expandedFolders.insert(path)
        }
    }

    func reveal(folder: String) {
        let clean = KnowledgeShellLogic.normalizeFolderPath(folder)
        guard !clean.isEmpty else { return }
        for ancestor in KnowledgeShellLogic.ancestors(of: "\(clean)/page") {
            expandedFolders.insert(ancestor)
        }
    }

    func collapseAll() {
        expandedFolders = []
        if let activeId = activeDestination.activePageId {
            // Keep the active page's path out of view if user explicitly collapsed all.
            _ = activeId
        }
    }

    func showAllPages(in folder: String) {
        showAllFolders.insert(folder)
    }

    // MARK: Navigation Helpers

    func applyMatch(_ match: NativeRouteMatch, in context: NativeScreenContext) {
        let next = KnowledgeShellLogic.destination(for: match)
        activeDestination = next
        legacyResolutionError = nil

        switch next {
        case .search(let initialQuery):
            if let q = initialQuery, !q.isEmpty, searchFilter.text != q {
                searchFilter.text = q
            }
            if let tag = match.query["tag"], !tag.isEmpty {
                searchFilter.tag = tag
            }
            if let folder = match.query["folder"], !folder.isEmpty {
                searchFilter.folder = folder
            }
        case .page(let id):
            let rows = self.rows(in: context)
            if let matchRow = rows.first(where: { $0.id == id }) {
                reveal(folder: KnowledgeShellLogic.parentOf(matchRow.path))
                syncViewModeIfNeeded(pageId: id, audience: matchRow.audience)
            }
        case .attachment:
            reveal(folder: KnowledgeShellLogic.attachmentsFolderName)
            syncedAudiencePageId = nil
        default:
            syncedAudiencePageId = nil
        }

        publishChrome(for: context)
    }

    func syncLoadedPage(_ page: KnowledgePage, in context: NativeScreenContext) {
        if let path = page.path {
            reveal(folder: KnowledgeShellLogic.parentOf(path))
        }
        syncViewModeIfNeeded(pageId: page.id, audience: page.audience)
        publishChrome(for: context, loadedPage: page)
    }

    private func syncViewModeIfNeeded(pageId: String, audience: KnowledgeAudience) {
        guard syncedAudiencePageId != pageId else { return }
        syncedAudiencePageId = pageId
        let desired: KnowledgeViewMode = audience == .agent ? .agent : .yours
        if viewMode != desired {
            viewMode = desired
        }
    }

    func openHome(in context: NativeScreenContext) {
        if case .home = activeDestination, context.match.path == "/knowledge", context.match.query.isEmpty {
            return
        }
        context.navigate("/knowledge")
    }

    func openSearch(
        query: String? = nil,
        tag: String? = nil,
        folder: String? = nil,
        orphans: Bool = false,
        unresolved: Bool = false,
        in context: NativeScreenContext
    ) {
        var next = KnowledgeSearchFilter()
        next.text = query ?? ""
        next.tag = tag ?? ""
        next.folder = folder ?? ""
        next.orphansOnly = orphans
        next.unresolvedOnly = unresolved
        next.includeAgent = viewMode == .agent
        searchFilter = next
        context.navigate("/knowledge?search=1")
    }

    func openPage(_ row: KnowledgePageRow, in context: NativeScreenContext, newTab: Bool = false) {
        let href = KnowledgeShellLogic.pageHref(for: row)
        if newTab {
            context.openInNewTab(href)
        } else {
            context.navigate(href)
        }
    }

    func openToday(in context: NativeScreenContext) {
        guard !isWorking else { return }
        isWorking = true
        let date = KnowledgeShellLogic.isoDay(Date())
        Task {
            defer { isWorking = false }
            do {
                let page = try await context.store.mutate(
                    KnowledgeAPI.dailyNote(date: date),
                    invalidating: KnowledgeAPI.invalidation
                )
                reveal(folder: KnowledgeShellLogic.parentOf(page.path ?? "Daily/"))
                context.navigate(KnowledgeShellLogic.pageHref(id: page.id, title: page.title))
            } catch {
                showErrorToast(id: "knowledge.daily", title: "Couldn\u{2019}t open today\u{2019}s note", error: error, in: context)
            }
        }
    }

    func resolveLegacyWiki(path: String, in context: NativeScreenContext) async {
        guard let client = context.store.client else {
            legacyResolutionError = APIError.unauthorized.userMessage
            return
        }
        legacyResolutionError = nil
        do {
            let resolved = try await client.send(KnowledgeAPI.resolveLegacy(path: path))
            let dest = resolved.url.isEmpty ? KnowledgeShellLogic.pageHref(id: resolved.id) : resolved.url
            context.navigate(dest)
        } catch {
            legacyResolutionError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    // MARK: Chrome & Commands

    func currentHeadings(for pageId: String, loadedPage: KnowledgePage?) -> [KnowledgeOutlineHeading] {
        if liveHeadingsPageId == pageId {
            return liveHeadings
        }
        return KnowledgeInspectorLogic.extractHeadings(from: loadedPage?.bodyMd ?? "")
    }

    func registerEditorSave(pageId: String, save: (@MainActor () async -> Void)?) {
        if let save {
            pendingEditorSave = (pageId, save)
        } else if pendingEditorSave?.pageId == pageId {
            pendingEditorSave = nil
        }
    }

    private func saveEditor(pageId: String) async {
        guard let pending = pendingEditorSave, pending.pageId == pageId else { return }
        await pending.save()
    }

    /// Opens the page's print view in a new tab once its edits are saved, so the PDF matches the editor.
    private func printPage(id: String, style: KnowledgePrintStyle, in context: NativeScreenContext) {
        Task {
            await saveEditor(pageId: id)
            context.openInNewTab(KnowledgePrintLogic.printPath(pageId: id, style: style))
        }
    }

    /// Drafts a render_pdf request in the page's chat for the person to edit and send.
    private func askPersonaForPdf(page: KnowledgePageRow, in context: NativeScreenContext) {
        Task { await saveEditor(pageId: page.id) }
        chatPrefillToken += 1
        chatPrefill = KnowledgeChatPrefill(
            pageId: page.id,
            prefill: ChatComposerPrefill(
                token: chatPrefillToken,
                text: KnowledgePrintLogic.personaPdfPrompt(path: page.path, title: page.title)
            )
        )
        inspectorTabId = KnowledgeInspectorLogic.chatTabId
        inspectorOpen = true
        publishChrome(for: context)
    }

    func consumeChatPrefill(token: Int) {
        if let chatPrefill, chatPrefill.prefill.token <= token {
            self.chatPrefill = nil
        }
    }

    func updateLiveHeadings(pageId: String, headings: [KnowledgeOutlineHeading], in context: NativeScreenContext) {
        if let pending = pendingVaultHeadingJump, pending.pageId == pageId, !headings.isEmpty {
            pendingVaultHeadingJump = nil
            if let matched = matchHeading(headings, text: pending.headingText, anchor: pending.anchor) {
                Task { @MainActor [weak self] in
                    self?.jumpToHeading(pageId: pageId, heading: matched)
                }
            }
        }
        guard liveHeadingsPageId != pageId || liveHeadings != headings else { return }
        liveHeadingsPageId = pageId
        liveHeadings = headings
        if case .page(let activeId) = activeDestination, activeId == pageId {
            publishChrome(for: context, loadedPage: context.store.entry(KnowledgeAPI.getPage(id: pageId)).data)
        }
    }

    private func buildInspector(for context: NativeScreenContext, loadedPage: KnowledgePage?) -> InspectorModel {
        let effectivePage: KnowledgePage?
        let headings: [KnowledgeOutlineHeading]
        if case .page(let pageId) = activeDestination {
            effectivePage = loadedPage ?? context.store.entry(KnowledgeAPI.getPage(id: pageId)).data
            headings = currentHeadings(for: pageId, loadedPage: effectivePage)
        } else {
            effectivePage = nil
            headings = []
        }
        return KnowledgeInspectorLogic.buildInspectorModel(
            destination: activeDestination,
            loadedPage: effectivePage,
            headings: headings,
            query: context.match.query,
            generalChatId: generalChatId,
            open: inspectorOpen,
            activeTabId: inspectorTabId
        )
    }

    func publishChrome(for context: NativeScreenContext, loadedPage: KnowledgePage? = nil) {
        let inspector = buildInspector(for: context, loadedPage: loadedPage)
        switch activeDestination {
        case .home:
            context.chrome = NativeChrome(
                title: "Knowledge",
                subtitle: viewMode == .agent ? "Agent knowledge" : "Your knowledge",
                // Graph, Connect and Capture sit one row away in the explorer header and footer.
                toolbarItems: [
                    ShellToolbarItem(id: "kn.search", label: "Search", icon: "search", kind: .button),
                    ShellToolbarItem(id: "kn.new", label: "New Page", icon: "plus", kind: .button, accent: true, showsLabel: true),
                ],
                inspector: inspector
            )
        case .start(let rawKind):
            let title = switch KnowledgePageKind(normalizing: rawKind) {
            case .document: "Documents"
            case .sheet: "Sheets"
            case .deck: "Decks"
            case .design: "Designs"
            }
            context.chrome = NativeChrome(
                title: title,
                subtitle: "Knowledge",
                toolbarItems: [
                    ShellToolbarItem(id: "kn.home", label: "Home", icon: "home", kind: .button),
                    ShellToolbarItem(id: "kn.search", label: "Search", icon: "search", kind: .button),
                ],
                inspector: inspector
            )
        case .search:
            context.chrome = NativeChrome(
                title: "Search Knowledge",
                toolbarItems: [
                    ShellToolbarItem(id: "kn.home", label: "Home", icon: "home", kind: .button),
                    ShellToolbarItem(id: "kn.graph", label: "Graph", icon: "graph", kind: .button),
                    ShellToolbarItem(id: "kn.capture", label: "Capture", icon: "inbox", kind: .button),
                ],
                inspector: inspector
            )
        case .connect:
            context.chrome = NativeChrome(
                title: "Keep Notes Connected",
                subtitle: "Knowledge",
                toolbarItems: [
                    ShellToolbarItem(id: "kn.home", label: "Home", icon: "home", kind: .button),
                    ShellToolbarItem(id: "kn.graph", label: "Graph", icon: "graph", kind: .button),
                    ShellToolbarItem(id: "kn.search", label: "Search", icon: "search", kind: .button),
                ],
                inspector: inspector
            )
        case .graph:
            context.chrome = NativeChrome(
                title: "Graph View",
                subtitle: "Knowledge",
                toolbarItems: [
                    ShellToolbarItem(id: "kn.home", label: "Home", icon: "home", kind: .button),
                    ShellToolbarItem(id: "kn.connect", label: "Connect", icon: "link", kind: .button),
                    ShellToolbarItem(id: "kn.search", label: "Search", icon: "search", kind: .button),
                ],
                inspector: inspector
            )
        case .base(let id):
            let saved = bases(in: context).first { $0.id == id }
            context.chrome = NativeChrome(
                title: saved?.name.isEmpty == false ? saved!.name : "Base",
                subtitle: saved?.folder.isEmpty == false ? saved!.folder : "Knowledge Base",
                toolbarItems: [
                    ShellToolbarItem(id: "kn.home", label: "Home", icon: "home", kind: .button),
                    ShellToolbarItem(id: "kn.search", label: "Search", icon: "search", kind: .button),
                    ShellToolbarItem(id: "kn.graph", label: "Graph", icon: "graph", kind: .button),
                ],
                inspector: inspector
            )
        case .folderBase(let folder):
            context.chrome = NativeChrome(
                title: folder.isEmpty ? "All Notes" : KnowledgeShellLogic.nameOf(folder),
                subtitle: folder.isEmpty ? "Knowledge Base" : folder,
                toolbarItems: [
                    ShellToolbarItem(id: "kn.home", label: "Home", icon: "home", kind: .button),
                    ShellToolbarItem(id: "kn.search", label: "Search", icon: "search", kind: .button),
                    ShellToolbarItem(id: "kn.graph", label: "Graph", icon: "graph", kind: .button),
                ],
                inspector: inspector
            )
        case .attachment(let id):
            let att = attachments(in: context).first { $0.id == id }
            context.chrome = NativeChrome(
                title: att?.filename ?? "Attachment",
                subtitle: "attachments/",
                toolbarItems: [
                    ShellToolbarItem(id: "kn.home", label: "Home", icon: "home", kind: .button),
                    ShellToolbarItem(id: "kn.search", label: "Search", icon: "search", kind: .button),
                ],
                inspector: inspector
            )
        case .legacyWiki(let path):
            context.chrome = NativeChrome(
                title: KnowledgeShellLogic.nameOf(path),
                subtitle: "Wiki",
                inspector: inspector
            )
        case .page(let id):
            let row = rows(in: context).first(where: { $0.id == id })
            let title = loadedPage.flatMap { $0.title.isEmpty ? nil : $0.title } ?? row?.title ?? "Page"
            let path = loadedPage?.path ?? row?.path ?? ""
            let audience = loadedPage?.audience ?? row?.audience ?? .private

            let audienceIcon = switch audience {
            case .private: "lock"
            case .shared: "users"
            case .agent: "agents"
            }
            let audienceMenu: [MenuItem] = KnowledgeAudience.allCases.map { aud in
                MenuItem(
                    id: "audience:\(aud.rawValue)",
                    label: aud.rawValue.capitalized,
                    icon: aud == .private ? "lock" : (aud == .shared ? "users" : "agents"),
                    disabled: aud == .agent,
                    checked: aud == audience
                )
            }
            let moreMenu: [MenuItem] = [
                MenuItem(id: "page.open-new-tab", label: "Open in New Tab", icon: "external"),
                MenuItem(id: "page.pin", label: isPinned(id) ? "Unpin" : "Pin to Top", icon: "bookmark"),
                MenuItem(id: "sep-1", separator: true),
                MenuItem(id: "page.rename", label: "Rename\u{2026}", icon: "edit"),
                MenuItem(id: "page.move", label: "Move to\u{2026}", icon: "folder"),
                MenuItem(id: "page.duplicate", label: "Duplicate", icon: "copy"),
                MenuItem(id: "sep-2", separator: true),
                KnowledgePrintLogic.menuItem(),
                MenuItem(id: "sep-3", separator: true),
                MenuItem(id: "page.delete", label: "Delete\u{2026}", icon: "trash", destructive: true),
            ]
            context.chrome = NativeChrome(
                title: title,
                subtitle: KnowledgeShellLogic.folderDisplay(of: path),
                toolbarItems: [
                    ShellToolbarItem(
                        id: "kn.page.audience",
                        label: audience.rawValue.capitalized,
                        icon: audienceIcon,
                        kind: .menu,
                        menu: audienceMenu,
                        showsLabel: true
                    ),
                    ShellToolbarItem(id: "kn.page.copy-link", label: "Copy [[link]]", icon: "link", kind: .button),
                    ShellToolbarItem(id: "kn.page.more", label: "More", icon: "dots", kind: .menu, menu: moreMenu),
                ],
                inspector: inspector
            )
        }
    }

    func handleChromeCommand(_ command: NativeCommand, in context: NativeScreenContext) {
        switch command {
        case .inspectorVisibility(let open):
            inspectorOpen = open
            publishChrome(for: context)
            return
        case .inspectorSelectTab(let tabId):
            inspectorTabId = tabId
            inspectorOpen = true
            publishChrome(for: context)
            return
        case .inspectorAction(let tabId, let actionId, let itemId, _):
            if tabId == KnowledgeInspectorLogic.outlineTabId,
               actionId == KnowledgeInspectorLogic.jumpHeadingActionId,
               case .page(let pageId) = activeDestination,
               let itemId,
               let idx = KnowledgeInspectorLogic.parseHeadingIndex(from: itemId) {
                let headings = currentHeadings(
                    for: pageId,
                    loadedPage: context.store.entry(KnowledgeAPI.getPage(id: pageId)).data
                )
                if idx >= 0 && idx < headings.count {
                    headingJumpToken += 1
                    headingJumpRequest = KnowledgeHeadingJumpRequest(
                        token: headingJumpToken,
                        pageId: pageId,
                        heading: headings[idx]
                    )
                }
            }
            return
        case .panelEvent(let tabId, let event, let payloadJson):
            if tabId == KnowledgeInspectorLogic.chatTabId,
               event == "generalChat",
               let chatId = KnowledgeInspectorLogic.parseGeneralChatId(from: payloadJson),
               chatId != generalChatId {
                generalChatId = chatId
                publishChrome(for: context)
            }
            return
        default:
            break
        }
        guard case .toolbarAction(let itemId, let menuItemId) = command else { return }
        switch itemId {
        case "kn.home": openHome(in: context)
        case "kn.search": openSearch(in: context)
        case "kn.graph": context.navigate("/knowledge/graph")
        case "kn.connect": context.navigate("/knowledge/connect")
        case "kn.capture": sheet = .capture
        case "kn.new": createDocument(in: context)
        case "kn.page.copy-link":
            guard case .page(let id) = activeDestination else { return }
            if let page = context.store.entry(KnowledgeAPI.getPage(id: id)).data {
                copyPageWikilink(page: page, in: context)
            } else if let row = rows(in: context).first(where: { $0.id == id }) {
                copyPageWikilink(row, in: context)
            }
        case "kn.page.audience":
            guard case .page(let id) = activeDestination,
                  let menuItemId,
                  menuItemId.hasPrefix("audience:"),
                  let aud = KnowledgeAudience(rawValue: String(menuItemId.dropFirst("audience:".count))),
                  let page = context.store.entry(KnowledgeAPI.getPage(id: id)).data
            else { return }
            setPageAudience(page: page, audience: aud, in: context)
        case "kn.page.more":
            guard case .page(let id) = activeDestination, let menuItemId else { return }
            let row = rows(in: context).first(where: { $0.id == id })
                ?? context.store.entry(KnowledgeAPI.getPage(id: id)).data.map { page in
                    KnowledgePageRow(
                        id: page.id,
                        title: page.title,
                        path: page.path ?? page.title,
                        audience: page.audience,
                        properties: page.properties,
                        versionId: page.versionId,
                        kind: page.kind,
                        canvasId: page.canvasId
                    )
                }
            guard let row else { return }
            switch menuItemId {
            case "page.open-new-tab": openPage(row, in: context, newTab: true)
            case "page.pin":
                togglePin(row.id)
                publishChrome(for: context, loadedPage: context.store.entry(KnowledgeAPI.getPage(id: id)).data)
            case "page.rename": sheet = .renamePage(row)
            case "page.move": sheet = .move(target: .page(row))
            case "page.duplicate": duplicatePage(row, in: context)
            case "page.delete": sheet = .delete(target: .page(row))
            case KnowledgePrintLogic.askPersonaItemId: askPersonaForPdf(page: row, in: context)
            default:
                if let style = KnowledgePrintLogic.style(fromMenuItemId: menuItemId) {
                    printPage(id: row.id, style: style, in: context)
                }
            }
        default:
            break
        }
    }
}
