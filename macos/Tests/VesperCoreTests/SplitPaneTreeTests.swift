import XCTest
@testable import VesperCore

final class SplitPaneTreeTests: XCTestCase {
    func testSplitUpToFourPanesAndEnforceCap() {
        let a = UUID(), b = UUID(), c = UUID(), d = UUID(), e = UUID()
        var layout = SplitPaneLayout(content: a)
        XCTAssertFalse(layout.isSplit)
        XCTAssertTrue(layout.canSplit)

        XCTAssertTrue(layout.splitFocused(axis: .horizontal, newContent: b))
        XCTAssertTrue(layout.isSplit)
        XCTAssertEqual(layout.focusedContent, b)
        XCTAssertEqual(layout.leafCount, 2)

        XCTAssertTrue(layout.splitFocused(axis: .vertical, newContent: c))
        XCTAssertTrue(layout.splitFocused(axis: .horizontal, newContent: d))
        XCTAssertEqual(layout.leafCount, 4)
        XCTAssertFalse(layout.canSplit)

        // Cap at 4 panes.
        XCTAssertFalse(layout.splitFocused(axis: .vertical, newContent: e))
        XCTAssertEqual(layout.leafCount, 4)
    }

    func testSpatialFocusNavigationIn2x2Grid() {
        let tl = UUID(), tr = UUID(), bl = UUID(), br = UUID()
        let pTL = UUID(), pTR = UUID(), pBL = UUID(), pBR = UUID()
        let root: SplitPaneNode<UUID> = .split(
            id: UUID(),
            axis: .horizontal,
            ratio: 0.5,
            first: .split(id: UUID(), axis: .vertical, ratio: 0.5, first: .leaf(id: pTL, content: tl), second: .leaf(id: pBL, content: bl)),
            second: .split(id: UUID(), axis: .vertical, ratio: 0.5, first: .leaf(id: pTR, content: tr), second: .leaf(id: pBR, content: br))
        )
        var layout = SplitPaneLayout(root: root, focusedPaneId: pTL)

        XCTAssertEqual(layout.focusDirection(.right), pTR)
        XCTAssertEqual(layout.focusDirection(.down), pBR)
        XCTAssertEqual(layout.focusDirection(.left), pBL)
        XCTAssertEqual(layout.focusDirection(.up), pTL)
        XCTAssertNil(layout.focusDirection(.left))
        XCTAssertNil(layout.focusDirection(.up))
    }

    func testSwapZoomCloseAndSelectExisting() {
        let a = UUID(), b = UUID(), c = UUID()
        var layout = SplitPaneLayout(content: a)
        layout.splitFocused(axis: .horizontal, newContent: b)
        let paneA = layout.paneId(containing: a)!
        let paneB = layout.paneId(containing: b)!

        // Swap swaps content and follows the moved pane.
        XCTAssertTrue(layout.swapFocusedWithNext())
        XCTAssertEqual(layout.root.content(for: paneA), b)
        XCTAssertEqual(layout.root.content(for: paneB), a)
        XCTAssertEqual(layout.focusedContent, b)

        // Zoom shows only the focused pane, then restores all panes on toggle.
        XCTAssertTrue(layout.toggleZoom())
        XCTAssertEqual(layout.visiblePanes.count, 1)
        XCTAssertEqual(layout.visiblePanes.first?.content, b)
        XCTAssertFalse(layout.toggleZoom())
        XCTAssertEqual(layout.visiblePanes.count, 2)

        // Selecting an already-tiled item focuses its pane instead of duplicating it.
        layout.selectOrReplaceFocused(with: a)
        XCTAssertEqual(layout.focusedContent, a)
        XCTAssertEqual(layout.leafCount, 2)

        // Selecting an untiled item replaces the focused pane's content.
        layout.selectOrReplaceFocused(with: c)
        XCTAssertEqual(layout.focusedContent, c)
        XCTAssertEqual(layout.leafCount, 2)

        // Closing focused pane collapses cleanly to the remaining pane.
        let closed = layout.closePane(layout.focusedPaneId)
        XCTAssertEqual(closed, c)
        XCTAssertFalse(layout.isSplit)
        XCTAssertEqual(layout.focusedContent, b)
        XCTAssertNil(layout.closePane(layout.focusedPaneId), "Cannot close last remaining pane")
    }

    func testSavedSplitNodeSessionRoundTrip() throws {
        let tabs = [UUID(), UUID(), UUID()]
        var layout = SplitPaneLayout(content: tabs[0])
        layout.splitFocused(axis: .horizontal, newContent: tabs[1])
        layout.splitFocused(axis: .vertical, newContent: tabs[2])

        let saved = SavedSplitNode.encode(node: layout.root) { tabs.firstIndex(of: $0) }
        XCTAssertNotNil(saved)

        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let url = dir.appendingPathComponent("session.json")
        let session = SessionState(
            tabs: ["http://localhost:8000/chat", "http://localhost:8000/knowledge", "http://localhost:8000/dev"],
            activeIndex: 2,
            splitLayout: saved,
            focusedSplitLeafIndex: 2
        )
        try SessionStore.save(session, to: url)
        let reloaded = SessionStore.load(from: url)
        XCTAssertEqual(reloaded.splitLayout, saved)
        XCTAssertEqual(reloaded.focusedSplitLeafIndex, 2)

        var used = Set<UUID>()
        let decoded = reloaded.splitLayout?.decode(contentForIndex: { tabs.indices.contains($0) ? tabs[$0] : nil }, used: &used)
        XCTAssertEqual(decoded?.leafCount, 3)
        XCTAssertEqual(decoded?.allPanes.map(\.content), tabs)
    }
}
