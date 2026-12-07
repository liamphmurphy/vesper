import AppKit
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("TabContainerController mounted tab switching")
struct TabContainerTests {
    private final class TrackingVC: NSViewController {
        var windowMoves = 0
        var frameSizeChanges = 0

        override func loadView() {
            let v = TrackingView()
            v.onMoveToWindow = { [weak self] in self?.windowMoves += 1 }
            v.onSetFrameSize = { [weak self] in self?.frameSizeChanges += 1 }
            view = v
        }
    }

    private final class TrackingView: NSView {
        var onMoveToWindow: (() -> Void)?
        var onSetFrameSize: (() -> Void)?

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            onMoveToWindow?()
        }

        override func setFrameSize(_ newSize: NSSize) {
            let changed = frame.size != newSize
            super.setFrameSize(newSize)
            if changed {
                onSetFrameSize?()
            }
        }
    }

    private func makeHostedContainer(maxMountedTabs: Int = TabContainerController.defaultMaxMountedTabs) -> (NSWindow, TabContainerController) {
        let container = TabContainerController(maxMountedTabs: maxMountedTabs)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 640, height: 480),
            styleMask: [.titled],
            backing: .buffered,
            defer: false
        )
        window.contentViewController = container
        _ = container.view
        return (window, container)
    }

    @Test("switching tabs hides inactive tabs instead of detaching them from the window")
    func switchingPreservesWindowAttachment() {
        let (_, container) = makeHostedContainer()
        let tabA = TrackingVC()
        let tabB = TrackingVC()

        container.show(tabA)
        #expect(container.current === tabA)
        #expect(container.mountedCount == 1)
        #expect(!tabA.view.isHidden)
        #expect(tabA.view.superview === container.view)
        let aMovesAfterFirstShow = tabA.windowMoves

        container.show(tabB)
        #expect(container.current === tabB)
        #expect(container.mountedCount == 2)
        #expect(tabA.view.isHidden)
        #expect(!tabB.view.isHidden)
        #expect(tabA.view.superview === container.view)
        #expect(tabA.parent === container)
        #expect(tabA.windowMoves == aMovesAfterFirstShow)
        let bMovesAfterFirstShow = tabB.windowMoves

        // Switching back to tabA unhides it without any viewDidMoveToWindow teardown/reattach.
        container.show(tabA)
        #expect(container.current === tabA)
        #expect(!tabA.view.isHidden)
        #expect(tabB.view.isHidden)
        #expect(tabA.windowMoves == aMovesAfterFirstShow)
        #expect(tabB.windowMoves == bMovesAfterFirstShow)
    }

    @Test("detaching a tab removes it from the container and resets isHidden for reuse")
    func detachUnmountsAndUnhides() {
        let (_, container) = makeHostedContainer()
        let tabA = TrackingVC()
        let tabB = TrackingVC()

        container.show(tabA)
        container.show(tabB)
        #expect(tabA.view.isHidden)

        container.detach(tabA)
        #expect(container.mountedCount == 1)
        #expect(tabA.view.superview == nil)
        #expect(tabA.parent == nil)
        #expect(!tabA.view.isHidden)

        container.detach(tabB)
        #expect(container.mountedCount == 0)
        #expect(container.current == nil)
        #expect(tabB.view.superview == nil)
    }

    @Test("LRU eviction caps mounted background tabs while keeping the active tab")
    func evictsLeastRecentlyUsedHiddenTab() {
        let (_, container) = makeHostedContainer(maxMountedTabs: 2)
        let tabA = TrackingVC()
        let tabB = TrackingVC()
        let tabC = TrackingVC()

        container.show(tabA)
        container.show(tabB)
        // Touch tabA so tabB becomes the least recently used hidden tab.
        container.show(tabA)
        container.show(tabC)

        #expect(container.mountedCount == 2)
        #expect(container.current === tabC)
        #expect(tabA.view.superview === container.view)
        #expect(tabA.view.isHidden)
        #expect(tabB.view.superview == nil)
        #expect(tabB.parent == nil)
        #expect(!tabB.view.isHidden)
    }

    @Test("resizing the container skips layout on hidden mounted tabs and snaps on switch")
    func resizingContainerSkipsHiddenTabLayout() {
        let (window, container) = makeHostedContainer()
        window.isReleasedWhenClosed = false
        window.setContentSize(NSSize(width: 800, height: 600))

        let tabA = TrackingVC()
        let tabB = TrackingVC()
        container.show(tabA)
        window.contentView?.layoutSubtreeIfNeeded()
        #expect(tabA.view.frame.width == 800)

        container.show(tabB)
        window.contentView?.layoutSubtreeIfNeeded()
        #expect(tabB.view.frame.width == 800)

        let hiddenResizesBefore = tabA.frameSizeChanges
        // Simulate a split-view resize shrinking the center content pane.
        for w: CGFloat in stride(from: 760, through: 520, by: -40) {
            window.setContentSize(NSSize(width: w, height: 600))
            window.contentView?.layoutSubtreeIfNeeded()
        }

        #expect(tabB.view.frame.width == 520)
        #expect(tabA.view.frame.width == 800)
        #expect(tabA.frameSizeChanges == hiddenResizesBefore)

        // Switching back to tabA re-pins edge constraints and snaps to the new 520pt width.
        container.show(tabA)
        window.contentView?.layoutSubtreeIfNeeded()
        #expect(tabA.view.frame.width == 520)
        #expect(tabA.frameSizeChanges == hiddenResizesBefore + 1)
    }

    @Test("split-pane tiling mounts multiple visible panes simultaneously and collapses back cleanly")
    func splitPaneTilingVisibilityAndZoom() {
        let (window, container) = makeHostedContainer()
        window.isReleasedWhenClosed = false
        window.setContentSize(NSSize(width: 900, height: 600))

        let idA = UUID(), idB = UUID(), idC = UUID()
        let vcA = TrackingVC(), vcB = TrackingVC(), vcC = TrackingVC()
        let map: [UUID: NSViewController] = [idA: vcA, idB: vcB, idC: vcC]

        var layout = SplitPaneLayout(content: idA)
        layout.splitFocused(axis: .horizontal, newContent: idB)
        container.showSplitLayout(layout) { map[$0] }
        window.contentView?.layoutSubtreeIfNeeded()

        #expect(container.isSplitActive)
        #expect(container.isVisible(vcA))
        #expect(container.isVisible(vcB))
        #expect(!container.isVisible(vcC))
        #expect(!vcA.view.isHidden)
        #expect(!vcB.view.isHidden)

        // Zooming collapses back to single-pane rendering for the focused pane.
        layout.toggleZoom()
        container.showSplitLayout(layout) { map[$0] }
        #expect(!container.isSplitActive)
        #expect(!container.isVisible(vcA))
        #expect(container.isVisible(vcB))

        // Unzooming restores both panes without losing mounted controllers.
        layout.toggleZoom()
        container.showSplitLayout(layout) { map[$0] }
        #expect(container.isSplitActive)
        #expect(container.isVisible(vcA))
        #expect(container.isVisible(vcB))

        // Closing the focused pane cleanly collapses back to single pane.
        layout.closePane(layout.focusedPaneId)
        container.showSplitLayout(layout) { map[$0] }
        #expect(!container.isSplitActive)
        #expect(container.isVisible(vcA))
        #expect(!container.isVisible(vcB))
    }

    @Test("switching focused split panes rebinds the find bar target to the newly focused pane")
    func splitPaneFocusSwitchUpdatesFindBarTarget() {
        final class FindableVC: NSViewController, FindTargetProviding {
            let findModel = NativeFindModel()
            var findTarget: (any FindTarget)? { findModel }
            override func loadView() { view = NSView() }
        }

        let (window, container) = makeHostedContainer()
        window.isReleasedWhenClosed = false
        window.setContentSize(NSSize(width: 900, height: 600))

        let idA = UUID(), idB = UUID()
        let vcA = FindableVC(), vcB = FindableVC()
        let map: [UUID: NSViewController] = [idA: vcA, idB: vcB]

        var layout = SplitPaneLayout(content: idA)
        let paneAId = layout.focusedPaneId
        layout.splitFocused(axis: .horizontal, newContent: idB)
        let paneBId = layout.focusedPaneId

        // Full split build binds findBar.target to the focused pane (pane B).
        container.showSplitLayout(layout) { map[$0] }
        #expect(container.current === vcB)
        #expect(container.findBar.target === vcB.findModel)

        // Open find bar on pane B, then switch focus to pane A (same-topology fast path).
        container.findBar.present(initialQuery: "needle")
        #expect(container.findBar.isVisible)

        let focusedA = layout.focusPane(paneAId)
        #expect(focusedA)
        container.showSplitLayout(layout) { map[$0] }
        #expect(container.current === vcA)
        #expect(container.findBar.target === vcA.findModel)
        #expect(!container.findBar.isVisible)

        // Switching focus back to pane B rebinds findBar.target again.
        let focusedB = layout.focusPane(paneBId)
        #expect(focusedB)
        container.showSplitLayout(layout) { map[$0] }
        #expect(container.current === vcB)
        #expect(container.findBar.target === vcB.findModel)
    }

    @Test("exiting split-pane via show(_:) freezes all non-active sibling controllers so hidden tabs stop observing SSE")
    func exitingSplitFreezesAllHiddenSiblingControllers() {
        final class VisibilityVC: NSViewController, TabVisibilityNotifying {
            var visibilityHistory: [Bool] = []
            var isTabVisible: Bool = false

            override func loadView() { view = NSView() }

            func setTabVisible(_ visible: Bool) {
                isTabVisible = visible
                visibilityHistory.append(visible)
            }
        }

        let (window, container) = makeHostedContainer()
        window.isReleasedWhenClosed = false
        window.setContentSize(NSSize(width: 900, height: 600))

        let idA = UUID(), idB = UUID(), idC = UUID()
        let vcA = VisibilityVC(), vcB = VisibilityVC(), vcC = VisibilityVC()
        let map: [UUID: NSViewController] = [idA: vcA, idB: vcB, idC: vcC]

        var layout = SplitPaneLayout(content: idA)
        layout.splitFocused(axis: .horizontal, newContent: idB)
        layout.splitFocused(axis: .vertical, newContent: idC)
        // Focused pane is now C; all three panes are visible.
        container.showSplitLayout(layout) { map[$0] }
        #expect(container.isSplitActive)
        #expect(vcA.isTabVisible)
        #expect(vcB.isTabVisible)
        #expect(vcC.isTabVisible)

        // Zooming collapses back to show(vcC). Even though current === vcC, siblings A and B must
        // be frozen with setTabVisible(false) so they don't keep observing SSE while hidden.
        layout.toggleZoom()
        container.showSplitLayout(layout) { map[$0] }
        #expect(!container.isSplitActive)
        #expect(container.current === vcC)
        #expect(!vcA.isTabVisible)
        #expect(!vcB.isTabVisible)
        #expect(vcC.isTabVisible)
        #expect(vcA.view.isHidden)
        #expect(vcB.view.isHidden)
        #expect(!vcC.view.isHidden)
    }

    @Test("separate-layout split-pane Cmd+W (closeActiveTab) closes only the focused pane instead of the whole window")
    func separateLayoutSplitCloseActiveTabClosesOnlyFocusedPane() throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("vesper-split-close-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let app = AppModel(dataDirectory: tempDir, stack: nil, devConnection: nil)
        let tabA = app.makeTab(kind: .vesper, path: "/chat")
        let tabB = app.makeTab(kind: .vesper, path: "/knowledge")
        let windowController = MainWindowController(app: app, compact: false, tabs: [tabA])
        defer {
            windowController.window?.close()
            tabA.teardown()
            tabB.teardown()
        }

        let didSplit = windowController.splitPane(axis: .horizontal, with: tabB)
        #expect(didSplit)
        #expect(windowController.isSplitActive)
        #expect(windowController.content === tabB)
        #expect(windowController.tabs.list.count == 2)

        // Simulate ⌘W in separate layout while split: must close only the focused pane (tabB),
        // leaving the window open with tabA as the sole remaining tab.
        windowController.closeActiveTab()

        #expect(!windowController.isSplitActive)
        #expect(windowController.tabs.list.count == 1)
        #expect(windowController.content === tabA)
        #expect(windowController.window != nil)
    }
}
