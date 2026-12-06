import XCTest
@testable import VesperCore

final class PRDiffReadingLogicTests: XCTestCase {
    private func substrings(_ line: String, _ ranges: [Range<Int>]) -> [String] {
        let chars = Array(line)
        return ranges.map { String(chars[$0]) }
    }

    // MARK: Word-level changes

    func testMarksOnlyTheWordsThatChanged() {
        let old = "\t_, err := s.db.Exec(ctx, upsertViewSQL, v.PRID, v.Path)"
        let new = "\t_, err = s.db.Exec(ctx, upsertViewSQL, v.PRID, v.Path, sha)"
        let ranges = PRDiffReadingLogic.changedRanges(old: old, new: new)
        XCTAssertEqual(substrings(old, ranges.old), [":"])
        XCTAssertEqual(substrings(new, ranges.new), [", sha"])
    }

    func testRenamedIdentifierIsOneRangeNotEveryCharacter() {
        let old = "return v.ViewedAt.Before(v.UpdatedAt)"
        let new = "return v.ViewedAt.Before(v.ChangedAt)"
        let ranges = PRDiffReadingLogic.changedRanges(old: old, new: new)
        XCTAssertEqual(substrings(old, ranges.old), ["UpdatedAt"])
        XCTAssertEqual(substrings(new, ranges.new), ["ChangedAt"])
    }

    func testMostlyRewrittenLineMarksNothing() {
        let ranges = PRDiffReadingLogic.changedRanges(old: "return err", new: "log.Fatal(cause)")
        XCTAssertTrue(ranges.isEmpty)
    }

    func testIdenticalAndOverlongLinesMarkNothing() {
        XCTAssertTrue(PRDiffReadingLogic.changedRanges(old: "same", new: "same").isEmpty)
        let long = (0..<400).map { "w\($0)" }.joined(separator: " ")
        XCTAssertTrue(PRDiffReadingLogic.changedRanges(old: long, new: long + " x").isEmpty)
    }

    func testIndentationChangesAreNotMarked() {
        let ranges = PRDiffReadingLogic.changedRanges(old: "    foo(a)", new: "        foo(a, b)")
        XCTAssertEqual(substrings("        foo(a, b)", ranges.new), [", b"])
        XCTAssertTrue(ranges.old.isEmpty)
    }

    func testWordChangesPairRemovalsWithTheAdditionsAfterThem() {
        let hunk = RunFilesLogic.parseHunks("""
        @@ -1,3 +1,3 @@
         keep
        -a := one(x)
        +a := one(x, y)
         tail
        """)[0]
        let changes = PRDiffReadingLogic.wordChanges(hunk.rows)
        let removed = hunk.rows.first { $0.kind == .deletion }!
        let added = hunk.rows.first { $0.kind == .addition }!
        XCTAssertNil(changes[removed.id], "nothing was removed from the old line")
        XCTAssertEqual(substrings(added.text, changes[added.id] ?? []), [", y"])
    }

    // MARK: Split view

    func testSplitRowsSitRemovalsBesideTheirAdditions() {
        let hunk = RunFilesLogic.parseHunks("""
        @@ -10,4 +10,5 @@
         ctx
        -old1
        -old2
        +new1
        +new2
        +new3
         end
        """)[0]
        let rows = PRDiffReadingLogic.splitRows(hunk.rows)
        XCTAssertEqual(rows.map { $0.left?.text }, ["ctx", "old1", "old2", nil, "end"])
        XCTAssertEqual(rows.map { $0.right?.text }, ["ctx", "new1", "new2", "new3", "end"])
        XCTAssertEqual(rows[0].left?.oldLine, 10)
        XCTAssertEqual(rows[3].right?.newLine, 13)
    }

    // MARK: Navigation

    func testChangeStopsAreTheStartOfEachChangedBlock() {
        let hunks = RunFilesLogic.parseHunks("""
        @@ -1,6 +1,6 @@
         a
        -b
        +B
         c
         d
        -e
         f
        @@ -40,2 +40,3 @@ func later()
         g
        +h
         i
        """)
        let stops = PRDiffReadingLogic.changeStops(hunks)
        XCTAssertEqual(stops.map(\.anchorKey), ["LEFT:2", "LEFT:5", "RIGHT:41"])
    }

