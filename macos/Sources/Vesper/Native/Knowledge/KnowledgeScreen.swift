import AppKit
import SwiftUI
import VesperCore

// MARK: - Sheet & Target Models

enum KnowledgeMoveTarget: Equatable {
    case page(KnowledgePageRow)
    case folder(path: String, name: String)

    var path: String {
        switch self {
        case .page(let row): row.path
        case .folder(let path, _): path
        }
    }

    var title: String {
        switch self {
        case .page(let row): KnowledgeShellLogic.displayTitle(for: row)
        case .folder(_, let name): name
        }
    }

    var isFolder: Bool {
        if case .folder = self { return true }
        return false
    }
}

enum KnowledgeDeleteTarget: Equatable {
    case page(KnowledgePageRow)
    case folder(path: String, name: String, pageCount: Int)
    case attachment(KnowledgeAttachment)
    case base(KnowledgeBase)
}

enum KnowledgeSheetKind: Identifiable, Equatable {
    case capture
    case vaultImport
    case folderSync
    case newFolder(parent: String)
    case newBase(folder: String)
    case renamePage(KnowledgePageRow)
    case renameFolder(path: String, name: String)
    case renameAttachment(KnowledgeAttachment)
    case move(target: KnowledgeMoveTarget)
    case delete(target: KnowledgeDeleteTarget)
    case bulkMove(rowIds: [String])
    case bulkDelete(rowIds: [String])

    var id: String {
        switch self {
        case .capture: return "capture"
        case .vaultImport: return "import"
        case .folderSync: return "folderSync"
        case .newFolder(let p): return "newFolder:\(p)"
        case .newBase(let f): return "newBase:\(f)"
        case .renamePage(let r): return "renamePage:\(r.id)"
        case .renameFolder(let p, _): return "renameFolder:\(p)"
        case .renameAttachment(let a): return "renameAttachment:\(a.id)"
        case .move(let t): return "move:\(t.isFolder ? "f" : "p"):\(t.path)"
        case .delete(let t):
            switch t {
            case .page(let r): return "deletePage:\(r.id)"
            case .folder(let p, _, _): return "deleteFolder:\(p)"
            case .attachment(let a): return "deleteAttachment:\(a.id)"
            case .base(let b): return "deleteBase:\(b.id)"
            }
        case .bulkMove(let ids): return "bulkMove:\(ids.joined(separator: ","))"
        case .bulkDelete(let ids): return "bulkDelete:\(ids.joined(separator: ","))"
        }
    }
}

// MARK: - Top-Level Screen

