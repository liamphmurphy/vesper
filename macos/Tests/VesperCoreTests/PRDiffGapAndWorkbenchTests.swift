import Foundation
import XCTest
@testable import VesperCore

final class PRDiffGapAndWorkbenchTests: XCTestCase {
    func testDiffGapsAndIncrementalExpansionPreserveOldOffsets() {
        let patch = """
        @@ -10,2 +10,4 @@ func alpha() {
         line10
        +added1
        +added2
         line11
        @@ -50,2 +52,2 @@ func beta() {
         line52
        -old53
        +new53
        """
        let hunks = RunFilesLogic.parseHunks(patch)
        XCTAssertEqual(hunks.count, 2)

        let gaps = PRDiffReadingLogic.diffGaps(hunks, totalNewLines: 60)
        XCTAssertEqual(gaps.count, 3)

        // Top gap before hunk 0 (lines 1..9) can only expand up.
        XCTAssertEqual(gaps[0].hunkId, Int64(hunks[0].id))
        XCTAssertEqual(gaps[0].newStart, 1)
        XCTAssertEqual(gaps[0].newEnd, 10)
        XCTAssertFalse(gaps[0].canExpandDown)
        XCTAssertTrue(gaps[0].canExpandUp)

        // Middle gap between hunk 0 and hunk 1 (new lines 14..51, old offset -2) can expand both ways.
        XCTAssertEqual(gaps[1].hunkId, Int64(hunks[1].id))
        XCTAssertEqual(gaps[1].newStart, 14)
        XCTAssertEqual(gaps[1].newEnd, 52)
        XCTAssertEqual(gaps[1].oldOffset, -2)
        XCTAssertTrue(gaps[1].canExpandDown)
        XCTAssertTrue(gaps[1].canExpandUp)

        // Trailing gap after hunk 1 (new lines 54..60, old offset -2) can only expand down.
        XCTAssertEqual(gaps[2].hunkId, Int64(PRDiffReadingLogic.trailingGapHunkId))
        XCTAssertEqual(gaps[2].newStart, 54)
        XCTAssertEqual(gaps[2].newEnd, 61)
        XCTAssertTrue(gaps[2].canExpandDown)
        XCTAssertFalse(gaps[2].canExpandUp)

        // Expand middle gap 20 down, then 20 up (clamps cleanly to remaining 18).
        let afterDown = PRDiffReadingLogic.expandGap(gaps[1], direction: .down, step: 20)
        XCTAssertEqual(afterDown.top, 20)
        XCTAssertEqual(afterDown.bottom, 0)
        XCTAssertEqual(PRDiffReadingLogic.gapRemaining(gaps[1], expansion: afterDown), 18)

        let afterUp = PRDiffReadingLogic.expandGap(gaps[1], current: afterDown, direction: .up, step: 20)
        XCTAssertEqual(afterUp.top, 20)
        XCTAssertEqual(afterUp.bottom, 18)
        XCTAssertEqual(PRDiffReadingLogic.gapRemaining(gaps[1], expansion: afterUp), 0)

        let fileLines = (1...60).map { "line-\($0)" }
        let rows = PRDiffReadingLogic.gapExpandedRows(gaps[1], expansion: afterUp, fileLines: fileLines)
        XCTAssertEqual(rows.remaining, 0)
        XCTAssertEqual(rows.topRows.count, 20)
        XCTAssertEqual(rows.bottomRows.count, 18)
        XCTAssertEqual(rows.topRows.first?.newLine, 14)
        XCTAssertEqual(rows.topRows.first?.oldLine, 12)
        XCTAssertEqual(rows.topRows.first?.text, "line-14")
        XCTAssertEqual(rows.bottomRows.last?.newLine, 51)
        XCTAssertEqual(rows.bottomRows.last?.oldLine, 49)
        XCTAssertEqual(rows.bottomRows.last?.text, "line-51")
    }

    func testFileContentAPIRequestBuildsExpectedPathAndQuery() {
        let req = PRWorkbenchAPI.getFileContent(
            owner: "acme",
            repo: "vesper",
            number: 42,
            path: "macos/Sources/PRDiffView.swift",
            ref: "abc1234"
        )
        XCTAssertEqual(req.path, "/api/v1/github/prs/acme/vesper/42/file")
        XCTAssertEqual(req.query.first(where: { $0.name == "path" })?.value, "macos/Sources/PRDiffView.swift")
        XCTAssertEqual(req.query.first(where: { $0.name == "ref" })?.value, "abc1234")
    }

    func testPlaygroundInspectorTabIsRetiredIntoWorkbench() {
        let pgState = API.ChatPlaygroundState(playground: nil, savedSpec: true)
        let model = ChatInspectorLogic.buildInspectorModel(ChatInspectorLogic.Input(
            chatId: "chat-1",
            playgroundState: pgState,
            open: true,
            activeTabId: ChatInspectorLogic.turnTabId
        ))

        // No standalone playground tab exists in the inspector model.
        XCTAssertFalse(model.tabs.contains(where: { $0.id == "playground" || $0.panel?.kind == "chat.playground" }))

        // Active playground is surfaced via the Workbench tab badge and legacy deep links map to `.visual`.
        let workbenchTab = model.tabs.first(where: { $0.id == ChatInspectorLogic.turnTabId })
        XCTAssertEqual(workbenchTab?.badge?.text, "1")
        XCTAssertEqual(ChatInspectorLogic.workbenchMode(forLegacyPanel: "playground"), .visual)
    }
}
