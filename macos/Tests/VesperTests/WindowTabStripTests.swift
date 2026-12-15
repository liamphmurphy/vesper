import AppKit
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("Flat window tab strip")
struct WindowTabStripTests {
    private func withWindow(_ check: (MainWindowController, ToolbarController) throws -> Void) throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let app = AppModel(dataDirectory: dir, stack: nil, devConnection: nil)
        let controller = app.makeWindow(tabs: [app.makeTab(kind: .vesper, path: "/home")])
        defer { for window in app.windows { window.window?.close() } }
        let root = try #require(controller.window?.contentViewController as? WindowRootController)
        let toolbar = try #require(root.toolbar)
        try check(controller, toolbar)
    }

    @Test("Both saved widths use the same tabs, navigation history and window")
    func widthChangeKeepsLiveTabs() throws {
        try withWindow { controller, bar in
            let window = try #require(controller.window)
            let app = controller.app
            let original = controller.content
            original.navigate(path: "/knowledge")
            #expect(bar.canGoBack)
            bar.goBack()
            #expect(bar.canGoForward)
            app.settings.update { $0.tabs.layout = .separate }
            #expect(!bar.compact)
            bar.actions.newTab()
            #expect(controller.content.pendingPath == "/home")
            #expect(!bar.canGoForward)
            #expect(controller.tabs.list.count == 2)
            app.settings.update { $0.tabs.layout = .compact }
            #expect(bar.compact)
            bar.actions.select(original)
            #expect(bar.canGoForward)
            bar.goForward()
            #expect(controller.content.pendingPath == "/knowledge")
            #expect(app.windows.count == 1)
            #expect(controller.window === window)
            #expect(window.tabbingMode == .disallowed)
            #expect(window.toolbar == nil)
            #expect(window.styleMask.contains([.titled, .resizable, .fullSizeContentView]))
            #expect(window.standardWindowButton(.closeButton) != nil)
            #expect(window.standardWindowButton(.miniaturizeButton) != nil)
            #expect(window.standardWindowButton(.zoomButton) != nil)
        }
    }

    @Test("Reordering, closing a background tab, moving and merging keep the selected page")
    func tabActionsKeepSelection() throws {
        try withWindow { controller, bar in
            let app = controller.app
            let first = controller.content
            bar.actions.duplicate(first)
            let second = controller.content
            bar.actions.duplicate(second)
            let third = controller.content
            bar.actions.move(2, 0)
            #expect(controller.tabs.list.items.map(\.id) == [third.id, first.id, second.id])
            bar.actions.close(second)
            #expect(controller.content === third)
            bar.actions.moveToNewWindow(first)
            #expect(app.windows.count == 2)
            #expect(first.host !== controller)
            app.mergeAllWindows(into: controller)
            #expect(app.windows.count == 1)
            #expect(first.host === controller)
            #expect(controller.content === third)
            controller.selectNumberedTab(9)
            #expect(controller.content === first)
            controller.selectNextTab()
            #expect(controller.content === third)
            bar.actions.closeToTheRight(third)
            #expect(controller.tabs.list.count == 1)
            #expect(controller.content === third)
        }
    }

    @Test("Splitting the active tab opens a companion and splitting a background tab reuses it")
    func splitFromTabMenu() throws {
        try withWindow { controller, bar in
            let original = controller.content
            bar.actions.splitRight?(original)
            #expect(controller.isSplitActive)
            #expect(controller.tabs.list.count == 2)
            let companion = controller.content
            #expect(companion !== original)
            controller.closeFocusedPane()
            #expect(!controller.isSplitActive)
            #expect(controller.content === original)
            bar.actions.splitDown?(companion)
            #expect(controller.isSplitActive)
            #expect(controller.content === companion)
            #expect(controller.tabs.list.count == 2)
        }
    }

    @Test("The sidebar control tracks the split and reserves the traffic lights when collapsed")
    func sidebarTracksDivider() throws {
        try withWindow { controller, toolbar in
            let bar = try #require(toolbar.view)
            let sidebar = try #require(toolbar.sidebarView)
            let root = try #require(bar.superview)
            let content = controller.split.splitViewItems[1].viewController.view
            root.layoutSubtreeIfNeeded()
            controller.split.splitView.setPosition(270, ofDividerAt: 0)
            root.layoutSubtreeIfNeeded()
            let leading = content.convert(content.bounds, to: bar).minX
            #expect(abs(sidebar.frame.maxX - leading) < 1)
            #expect(sidebar.frame.width > ToolbarController.collapsedWidth)
            controller.split.splitViewItems[0].isCollapsed = true
            root.layoutSubtreeIfNeeded()
            #expect(sidebar.frame.width == ToolbarController.collapsedWidth)
            #expect(controller.split.view.frame.maxY == bar.frame.minY)
        }
    }

    @Test("New Tab follows the last tab, with scrolling below the minimum readable width")
    func stripSizing() {
        #expect(TabStripView.stripWidth(count: 2, compact: false) == 474)
        #expect(TabStripView.stripWidth(count: 2, compact: true) == 394)
        #expect(TabStripView.tabWidth(available: 352, count: 2) == 175)
        #expect(TabStripView.tabWidth(available: 300, count: 10) == 110)
    }
}
