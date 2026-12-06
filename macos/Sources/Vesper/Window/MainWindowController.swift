import AppKit
import Quartz
import QuartzCore
import SwiftUI
import VesperCore
import WebKit

/// `NSSplitViewController` subclass that coordinates sidebar toggles with `SplitAnimationCoordinator`
/// and a crisp 220ms ease-out curve so TextKit 2 reflows defer until the slide settles.
@MainActor
final class VesperSplitViewController: NSSplitViewController {
    static let transitionDuration: TimeInterval = 0.22

    override func viewDidLoad() {
        super.viewDidLoad()
        view.wantsLayer = true
    }

    override func toggleSidebar(_ sender: Any?) {
        guard let sidebar = splitViewItems.first(where: { $0.behavior == .sidebar }) else {
            super.toggleSidebar(sender)
            return
        }
        let targetCollapsed = !sidebar.isCollapsed
        let windowId = SplitAnimationCoordinator.shared.beginAnimation(for: view.window)
        NSAnimationContext.runAnimationGroup({ context in
            context.duration = Self.transitionDuration
            context.timingFunction = CAMediaTimingFunction(name: .easeOut)
            context.allowsImplicitAnimation = true
            sidebar.animator().isCollapsed = targetCollapsed
        }, completionHandler: {
            Task { @MainActor in
                SplitAnimationCoordinator.shared.endAnimation(windowId: windowId)
            }
        })
    }
}

/// A window: Mail-style split view (native sidebar + web content) and unified toolbar. In the
/// separate layout it holds one tab (and the system groups windows into tabs); in the compact
/// layout it holds several tabs, drawn in its toolbar, and shows the active one.
@MainActor
final class MainWindowController: NSWindowController, NSWindowDelegate, NSToolbarItemValidation {
    static let tabbingIdentifier = "vesper"
    static let defaultSize = NSSize(width: 1280, height: 840)
    static let minSize = NSSize(width: 760, height: 540)

    let app: AppModel
    /// Compact layout: several tabs in this window, drawn by us in the toolbar.
    let compact: Bool
    let tabs = TabsModel()
    let split: NSSplitViewController = VesperSplitViewController()
    let toastStore = ToastStore()
    private let container = TabContainerController()
    private var rootController: WindowRootController?
    private var sidebarItem: NSSplitViewItem?
    private var inspectorItem: NSSplitViewItem?
    private var inspectorController: InspectorViewController?
    private var inspectorCollapseObservation: NSKeyValueObservation?
    private var inspectorSyncDepth = 0
    private var isSyncingInspector: Bool { inspectorSyncDepth > 0 }
    private var lastObservedInspectorTab: ObjectIdentifier?
    private var lastInspectorWidthClass: InspectorWidth?
    private var isAnimatingPinnedWidth = false
    /// Set while the sidebar is folded because the page asked (theater mode), so only that fold is undone.
    private var sidebarFoldedForPage = false
    private var toolbarController: ToolbarController?
    private var lastContent: WebContentController
    /// Binary split-pane tiling state for this window (1–4 panes).
    private var paneLayout: SplitPaneLayout<UUID>
    /// Set when the layout switch emptied and closed this window.
    private(set) var retired = false

    /// The active tab. Everything that used to be "the window's page" goes through it.
    var content: WebContentController { tabs.list.active ?? lastContent }
    var isSplitActive: Bool { paneLayout.isSplit }
    var isSplitZoomed: Bool { paneLayout.zoomedPaneId != nil }
    var canSplitPane: Bool { kind == .vesper && paneLayout.canSplit }
    var state: ShellState { content.state }
    var kind: WindowKind { content.kind }
    var hasSidebar: Bool { sidebarItem != nil }
    var isSidebarCollapsed: Bool { sidebarItem?.isCollapsed ?? false }
    var hasInspector: Bool { inspectorItem != nil }
    var isInspectorCollapsed: Bool { inspectorItem?.isCollapsed ?? true }
    var inspectorDividerIndex: Int { InspectorLogic.inspectorDividerIndex(hasSidebar: hasSidebar) }
    var currentURLString: String? { content.currentURLString }

    /// ⌥⌘F: open the native floating command palette anchored to this window.
    func focusSearch() {
        openCommandPalette(CommandPaletteRequest(scope: .all))
    }

    var isFindBarVisible: Bool { container.findBar.isVisible }
    var hasFindQuery: Bool { container.findBar.hasQuery }

    func showFindBar(initialQuery: String? = nil) {
        container.updateFindTarget(content.findTarget)
        container.findBar.present(initialQuery: initialQuery)
    }

    func findNext() {
        container.updateFindTarget(content.findTarget)
        container.findBar.findNext()
    }

    func findPrevious() {
        container.updateFindTarget(content.findTarget)
        container.findBar.findPrevious()
    }

    func useSelectionForFind() {
        if let target = content.webView {
            Task { @MainActor [weak self, weak target] in
                guard let self, let target, self.content.webView === target else { return }
                let raw = (try? await target.callAsyncJavaScript(
                    "return window.getSelection()?.toString() ?? ''",
                    arguments: [:], in: nil, contentWorld: .page
                )) as? String
                guard let normalized = FindLogic.normalizeSelection(raw) else { return }
                self.publishFindPasteboard(normalized)
                self.showFindBar(initialQuery: normalized)
            }
            return
        }
        if let textView = window?.firstResponder as? NSTextView,
           let normalized = FindLogic.extractSelectedText(from: textView.string, utf16Range: textView.selectedRange()) {
            publishFindPasteboard(normalized)
            showFindBar(initialQuery: normalized)
        }
    }