struct KnowledgeScreen: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.colorScheme) private var colorScheme

    @State private var controller = KnowledgeShellController()
    @State private var spaceKeyMonitor: Any?

    var body: some View {
        let treeEntry = context.store.entry(controller.treeListRequest)

        ZStack {
            Group {
                switch controller.activeDestination {
                case .home:
                    KnowledgeHomeView(controller: controller, startKind: nil)
                case .start(let kind):
                    KnowledgeHomeView(controller: controller, startKind: KnowledgePageKind(normalizing: kind))
                case .search:
                    KnowledgeSearchView(controller: controller)
                case .connect:
                    KnowledgeConnectView(controller: controller)
                case .graph:
                    KnowledgeGraphScreenSlot()
                case .base(let baseId):
                    KnowledgeBaseView(controller: controller, baseId: baseId, folderPath: nil)
                        .id("base:\(baseId)")
                case .folderBase(let folder):
                    KnowledgeBaseView(controller: controller, baseId: nil, folderPath: folder)
                        .id("folderBase:\(folder)")
                case .page(let pageId):
                    KnowledgePageView(controller: controller, pageId: pageId)
                        .id(pageId)
                case .attachment(let attachmentId):
                    attachmentDestinationView(id: attachmentId)
                        .id(attachmentId)
                case .legacyWiki(let wikiPath):
                    legacyResolutionView(path: wikiPath)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)

            if controller.quickSwitcherOpen {
                KnowledgeQuickSwitcherView(controller: controller) {
                    controller.quickSwitcherOpen = false
                }
                .transition(.opacity)
                .zIndex(200)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onReceive(NotificationCenter.default.publisher(for: .vesperOpenKnowledgeQuickSwitcher)) { note in
            guard context.isActiveTab else { return }
            if let targetWindow = note.object as? NSWindow, targetWindow !== context.window()?.window {
                return
            }
            controller.quickSwitcherOpen.toggle()
        }
        .onReceive(NotificationCenter.default.publisher(for: .vesperDismissKnowledgeQuickSwitcher)) { note in
            guard controller.quickSwitcherOpen else { return }
            if let targetWindow = note.object as? NSWindow, targetWindow !== context.window()?.window {
                return
            }
            controller.quickSwitcherOpen = false
        }
        .onChange(of: theme, initial: true) { _, next in
            controller.theme = next
        }
        .onChange(of: colorScheme, initial: true) { _, next in
            controller.colorScheme = next
        }
        .onChange(of: context.match, initial: true) { _, match in
            controller.selectedInlineEmbed = nil
            controller.selectedPageEmbeds = []
            controller.applyMatch(match, in: context)
        }
        .task(id: controller.treeListRequest.key) {
            context.store.load(controller.treeListRequest)
            context.store.load(KnowledgeShellController.attachmentsRequest)
            context.store.load(KnowledgeShellController.basesRequest)
            context.store.load(controller.headingsRequest)
            context.store.load(KnowledgeShellController.slideStartersRequest)
        }
        .task(id: "\(controller.viewMode.rawValue)|\(treeEntry.updatedAt?.timeIntervalSince1970 ?? 0)") {
            await controller.loadFullTreeIfNeeded(in: context)
        }
        .onChange(of: controller.viewMode) { oldMode, newMode in
            let oldReq = KnowledgeAPI.listPages(
                audience: oldMode == .agent ? .agent : nil,
                includeAgent: oldMode == .agent,
                limit: 200,
                offset: 0
            )
            context.store.stopObserving(oldReq.key)
            context.store.observe(controller.treeListRequest)
            context.store.load(controller.treeListRequest)
            context.store.load(controller.headingsRequest)
            controller.publishChrome(for: context)
        }
        .onAppear {
            controller.theme = theme
            controller.colorScheme = colorScheme
            context.store.observe(controller.treeListRequest)
            context.store.observe(KnowledgeShellController.attachmentsRequest)
            context.store.observe(KnowledgeShellController.basesRequest)
            context.store.observe(KnowledgeShellController.folderSyncsRequest)
            context.store.load(KnowledgeShellController.folderSyncsRequest)
            installSpaceQuickLookMonitor()
            context.sidebarView = AnyView(KnowledgeSidebarHost(context: context, controller: controller))
            context.inspectorView = { tabId in
                if tabId == KnowledgeInspectorLogic.chatTabId {
                    return AnyView(
                        KnowledgeChatInspectorView(controller: controller)
                            .environment(context)
                            .environment(\.vesperTheme, controller.theme)
                            .environment(\.colorScheme, controller.colorScheme)
                    )
                }
                if tabId == KnowledgeInspectorLogic.relatedTabId,
                   case .page(let pageId) = controller.activeDestination {
                    return AnyView(
                        RelatedContextInspectorView(kind: "page", sourceId: pageId)
                            .id("related:\(pageId)")
                            .environment(context)
                            .environment(\.vesperTheme, controller.theme)
                            .environment(\.colorScheme, controller.colorScheme)
                    )
                }
                guard let tab = KnowledgeSidePanelsView.Tab(inspectorTabId: tabId) else { return nil }
                return AnyView(KnowledgeInspectorHost(context: context, controller: controller, tab: tab))
            }
            context.onCommand = { command in
                controller.handleChromeCommand(command, in: context)
            }
            controller.publishChrome(for: context)
        }
        .onDisappear {
            removeSpaceQuickLookMonitor()
            context.store.stopObserving(controller.treeListRequest.key)
            context.store.stopObserving(KnowledgeShellController.attachmentsRequest.key)
            context.store.stopObserving(KnowledgeShellController.basesRequest.key)
            context.store.stopObserving(KnowledgeShellController.folderSyncsRequest.key)
            context.sidebarView = nil
            context.inspectorView = nil
            context.onCommand = nil
        }
        .sheet(item: $controller.sheet) { sheetKind in
            sheetView(for: sheetKind)
                .environment(context)
                .environment(\.vesperTheme, theme)
                .environment(\.colorScheme, colorScheme)
        }
    }

    private func installSpaceQuickLookMonitor() {
        removeSpaceQuickLookMonitor()
        spaceKeyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
            guard context.isActiveTab,
                  let window = context.window()?.window,
                  event.window === window,
                  window.isKeyWindow,
                  window.attachedSheet == nil,
                  controller.sheet == nil,
                  controller.inlineRenameRowId == nil,
                  !controller.quickSwitcherOpen else {
                return event
            }
            // Spacebar with no modifiers triggers Quick Look when focus is not inside an editable text field or control.
            guard event.keyCode == 49,
                  event.modifierFlags.intersection(.deviceIndependentFlagsMask).isEmpty else {
                return event
            }
            if let responder = window.firstResponder,
               responder is NSText || responder is NSButton || responder is NSPopUpButton {
                return event
            }
            if controller.toggleQuickLookForCurrentSelection(in: context) {
                return nil
            }
            return event
        }
    }

    private func removeSpaceQuickLookMonitor() {
        if let spaceKeyMonitor {
            NSEvent.removeMonitor(spaceKeyMonitor)
            self.spaceKeyMonitor = nil
        }
    }

    @ViewBuilder
    private func attachmentDestinationView(id: String) -> some View {
        let entry = context.store.entry(KnowledgeShellController.attachmentsRequest)
        if let attachment = entry.data?.attachments.first(where: { $0.id == id }) {
            KnowledgeAttachmentDetailView(
                attachment: attachment,
                onRename: { att in controller.sheet = .renameAttachment(att) },
                onDelete: { att in controller.sheet = .delete(target: .attachment(att)) }
            )
            .onAppear {
                controller.publishChrome(for: context)
            }
        } else if entry.data == nil && entry.error == nil {
            VStack(spacing: 10) {
                ProgressView().controlSize(.small)
                Text("Loading attachment\u{2026}")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            QueryErrorView(message: "This attachment isn\u{2019}t available.") {
                controller.refreshAll(in: context)
            }
        }
    }

    @ViewBuilder
    private func legacyResolutionView(path: String) -> some View {
        Group {
            if let error = controller.legacyResolutionError {
                QueryErrorView(message: error) {
                    Task { await controller.resolveLegacyWiki(path: path, in: context) }
                }
            } else {
                VStack(spacing: 10) {
                    ProgressView().controlSize(.small)
                    Text("Opening wiki page\u{2026}")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .task(id: path) {
            await controller.resolveLegacyWiki(path: path, in: context)
        }
    }

    @ViewBuilder
    private func sheetView(for kind: KnowledgeSheetKind) -> some View {
        switch kind {
        case .capture:
            KnowledgeCaptureSheet(controller: controller)
        case .vaultImport:
            KnowledgeImportSheet(controller: controller)
        case .folderSync:
            KnowledgeFolderSyncSheet()
        case .newFolder(let parent):
            KnowledgeNewFolderSheet(controller: controller, parent: parent)
        case .newBase(let folder):
            KnowledgeBaseFormSheet(
                initialName: folder.isEmpty ? "" : "\(KnowledgeShellLogic.nameOf(folder)) Base",
                initialFolder: folder,
                initialViewType: .table,
                initialGroupBy: "",
                initialSpec: nil
            ) { created in
                controller.sheet = nil
                context.store.invalidate(KnowledgeBasesAPI.invalidation)
                _ = await context.store.refetch(KnowledgeShellController.basesRequest)
                controller.openBase(id: created.id, in: context)
            }
        case .renamePage(let row):
            KnowledgeRenameSheet(
                title: "Rename \u{201C}\(row.title)\u{201D}",
                initialName: row.title
            ) { newName in
                try await controller.renamePage(row, to: newName, in: context)
            }
        case .renameFolder(let path, let name):
            KnowledgeRenameSheet(
                title: "Rename \u{201C}\(name)\u{201D}",
                initialName: name
            ) { newName in
                try await controller.renameFolder(path, to: newName, in: context)
            }
        case .renameAttachment(let att):
            KnowledgeRenameSheet(
                title: "Rename \u{201C}\(att.filename)\u{201D}",
                initialName: att.filename
            ) { newName in
                try await controller.renameAttachment(att, to: newName, in: context)
            }
        case .move(let target):
            KnowledgeMoveSheet(
                controller: controller,
                title: "Move \u{201C}\(target.title)\u{201D}",
                sourcePath: target.path,
                isFolder: target.isFolder
            ) { folder in
                switch target {
                case .page(let row): try await controller.movePage(row, toFolder: folder, in: context)
                case .folder(let path, _): try await controller.moveFolder(path, toFolder: folder, in: context)
                }
            }
        case .delete(let target):
            KnowledgeDeleteSheet(target: target) {
                switch target {
                case .page(let row): try await controller.deletePage(row, in: context)
                case .folder(let path, _, _): try await controller.deleteFolder(path, in: context)
                case .attachment(let att): try await controller.deleteAttachment(att, in: context)
                case .base(let base): try await controller.deleteBase(base, in: context)
                }
            }
        case .bulkMove(let rowIds):
            KnowledgeMoveSheet(
                controller: controller,
                title: "Move \(rowIds.count) items",
                sourcePath: "",
                isFolder: false
            ) { folder in
                try await controller.bulkMove(rowIds: rowIds, toFolder: folder, in: context)
            }
        case .bulkDelete(let rowIds):
            let plan = KnowledgeShellLogic.minimalDeletePlan(selectedRowIds: Set(rowIds), allPages: controller.rows(in: context))
            KnowledgeBulkDeleteSheet(itemCount: rowIds.count, affectedPageCount: Int(plan.affectedPageCount)) {
                try await controller.bulkDelete(rowIds: rowIds, in: context)
            }
        }
    }
}

// MARK: - Knowledge Page Host (Seam for LAZYAGENTS-287 & LAZYAGENTS-288)

private struct KnowledgePageView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    let controller: KnowledgeShellController
    let pageId: String

    private var request: APIRequest<KnowledgePage> {
        KnowledgeAPI.getPage(id: pageId)
    }

    var body: some View {
        let entry = context.store.entry(request)

        Group {
            if let page = entry.data {
                VStack(spacing: 0) {
                    if KnowledgeInboxLogic.isInboxPage(path: page.path) {
                        KnowledgeInboxFilingBar(page: page)
                            .id("inbox-bar:\(page.id)")
                        Divider().overlay(theme.palette.border)
                    }
                    KnowledgePageEditorSlot(
                        page: page,
                        query: context.match.query,
                        headingJumpRequest: controller.headingJumpRequest,
                        onHeadingsChange: { headings in
                            controller.updateLiveHeadings(pageId: page.id, headings: headings, in: context)
                        },
                        onRegisterSave: { save in
                            controller.registerEditorSave(pageId: page.id, save: save)
                        },
                        onMoveToPersonal: page.audience == .agent ? {
                            controller.setPageAudience(page: page, audience: .private, in: context)
                        } : nil,
                        onSelectedEmbedChange: { selected, allEmbeds in
                            controller.selectedInlineEmbed = selected
                            controller.selectedPageEmbeds = allEmbeds
                        }
                    )
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if let error = entry.error {
                QueryErrorView(message: "This page isn\u{2019}t available: \(error.userMessage)") {
                    Task { _ = await context.store.refetch(request) }
                }
            } else {
                VStack(alignment: .leading, spacing: 14) {
                    SkeletonBar(height: 28).frame(maxWidth: 320)
                    SkeletonBar(height: 16)
                    SkeletonBar(height: 16).frame(maxWidth: 520)
                    Spacer()
                }
                .padding(32)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            }
        }
        .task(id: pageId) {
            context.store.load(request)
        }
        .onChange(of: entry.data, initial: true) { _, page in
            if let page {
                controller.syncLoadedPage(page, in: context)
            }
        }
        .onAppear {
            context.store.observe(request)
        }
        .onDisappear {
            context.store.stopObserving(request.key)
        }
    }
}
