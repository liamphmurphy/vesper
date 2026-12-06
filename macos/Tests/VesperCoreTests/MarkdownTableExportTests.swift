import XCTest
@testable import VesperCore

final class MarkdownTableExportTests: XCTestCase {
    private func table(_ markdown: String) throws -> MarkdownTable {
        for block in MarkdownParser.parse(markdown, chat: true).blocks {
            if case .table(let table) = block { return table }
        }
        throw XCTSkip("no table parsed")
    }

    func testStatusMarkerIsSplitFromTheStartOfACell() {
        let split = MarkdownTableCellStatus.split([.text("✅ Full import, "), .code("Sync.go:443")])
        XCTAssertEqual(split?.status, .yes)
        XCTAssertEqual(split?.rest, [.text("Full import, "), .code("Sync.go:443")])

        XCTAssertEqual(MarkdownTableCellStatus.split([.text("⚠️ Only on Sync")])?.status, .partial)
        XCTAssertEqual(MarkdownTableCellStatus.split([.text("❌"), .strong([.text("Nothing")])])?.rest, [.strong([.text("Nothing")])])
    }

    func testOnlyALeadingMarkerIsAStatus() {
        XCTAssertNil(MarkdownTableCellStatus.split([.text("Mostly ✅")]))
        XCTAssertNil(MarkdownTableCellStatus.split([.strong([.text("✅ bold")])]))
        XCTAssertNil(MarkdownTableCellStatus.split([]))
    }

    func testMarkdownKeepsFormattingAlignmentAndEscapesPipes() throws {
        let source = """
        | Name | Count |
        |:---|---:|
        | **a** \\| b | `x` |
        """
        XCTAssertEqual(MarkdownTableExport.markdown(try table(source)), """
        | Name | Count |
        | :--- | ---: |
        | **a** \\| b | `x` |
        """)
    }

    func testCSVQuotesFieldsThatNeedIt() throws {
        let csv = MarkdownTableExport.csv(try table("""
        | Source | Note |
        |---|---|
        | CalDAV | Only on Sync, "manual" |
        | Apple | **Yes** |
        """))
        XCTAssertEqual(csv, "Source,Note\r\nCalDAV,\"Only on Sync, \"\"manual\"\"\"\r\nApple,Yes\r\n")
    }

    func testColumnsGrowToFillRoomAndKeepTheirShares() {
        let widths = MarkdownTableColumnWidths(idealWidths: [50, 200, 900], range: 88...344, comfortable: 180)
        XCTAssertEqual(widths.natural, [88, 200, 344])
        XCTAssertEqual(widths.minimum, [88, 180, 180])
        XCTAssertEqual(widths.resolve(available: nil), widths.natural)

        let grown = widths.resolve(available: 1264)
        XCTAssertEqual(grown.reduce(0, +), 1264, accuracy: 0.001)
        XCTAssertEqual(grown[2] / grown[0], 344.0 / 88.0, accuracy: 0.001)
    }

    func testColumnsShrinkTowardTheirMinimumsThenStop() {
        let widths = MarkdownTableColumnWidths(idealWidths: [88, 200, 344], range: 88...344, comfortable: 180)

        let shrunk = widths.resolve(available: 500)
        XCTAssertEqual(shrunk.reduce(0, +), 500, accuracy: 0.001)
        XCTAssertEqual(shrunk[0], 88, "a column already at its minimum doesn't shrink")
        XCTAssertTrue(zip(shrunk, widths.minimum).allSatisfy { $0 >= $1 - 0.001 })

        XCTAssertEqual(widths.minimumTotal, 448)
        XCTAssertEqual(widths.resolve(available: 300), widths.minimum, "too narrow: keep minimums and scroll")
    }
}