    private func publishFindPasteboard(_ text: String) {
        let pb = NSPasteboard(name: .find)
        pb.clearContents()
        pb.setString(text, forType: .string)
    }

    init(app: AppModel, compact: Bool, tabs initial: [WebContentController], activeIndex: Int = 0) {
        precondition(!initial.isEmpty)
        self.app = app
        self.compact = compact
        let initialActive = initial[min(max(activeIndex, 0), initial.count - 1)]
        self.lastContent = initialActive
        self.paneLayout = SplitPaneLayout(content: initialActive.tabId)
        let firstKind = initial[0].kind

        let window = NSWindow(contentRect: NSRect(origin: .zero, size: Self.defaultSize),
                              styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
                              backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.isRestorable = false
        window.minSize = Self.minSize
        window.tabbingIdentifier = Self.tabbingIdentifier
        window.tabbingMode = compact ? .disallowed : .preferred
        window.toolbarStyle = .unified
        window.title = firstKind == .vesper ? "Vesper" : "Playground"
        if compact { window.titleVisibility = .hidden }
        super.init(window: window)
        window.delegate = self

        let hasNativeChrome = compact || firstKind == .vesper
        if hasNativeChrome {
            let sidebar = NSHostingController(rootView: SidebarHost(
                tabs: tabs,
                send: { [weak self] in self?.send($0) },
                openInNewTab: { [weak self] path in self?.openInMain(path: path, newTab: true) }
            ))
            sidebar.sizingOptions = []
            sidebar.view.wantsLayer = true
            let item = NSSplitViewItem(sidebarWithViewController: sidebar)
            item.allowsFullHeightLayout = true
            item.minimumThickness = 185
            item.maximumThickness = 400
            item.canCollapse = true
            split.addSplitViewItem(item)
            sidebarItem = item
        }
        let contentItem = NSSplitViewItem(viewController: container)
        contentItem.minimumThickness = 380
        split.addSplitViewItem(contentItem)

        if hasNativeChrome {
            let inspector = InspectorViewController(
                app: app,
                tabs: tabs,
                ownerWindow: { [weak self] in self },
                send: { [weak self] in self?.send($0) },
                navigate: { [weak self] path, newTab in self?.openInMain(path: path, newTab: newTab) },
                openPlayground: { [weak self] url in self?.app.openPlayground(url: url, nextTo: self?.window) },
                onPopOutChanged: { [weak self] poppedOut in self?.inspectorPopOutChanged(poppedOut) },
                onClose: { [weak self] in self?.closeInspector() },
                onPanelEvent: { [weak self] tabId, event, payloadJson in self?.handlePanelEvent(tabId: tabId, event: event, payloadJson: payloadJson) }
            )
            if let conn = app.connection { inspector.connect(conn) }
            let inspItem = NSSplitViewItem(inspectorWithViewController: inspector)
            inspItem.allowsFullHeightLayout = true
            inspItem.minimumThickness = 280
            inspItem.maximumThickness = 640
            inspItem.canCollapse = true
            inspItem.isCollapsed = true
            // AppKit requires the inspector split item to be the final item in NSSplitViewController.
            split.addSplitViewItem(inspItem)
            inspectorItem = inspItem
            inspectorController = inspector

            inspectorCollapseObservation = inspItem.observe(\.isCollapsed, options: [.new]) { [weak self] _, change in
                // Take the Sendable Bool from the change rather than capturing the (non-Sendable) split item.
                let newCollapsed = change.newValue
                MainActor.assumeIsolated {
                    guard let self, !self.isSyncingInspector else { return }
                    guard let collapsed = newCollapsed ?? self.inspectorItem?.isCollapsed else { return }
                    let model = self.state.inspector
                    let poppedOut = self.inspectorController?.isPoppedOut == true
                    guard InspectorLogic.handlesToggleNatively(model: model, poppedOut: poppedOut) else { return }
                    let actualOpen = !collapsed
                    let expectedOpen = InspectorLogic.shouldShowNativeInspector(model: model, poppedOut: poppedOut)
                    if actualOpen != expectedOpen {
                        self.send(.inspectorVisibility(open: actualOpen))
                    }
                }
            }
        }

        let root = WindowRootController(split: split)
        root.installRail(
            tabs: tabs,
            isInspectorPoppedOut: { [weak self] in self?.inspectorController?.isPoppedOut ?? false },
            send: { [weak self] in self?.handleRailCommand($0) },
            openExternal: { [weak self] in self?.openExternalURL($0) },
            services: { [weak app] in app?.system }
        )
        root.installToasts(store: toastStore)
        root.installPerfHUD()
        root.installConnectingPill(app: app)
        root.onToggleSidebar = { [weak self] sender in self?.split.toggleSidebar(sender) }
        root.onToggleInspector = { [weak self] sender in self?.toggleInspector(sender) }
        root.canToggleSidebar = { [weak self] in self?.hasSidebar == true }
        root.canToggleInspector = { [weak self] in self?.hasInspector == true && self?.kind == .vesper }
        rootController = root

        window.contentViewController = root
        _ = root.view
        window.setContentSize(Self.defaultSize)
        window.center()

        for tab in initial {
            attachTab(tab)
            tabs.list.insert(tab, select: false)
        }
        tabs.list.select(activeIndex)
        container.onFocusPane = { [weak self] paneId in self?.focusPane(id: paneId) }
        container.onRatioChange = { [weak self] splitId, ratio in self?.updateSplitRatio(splitId: splitId, ratio: ratio) }
        container.show(content)
        container.updateFindTarget(content.findTarget)
        container.findBar.onDismiss = { [weak self] in
            guard let self else { return }
            self.window?.makeFirstResponder(self.content.focusView)
        }

        if hasNativeChrome {
            toolbarController = ToolbarController(owner: self)
            window.toolbar = toolbarController?.toolbar
            track({ [weak self] in self?.state.pageMode }) { [weak self] mode in self?.applyPageMode(mode) }
            track({ [weak self] in (self?.content.displayTitle, self?.state.subtitle) }) { [weak self] title, subtitle in
                guard let self, let title else { return }
                self.window?.title = title
                self.window?.subtitle = self.compact ? "" : (subtitle ?? "")
            }
            track({ [weak self] in (self?.tabs.list.active.map { ObjectIdentifier($0) }, self?.state.inspector) }) { [weak self] tabId, model in
                self?.syncInspectorVisibility(tabId: tabId, model: model)
            }
            track({ [weak self] in self?.state.sidebarHidden ?? false }) { [weak self] hidden in
                self?.syncSidebarHidden(hidden)
            }
        }
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    // MARK: Commands

    func send(_ command: NativeCommand) {
        content.dispatch(command)
    }

    /// True while `tab` is currently displayed on screen in this window (active tab or split pane).
    func isTabVisible(_ tab: WebContentController) -> Bool {
        container.isVisible(tab)
    }

    /// A tab switched between its web view and a native screen: the find bar follows the active one.
    func findTargetChanged(_ tab: WebContentController) {
        guard tab === content else { return }
        container.updateFindTarget(tab.findTarget)
    }

    @objc func toggleInspector(_ sender: Any?) {
        guard hasInspector, kind == .vesper else { return }
        if inspectorController?.isPoppedOut == true {
            inspectorController?.togglePopOut()
            return
        }
        if InspectorLogic.handlesToggleNatively(model: state.inspector, poppedOut: false) {
            let targetCollapsed = !isInspectorCollapsed
            let widthClass = InspectorLogic.activeTab(in: state.inspector)?.width ?? .regular
            let applyDesired = !targetCollapsed && widthClass != lastInspectorWidthClass
            if applyDesired {
                lastInspectorWidthClass = widthClass
            }
            animateInspector(collapsed: targetCollapsed, widthClass: widthClass, applyDesiredWidth: applyDesired)
            send(.inspectorVisibility(open: !targetCollapsed))
            if !targetCollapsed {
                app.browser.scheduleAutoFollowSync()
            }
        } else {
            send(.command(.toggleCompanion))
        }
    }

    func closeInspector() {
        guard hasInspector, kind == .vesper else { return }
        if inspectorController?.isPoppedOut == true {
            inspectorController?.togglePopOut()
            return
        }
        guard !isInspectorCollapsed else { return }
        if InspectorLogic.handlesToggleNatively(model: state.inspector, poppedOut: false) {
            animateInspector(collapsed: true)
            send(.inspectorVisibility(open: false))
        } else {
            send(.command(.toggleCompanion))
        }
    }

    func validateToolbarItem(_ item: NSToolbarItem) -> Bool {
        if item.itemIdentifier == .toggleInspector {
            return kind == .vesper && hasInspector
        }
        return true
    }

    private func handleRailCommand(_ command: NativeCommand) {
        guard case .railAction(let itemId, let menuItemId) = command else {
            send(command)
            return
        }
        guard let action = RailLogic.resolveAction(
            itemId: itemId,
            menuItemId: menuItemId,
            reviewURL: { [weak app] id in app?.system.nativeRail.reviewURL(for: id) }
        ) else {
            send(command)
            return
        }
        switch action {
        case .dockTab(let tabId):
            if let model = state.inspector,
               let targetTab = model.tabs.first(where: { $0.id == tabId }),
               targetTab.kind != .web {
                if inspectorController?.isPoppedOut == true {
                    inspectorController?.bringPopoutToFront()
                    send(.inspectorSelectTab(tabId: tabId))
                    return
                }
                let currentlyOpen = InspectorLogic.shouldShowNativeInspector(model: model, poppedOut: false)
                if !currentlyOpen {
                    let widthClass = targetTab.width ?? .regular
                    let applyDesired = widthClass != lastInspectorWidthClass
                    if applyDesired {
                        lastInspectorWidthClass = widthClass
                    }
                    animateInspector(collapsed: false, widthClass: widthClass, applyDesiredWidth: applyDesired)
                    send(.inspectorSelectTab(tabId: tabId))
                    send(.inspectorVisibility(open: true))
                    return
                }
                if tabId == InspectorLogic.activeTab(in: model)?.id {
                    animateInspector(collapsed: true)
                    send(.inspectorVisibility(open: false))
                    return
                }
                send(.inspectorSelectTab(tabId: tabId))
                return
            }
            send(command)
        case .openSettings(let destination):
            if let destination {
                app.aux.openSettings(destination: destination)
            } else {
                app.aux.openSettings()
            }
        case .openExternalURL(let url):
            openExternalURL(url)
        case .refreshReviews:
            app.system.nativeRail.refreshReviews()
        case .clearReviews:
            app.system.nativeRail.clearVisibleReviews()
        case .dismissReview(let id):
            app.system.nativeRail.dismissReview(id: id)
        case .restoreReviews:
            app.system.nativeRail.restoreDismissedReviews()
        case .toggleReviewPref(let key):
            app.system.nativeRail.toggleReviewPref(key)
        case .navigate(let path):
            send(.navigate(path: path))
        }
    }

    private func handlePanelEvent(tabId: String, event: String, payloadJson: String?) {
        let cmd = NativeCommand.panelEvent(tabId: tabId, event: event, payloadJson: payloadJson)
        if event == "composerDrop" {
            for tab in tabs.list.items where tab.kind == .vesper {
                tab.dispatch(cmd)
            }
            return
        }
        content.dispatch(cmd)
    }

    private func openInMain(path: String, newTab: Bool) {
        guard path.hasPrefix("/"), !path.hasPrefix("//") else { return }
        if app.handleSettingsPath(path, from: window) { return }
        if newTab || kind != .vesper {
            app.openVesperTab(path: path, nextTo: window)
        } else {
            content.navigate(path: path)
            window?.makeKeyAndOrderFront(nil)
        }
    }

    private func inspectorPopOutChanged(_ poppedOut: Bool) {
        syncInspectorVisibility(tabId: tabs.list.active.map { ObjectIdentifier($0) }, model: state.inspector)
        if !poppedOut && InspectorLogic.handlesToggleNatively(model: state.inspector, poppedOut: false) {
            send(.inspectorVisibility(open: true))
        }
    }

    /// Runs an AppKit split-view animation with a crisp ease-out curve while telling
    /// `SplitAnimationCoordinator` to defer per-frame TextKit 2 reflows until the slide settles.
    private func animateSplitTransition(
        duration: TimeInterval = VesperSplitViewController.transitionDuration,
        changes: () -> Void,
        completion: (@MainActor () -> Void)? = nil
    ) {
        let windowId = SplitAnimationCoordinator.shared.beginAnimation(for: window)
        NSAnimationContext.runAnimationGroup({ context in
            context.duration = duration
            context.timingFunction = CAMediaTimingFunction(name: .easeOut)
            context.allowsImplicitAnimation = true
            changes()
        }, completionHandler: {
            Task { @MainActor in
                SplitAnimationCoordinator.shared.endAnimation(windowId: windowId)
                completion?()
            }
        })
    }

    /// Folds the sidebar while the active tab's page asks for the whole window, and unfolds it after,
    /// unless the person folded it themselves: a sidebar that was already folded stays folded.
    private func syncSidebarHidden(_ hidden: Bool) {
        guard let item = sidebarItem else { return }
        if hidden {
            guard !item.isCollapsed else { return }
            sidebarFoldedForPage = true
            animateSplitTransition {
                item.animator().isCollapsed = true
            }
        } else if sidebarFoldedForPage {
            sidebarFoldedForPage = false
            guard item.isCollapsed else { return }
            animateSplitTransition {
                item.animator().isCollapsed = false
            }
        }
    }

    private func syncInspectorVisibility(tabId: ObjectIdentifier?, model: InspectorModel?) {
        guard let item = inspectorItem else { return }
        let active = InspectorLogic.activeTab(in: model)
        let widthClass = active?.width ?? .regular
        let thickness = InspectorLogic.thickness(for: active?.width)

        let wantOpen = InspectorLogic.shouldShowNativeInspector(model: model, poppedOut: inspectorController?.isPoppedOut == true)
        let targetCollapsed = !wantOpen
        let tabSwitched = tabId != lastObservedInspectorTab
        lastObservedInspectorTab = tabId

        let wasCollapsed = item.isCollapsed
        let widthChanged = widthClass != lastInspectorWidthClass
        if wantOpen && widthChanged {
            lastInspectorWidthClass = widthClass
        }

        if item.isCollapsed != targetCollapsed {
            if tabSwitched {
                isAnimatingPinnedWidth = false
                item.minimumThickness = CGFloat(thickness.min)
                item.maximumThickness = CGFloat(thickness.max)
                inspectorSyncDepth += 1
                item.isCollapsed = targetCollapsed
                inspectorSyncDepth -= 1
                if wantOpen && widthChanged {
                    applyInspectorWidth(widthClass, animated: false)
                }
            } else {
                animateInspector(collapsed: targetCollapsed, widthClass: widthClass, applyDesiredWidth: wantOpen && widthChanged)
            }
        } else if !isAnimatingPinnedWidth || widthChanged {
            isAnimatingPinnedWidth = false
            item.minimumThickness = CGFloat(thickness.min)
            item.maximumThickness = CGFloat(thickness.max)
            if wantOpen && (wasCollapsed || widthChanged) {
                applyInspectorWidth(widthClass, animated: !tabSwitched)
            }
        }
    }

    private func desiredInspectorWidth(for widthClass: InspectorWidth?) -> CGFloat {
        let splitWidth = split.splitView.bounds.width
        let thickness = InspectorLogic.thickness(for: widthClass)
        guard splitWidth > 0 else { return CGFloat(thickness.preferred) }
        let sidebarWidth = (hasSidebar && sidebarItem?.isCollapsed == false) ? (sidebarItem?.viewController.view.frame.width ?? 0) : 0
        let dividerCount = CGFloat((hasSidebar ? 1 : 0) + 1)
        let available = Double(splitWidth - sidebarWidth - dividerCount * split.splitView.dividerThickness)
        return CGFloat(InspectorLogic.desiredWidth(for: widthClass, availableWidth: available))
    }

    private func applyInspectorWidth(_ widthClass: InspectorWidth?, animated: Bool) {
        guard let item = inspectorItem, !item.isCollapsed else { return }
        let divider = inspectorDividerIndex
        guard split.splitView.arrangedSubviews.count > divider + 1 else { return }
        let splitWidth = split.splitView.bounds.width
        guard splitWidth > 0 else { return }
        let desired = desiredInspectorWidth(for: widthClass)
        let dividerPos = splitWidth - desired - split.splitView.dividerThickness
        if animated {
            animateSplitTransition {
                split.splitView.animator().setPosition(dividerPos, ofDividerAt: divider)
            }
        } else {
            split.splitView.setPosition(dividerPos, ofDividerAt: divider)
        }
    }

    private func animateInspector(collapsed: Bool, widthClass: InspectorWidth? = nil, applyDesiredWidth: Bool = false) {
        guard let item = inspectorItem, item.isCollapsed != collapsed else { return }
        let effectiveWidth = widthClass ?? InspectorLogic.activeTab(in: state.inspector)?.width
        let thickness = InspectorLogic.thickness(for: effectiveWidth)
        let pinnedForAnimation = !collapsed && applyDesiredWidth && split.splitView.bounds.width > 0
        if pinnedForAnimation {
            let desired = desiredInspectorWidth(for: effectiveWidth)
            isAnimatingPinnedWidth = true
            item.minimumThickness = desired
            item.maximumThickness = desired
        } else {
            isAnimatingPinnedWidth = false
            item.minimumThickness = CGFloat(thickness.min)
            item.maximumThickness = CGFloat(thickness.max)
        }
        inspectorSyncDepth += 1
        animateSplitTransition(changes: {
            item.animator().isCollapsed = collapsed
        }, completion: { [weak self, effectiveWidth, pinnedForAnimation] in
            guard let self else { return }
            if pinnedForAnimation, self.isAnimatingPinnedWidth, let insp = self.inspectorItem {
                self.isAnimatingPinnedWidth = false
                let activeWidth = InspectorLogic.activeTab(in: self.state.inspector)?.width ?? effectiveWidth
                let current = InspectorLogic.thickness(for: activeWidth)
                insp.minimumThickness = CGFloat(current.min)
                insp.maximumThickness = CGFloat(current.max)
            }
            self.inspectorSyncDepth = max(0, self.inspectorSyncDepth - 1)
        })
    }

    private func attachTab(_ tab: WebContentController) {
        tab.host = self
    }

    // MARK: Window overlays

    /// A toast a native screen shows; its action, dismissal or timeout comes back to `onEvent`.
    func showNativeToast(_ toast: ToastItemModel, onEvent: @escaping @MainActor (ToastEventKind) -> Void) {
        toastStore.show(toast, onEvent: onEvent)
    }

    func showShortcuts() {
        app.aux.showShortcuts()
    }

    func openCommandPalette(_ request: CommandPaletteRequest?) {
        app.aux.openCommandPalette(request: request, from: self)
    }

    func closeCommandPalette() {
        app.aux.closeCommandPalette()
    }

    func showQuickLook(items: [QuickLookItem], index: Int?) {
        app.aux.previewQuickLook(items: items, index: index, from: window)
    }

    func toggleQuickLook(items: [QuickLookItem], index: Int?) {
        app.aux.toggleQuickLook(items: items, index: index, from: window)
    }

    func openCustomAppWindow(slug: String) {
        app.aux.openCustomAppWindow(slug: slug)
    }

    // MARK: QLPreviewPanelController

    nonisolated override func acceptsPreviewPanelControl(_ panel: QLPreviewPanel!) -> Bool {
        MainActor.assumeIsolated { app.aux.quickLook.hasItems }
    }

    nonisolated override func beginPreviewPanelControl(_ panel: QLPreviewPanel!) {
        MainActor.assumeIsolated {
            guard let active = QLPreviewPanel.shared() else { return }
            app.aux.quickLook.attach(to: active)
        }
    }

    nonisolated override func endPreviewPanelControl(_ panel: QLPreviewPanel!) {
        MainActor.assumeIsolated {
            guard let active = QLPreviewPanel.shared() else { return }
            app.aux.quickLook.detach(from: active)
        }
    }

    /// Match the window to the page's effective mode, so a person who forces Dark in Vesper while macOS is
    /// Light gets a consistent window. When they agree the window follows the system (no override).
    private func applyPageMode(_ mode: ColorMode?) {
        guard let window else { return }
        guard let mode, mode != AppearanceMonitor.current().mode else { window.appearance = nil; return }
        window.appearance = NSAppearance(named: mode == .dark ? .darkAqua : .aqua)
    }

    func applyAppearanceCommand(_ command: NativeCommand) {
        _ = command
    }

    func connect(_ conn: Connection) {
        tabs.list.items.forEach { $0.connect(conn) }
        inspectorController?.connect(conn)
    }

    /// A tab's document title changed; the window title follows the active tab.
    func tabTitleChanged(_ tab: WebContentController) {
        guard tab === content, tab.state.title == nil else { return }
        window?.title = tab.displayTitle
    }

    var webView: WKWebView? { content.webView ?? activeBrowserWebView }

    var isBrowserActive: Bool {
        kind == .vesper && state.currentArea == .browser
    }

    var activeBrowserWebView: WKWebView? {
        isBrowserActive ? app.browser.activeTab?.webView : nil
    }

    var companionChatId: String? {
        inspectorController?.companionStore.currentChatId
    }

    var isCompanionInspectorOpen: Bool {
        !isInspectorCollapsed || (inspectorController?.isPoppedOut == true)
    }

    /// Selects `chatId` (when given) in the window's Companion Chat inspector and reveals the
    /// inspector if collapsed, so the persona sits right beside the active screen.
    func openCompanionChat(_ chatId: String?) {
        guard hasInspector, kind == .vesper else { return }
        if let chatId, !chatId.isEmpty {
            inspectorController?.companionStore.currentChatId = chatId
            app.system.store.load(API.getChat(id: chatId))
            let store = app.system.store
            let toastStore = self.toastStore
            Task { @MainActor in
                do {
                    _ = try await store.mutate(DockChatsAPI.add(scope: CompanionChatStore.scope, chatId: chatId))
                } catch {
                    vlog("companion: failed to pin chat \(chatId) to dock: \(error)")
                    toastStore.show(ToastItemModel(
                        id: "companion.dock.err",
                        title: "Couldn\u{2019}t pin chat to Companion",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )) { _ in }
                }
                _ = await store.refetch(DockChatsAPI.list(scope: CompanionChatStore.scope))
            }
        }
        if inspectorController?.isPoppedOut == true {
            inspectorController?.bringPopoutToFront()
            return
        }
        if isInspectorCollapsed {
            toggleInspector(nil)
        }
        app.browser.scheduleAutoFollowSync()
    }

    /// Opens an http(s) URL, routing GitHub PR links into Vesper's PR Review Workbench when enabled
    /// (unless `bypassPRWorkbench` is true or ⌥ is held), otherwise Vesper's Browser or the system browser.
    func openExternalURL(_ url: URL, bypassPRWorkbench: Bool = false) {
        let optionHeld = NSEvent.modifierFlags.contains(.option)
        let destination = PRWorkbenchLogic.resolveExternalURL(
            url,
            openPRsInWorkbench: !bypassPRWorkbench && app.settings.settings.deepLinks.openGitHubPRsInWorkbench,
            openLinksInBrowser: app.browser.openExternalLinksInBrowser,
            optionHeld: optionHeld
        )
        switch destination {
        case .prWorkbench(let prPath):
            send(.navigate(path: prPath))
        case .vesperBrowser(let target):
            openInBrowser(target)
        case .systemBrowser(let target):
            NSWorkspace.shared.open(target)
        }
    }

    /// Opens an http(s) URL in Vesper's internal Browser, switching to an existing Browser tab in
    /// this window if one is already open, or opening `/browser` otherwise.
    func openInBrowser(_ url: URL) {
        guard BrowserURLResolver.isWebURL(url) else { return }
        app.browser.openURL(url, inNewTab: true, reuseExisting: true)
        if isBrowserActive {
            window?.makeKeyAndOrderFront(nil)
            return
        }
        if compact, let existing = tabs.list.items.first(where: { $0.kind == .vesper && $0.state.currentArea == .browser }) {
            selectTab(existing)
            window?.makeKeyAndOrderFront(nil)
            return
        }
        if compact {
            app.openVesperTab(path: "/browser", nextTo: window)
        } else {
            content.navigate(path: "/browser")
            window?.makeKeyAndOrderFront(nil)
        }
    }

    // MARK: Bounds (session.json stores top-left-origin screen coordinates, as Electron did)

    func currentBounds() -> WindowBounds? {
        guard let window, let screen = NSScreen.screens.first else { return nil }
        let f = window.frame
        return WindowBounds(x: Int(f.minX.rounded()), y: Int((screen.frame.maxY - f.maxY).rounded()),
                            width: Int(f.width.rounded()), height: Int(f.height.rounded()), isMaximized: window.isZoomed)
    }

    func apply(bounds: WindowBounds) {
        guard let window, let screen = NSScreen.screens.first else { return }
        var frame = NSRect(x: 0, y: 0, width: max(bounds.width, Int(Self.minSize.width)), height: max(bounds.height, Int(Self.minSize.height)))
        if let x = bounds.x, let y = bounds.y {
            frame.origin = NSPoint(x: x, y: Int(screen.frame.maxY) - y - Int(frame.height))
            // Ignore a saved position that is no longer on any screen (a display was unplugged).
            if !NSScreen.screens.contains(where: { $0.visibleFrame.intersects(frame) }) {
                window.setContentSize(frame.size)
                window.center()
                return
            }
            window.setFrame(frame, display: false)
        } else {
            window.setContentSize(frame.size)
            window.center()
        }
        if bounds.isMaximized == true { window.zoom(nil) }
    }

    // MARK: NSWindowDelegate

    func windowDidMove(_ notification: Notification) { app.scheduleSessionSave() }
    func windowDidResize(_ notification: Notification) { app.scheduleSessionSave() }
    func windowDidBecomeKey(_ notification: Notification) { app.noteKey(self) }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        true
    }

    func windowWillClose(_ notification: Notification) {
        SplitAnimationCoordinator.shared.clear(for: window)
        rootController?.teardownPerfHUD()
        inspectorCollapseObservation = nil
        inspectorController?.teardown()
        container.teardown()
        toastStore.teardown()
        for tab in tabs.list.items {
            app.recordClosed(url: tab.currentURLString)
            tab.teardown()
        }
        app.windowClosed(self)
    }

    /// The layout switch emptied this window (its tabs live in a new one): close it quietly.
    func retire() {
        retired = true
        window?.close()
    }

    // MARK: Tabs

    func addTab(_ tab: WebContentController, at index: Int? = nil, select: Bool = true) {
        attachTab(tab)
        if let index { tabs.list.insert(tab, at: index, select: select) } else { tabs.list.insertAfterActive(tab, select: select) }
        activeTabChanged(focus: select)
    }

    func selectTab(_ tab: WebContentController) {
        guard let index = tabs.list.items.firstIndex(where: { $0 === tab }) else { return }
        selectTab(at: index)
    }

    func selectTab(at index: Int) {
        tabs.list.select(index)
        activeTabChanged(focus: true)
    }

    func selectNextTab() { tabs.list.selectNext(); activeTabChanged(focus: true) }
    func selectPreviousTab() { tabs.list.selectPrevious(); activeTabChanged(focus: true) }

    func selectNumberedTab(_ n: Int) {
        if tabs.list.selectNumbered(n) { activeTabChanged(focus: true) }
    }

    func moveTab(from: Int, to: Int) {
        tabs.list.move(from: from, to: to)
        app.scheduleSessionSave()
    }

    /// Takes a tab out of this window without closing it (the caller puts it somewhere else).
    @discardableResult
    func detachTab(_ tab: WebContentController) -> WebContentController? {
        guard let index = tabs.list.items.firstIndex(where: { $0 === tab }) else { return nil }
        tabs.list.remove(at: index)
        let fallbackId = tabs.list.active?.tabId
        paneLayout.removeContent(tab.tabId, fallback: fallbackId)
        container.detach(tab)
        if tab.host === self { tab.host = nil }
        if !tabs.list.isEmpty {
            if let focusedId = paneLayout.focusedContent,
               let focusedIdx = tabs.list.items.firstIndex(where: { $0.tabId == focusedId }) {
                tabs.list.select(focusedIdx)
            }
            syncSplitContainer(focus: false)
        } else {
            container.show(nil)
        }
        return tab
    }

    func detachAllTabs() -> [WebContentController] {
        let all = tabs.list.items
        all.forEach { detachTab($0) }
        return all
    }

    private func activeTabChanged(focus: Bool) {
        let tab = content
        lastContent = tab
        paneLayout.selectOrReplaceFocused(with: tab.tabId)
        syncSplitContainer(focus: focus)
    }

    // MARK: Split-Pane Tiling

    /// Splits the focused pane along `axis` with `tab` (or creates a companion tab when omitted).
    @discardableResult
    func splitPane(axis: SplitAxis, with existingTab: WebContentController? = nil) -> Bool {
        guard paneLayout.canSplit else { return false }
        let target: WebContentController
        if let existingTab {
            if !tabs.list.items.contains(where: { $0 === existingTab }) {
                attachTab(existingTab)
                tabs.list.insertAfterActive(existingTab, select: false)
            }
            target = existingTab
        } else {
            let companion = app.makeSplitCompanionTab(for: content)
            attachTab(companion)
            tabs.list.insertAfterActive(companion, select: false)
            target = companion
        }
        guard paneLayout.splitFocused(axis: axis, newContent: target.tabId) else {
            if let idx = tabs.list.items.firstIndex(where: { $0 === target }) {
                tabs.list.select(idx)
            }
            syncSplitContainer(focus: true)
            return false
        }
        if let idx = tabs.list.items.firstIndex(where: { $0 === target }) {
            tabs.list.select(idx)
        }
        syncSplitContainer(focus: true)
        return true
    }

    /// Splits the focused pane horizontally with a new tab navigated to `path`.
    func splitPane(axis: SplitAxis, withPath path: String) {
        let tab = app.makeTab(kind: .vesper, path: path)
        _ = splitPane(axis: axis, with: tab)
    }

    /// Toggles a side-by-side split (used by `⌘⌃\` and the Browser toolbar split button).
    func toggleHorizontalSplit() {
        if paneLayout.isSplit {
            closeFocusedPane()
        } else {
            _ = splitPane(axis: .horizontal)
        }
    }

    /// Moves focus spatially between tiled panes (`⌃⌘H/J/K/L`).
    func focusPane(direction: SplitDirection) {
        guard paneLayout.focusDirection(direction) != nil else { return }
        syncFocusedTabFromLayout(focus: true)
    }

    /// Focuses the clicked split pane and rebinds sidebar, toolbar, rail, and inspector to it.
    func focusPane(id paneId: UUID) {
        guard paneLayout.focusPane(paneId) else { return }
        syncFocusedTabFromLayout(focus: false)
    }

    /// Swaps the focused pane's content with the next pane in traversal order.
    func swapSplitPanes() {
        guard paneLayout.swapFocusedWithNext() else { return }
        syncFocusedTabFromLayout(focus: true)
    }

    /// Zooms the focused pane to 100% of the content area (or restores all tiled panes).
    func toggleZoomSplitPane() {
        guard paneLayout.isSplit else { return }
        _ = paneLayout.toggleZoom()
        syncSplitContainer(focus: true)
    }

    /// Closes just the focused split pane (returning to its sibling), or closes the tab if unsplit.
    func closeFocusedPane() {
        guard paneLayout.isSplit else {
            closeActiveTab()
            return
        }
        guard let removedTabId = paneLayout.closePane(paneLayout.focusedPaneId) else { return }
        // Keep the tab open in the tab strip if compact; in separate-window layout tear down the extra tab.
        if !compact, let doomed = tabs.list.items.first(where: { $0.tabId == removedTabId }), tabs.list.count > 1 {
            if let idx = tabs.list.items.firstIndex(where: { $0 === doomed }) {
                tabs.list.remove(at: idx)
            }
            container.detach(doomed)
            if doomed.host === self { doomed.host = nil }
            app.recordClosed(url: doomed.currentURLString)
            doomed.teardown()
        }
        syncFocusedTabFromLayout(focus: true)
    }

    func savedSplitLayout() -> (node: SavedSplitNode, focusedLeafIndex: Int)? {
        guard paneLayout.isSplit else { return nil }
        let items = tabs.list.items
        guard let encoded = SavedSplitNode.encode(node: paneLayout.root, indexFor: { tabId in
            items.firstIndex(where: { $0.tabId == tabId })
        }) else { return nil }
        let focusedIdx = paneLayout.focusedContent.flatMap { id in items.firstIndex(where: { $0.tabId == id }) } ?? tabs.list.activeIndex
        return (encoded, focusedIdx)
    }

    func restoreSplitLayout(_ saved: SavedSplitNode, focusedLeafIndex: Int?) {
        let items = tabs.list.items
        var used = Set<UUID>()
        guard let node = saved.decode(contentForIndex: { idx in
            items.indices.contains(idx) ? items[idx].tabId : nil
        }, used: &used), node.leafCount > 1 else { return }
        let focusedTabId = focusedLeafIndex.flatMap { items.indices.contains($0) ? items[$0].tabId : nil }
        let focusedPaneId = focusedTabId.flatMap { node.paneId(containing: $0) }
        paneLayout = SplitPaneLayout(root: node, focusedPaneId: focusedPaneId)
        syncFocusedTabFromLayout(focus: false)
    }

    private func updateSplitRatio(splitId: UUID, ratio: Double) {
        paneLayout.setRatio(splitId: splitId, ratio: ratio)
        app.scheduleSessionSave()
    }

    private func syncFocusedTabFromLayout(focus: Bool) {
        if let focusedId = paneLayout.focusedContent,
           let idx = tabs.list.items.firstIndex(where: { $0.tabId == focusedId }) {
            tabs.list.select(idx)
        }
        syncSplitContainer(focus: focus)
    }

    private func syncSplitContainer(focus: Bool) {
        let tab = content
        lastContent = tab
        if paneLayout.isSplit {
            let tabMap = Dictionary(uniqueKeysWithValues: tabs.list.items.map { ($0.tabId, $0) })
            container.showSplitLayout(paneLayout) { tabMap[$0] }
        } else {
            container.show(tab)
        }
        container.updateFindTarget(tab.findTarget)
        window?.title = tab.displayTitle
        window?.toolbar?.validateVisibleItems()
        if focus { window?.makeFirstResponder(tab.focusView) }
        app.scheduleSessionSave()
    }

    /// Closes one tab. A window's last tab closes the window, unless it is the app's only tab:
    /// then a new chat with the default persona takes its place, so ⌘W never quits Vesper.
    func closeTab(_ tab: WebContentController) {
        if !compact && closeOutcome != .openNewChat { window?.performClose(nil); return }
        guard tabs.list.items.contains(where: { $0 === tab }) else { return }
        if compact { selectTab(tab) }
        removeConfirmed(tab)
    }

    func closeActiveTab() {
        if paneLayout.isSplit {
            closeFocusedPane()
            return
        }
        closeTab(content)
    }

    func closeOtherTabs(than tab: WebContentController) {
        guard let index = tabs.list.items.firstIndex(where: { $0 === tab }) else { return }
        closeTabs(tabs.list.indicesOfOthers(than: index).map { tabs.list.items[$0] })
    }

    func closeTabsToTheRight(of tab: WebContentController) {
        guard let index = tabs.list.items.firstIndex(where: { $0 === tab }) else { return }
        closeTabs(tabs.list.indicesToTheRight(of: index).map { tabs.list.items[$0] })
    }

    private func closeTabs(_ doomed: [WebContentController]) {
        for tab in doomed {
            guard tabs.list.items.contains(where: { $0 === tab }) else { continue }
            selectTab(tab)
            removeConfirmed(tab)
        }
    }

    /// What closing one of this window's tabs does now. In the separate layout every tab is a
    /// window, so the other windows include this tab's siblings.
    private var closeOutcome: TabCloseOutcome {
        TabCloseOutcome.decide(tabsInWindow: tabs.list.count,
                               otherWindows: app.windows.filter { $0 !== self && !$0.retired }.count)
    }

    private func removeConfirmed(_ tab: WebContentController) {
        switch closeOutcome {
        case .removeTab: remove(tab)
        case .closeWindow:
            window?.close()
        case .openNewChat: replaceWithNewChat(tab)
        }
    }

    private func remove(_ tab: WebContentController) {
        guard detachTab(tab) != nil else { return }
        app.recordClosed(url: tab.currentURLString)
        tab.teardown()
    }

    private func replaceWithNewChat(_ tab: WebContentController) {
        let path = DockModel.newChatHref()
        // A separate-layout playground window has no sidebar or toolbar to show Vesper in, so the
        // chat opens in a Vesper window (tabbed onto this one) and this one closes.
        guard hasSidebar else {
            app.openVesperTab(path: path, nextTo: window)
            window?.close()
            return
        }
        addTab(app.makeTab(kind: .vesper, path: path))
        remove(tab)
    }

}