    func testStepClampsAndStartsFromEitherEnd() {
        XCTAssertEqual(PRDiffReadingLogic.step(from: nil, by: 1, count: 3), 0)
        XCTAssertEqual(PRDiffReadingLogic.step(from: nil, by: -1, count: 3), 2)
        XCTAssertEqual(PRDiffReadingLogic.step(from: 2, by: 1, count: 3), 2)
        XCTAssertEqual(PRDiffReadingLogic.step(from: 0, by: -1, count: 3), 0)
        XCTAssertNil(PRDiffReadingLogic.step(from: nil, by: 1, count: 0))
    }

    func testAdjacentPathFollowsReadingOrder() {
        let paths = ["risky.go", "test.go", "docs.md"]
        XCTAssertEqual(PRDiffReadingLogic.adjacentPath(paths, current: "risky.go", step: 1), "test.go")
        XCTAssertNil(PRDiffReadingLogic.adjacentPath(paths, current: "docs.md", step: 1))
        XCTAssertNil(PRDiffReadingLogic.adjacentPath(paths, current: "risky.go", step: -1))
        XCTAssertEqual(PRDiffReadingLogic.adjacentPath(paths, current: nil, step: 1), "risky.go")
    }

    func testReaderStartsOnTheFirstFileThatNeedsReadingAndVMovesOn() {
        let order = ["go.sum", "login.go", "format.go", "README.md"]
        let guide = PRReviewGuide(
            headSha: "abc",
            files: [
                PRGuideFile(path: "go.sum", category: "mechanical", mechanicalReason: "Lockfile", patchHash: "h1"),
                PRGuideFile(path: "login.go", category: "code", level: "high", patchHash: "h2"),
                PRGuideFile(path: "format.go", category: "code", patchHash: "h3", view: "viewed"),
                PRGuideFile(path: "README.md", category: "docs", patchHash: "h4"),
            ]
        )
        XCTAssertEqual(PRDiffReadingLogic.startingPath(order, guide: guide), "login.go")
        XCTAssertEqual(PRDiffReadingLogic.nextUnreadPath(order, after: "login.go", guide: guide), "README.md", "skips the viewed file")
        XCTAssertNil(PRDiffReadingLogic.nextUnreadPath(order, after: "README.md", guide: guide))
        XCTAssertEqual(PRDiffReadingLogic.startingPath(["go.sum"], guide: guide), "go.sum", "falls back to the first file")
        XCTAssertEqual(PRDiffReadingLogic.startingPath(order, guide: nil), "go.sum", "no guide: GitHub's order")
    }

    func testNotesGetALaneOnlyWhenTheCodeStillHasRoom() {
        XCTAssertTrue(PRDiffReadingLogic.notesFitInMargin(width: 1048, split: false), "a 1280pt window less the sidebar")
        XCTAssertFalse(PRDiffReadingLogic.notesFitInMargin(width: 900, split: false))
        XCTAssertFalse(PRDiffReadingLogic.notesFitInMargin(width: 1048, split: true), "split needs both columns readable")
        XCTAssertTrue(PRDiffReadingLogic.notesFitInMargin(width: 1400, split: true))
    }

    // MARK: Hunks

    func testHunkContextAndHiddenLines() {
        let hunks = RunFilesLogic.parseHunks("""
        @@ -41,3 +41,4 @@ func (s *Store) MarkViewed(ctx context.Context) error {
         a
        +b
         c
        @@ -92,1 +96,2 @@ func (s *Store) blobSHA()
         d
        +e
        """)
        XCTAssertEqual(PRDiffReadingLogic.hunkContext(hunks[0].header), "func (s *Store) MarkViewed(ctx context.Context) error {")
        XCTAssertEqual(PRDiffReadingLogic.hunkContext("@@ -1 +1 @@"), "")
        let hidden = PRDiffReadingLogic.hiddenLinesBefore(hunks)
        XCTAssertEqual(hidden[hunks[0].id], 40)
        XCTAssertEqual(hidden[hunks[1].id], 52, "the first hunk ends at new line 43, the second starts at 96")
    }

    // MARK: Margin notes

    func testNotesSitBesideTheirLinesWithoutOverlapping() {
        let tops = PRDiffReadingLogic.stackNotes(desired: [100, 120, nil, 600], heights: [80, 40, 30, 50], spacing: 8)
        XCTAssertEqual(tops, [100, 188, 236, 600])
    }
}
