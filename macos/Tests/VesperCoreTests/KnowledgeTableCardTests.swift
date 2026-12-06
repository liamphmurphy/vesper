import Foundation
import XCTest
@testable import VesperCore

final class KnowledgeTableCardTests: XCTestCase {
    func testParsedMarkdownTablePreservesAlignmentsInlineFormattingStatusPillsAndWikiLinks() throws {
        let md = """
        | Feature | Status | Owner | Notes |
        | :--- | :---: | ---: | --- |
        | **Auth** | ✅ Done | [[Team/Alice\\|Alice]] | Uses `OAuth2` |
        | Sync | ⚠️ Partial | [[Bob]] | See [spec](https://example.com) |
        | Export | ❌ Blocked | — | ~~legacy~~ |
        """

        let doc = KnowledgeEditorDocument(markdown: md)
        let table = try XCTUnwrap(doc.table(at: 0))
        let (parsed, wikiRefs) = table.parsedMarkdownTable()

        XCTAssertEqual(parsed.alignments, [.left, .center, .right, nil])
        XCTAssertEqual(parsed.header.count, 4)
        XCTAssertEqual(parsed.rows.count, 3)

        // Status emojis split into MarkdownTableCellStatus pills just like Chat tables.
        XCTAssertEqual(MarkdownTableCellStatus.split(parsed.rows[0][1])?.status, .yes)
        XCTAssertEqual(MarkdownTableCellStatus.split(parsed.rows[1][1])?.status, .partial)
        XCTAssertEqual(MarkdownTableCellStatus.split(parsed.rows[2][1])?.status, .no)

        // Inline formatting and wikilinks are preserved.
        XCTAssertEqual(parsed.rows[0][0], [.strong([.text("Auth")])])
        XCTAssertEqual(wikiRefs, ["Team/Alice|Alice", "Bob"])

        // Converting does not mutate or dirty the underlying KnowledgeEditorDocument.
        XCTAssertFalse(doc.isDirty)
        XCTAssertEqual(doc.serialize(), md)
    }

    func testParsedMarkdownTableReflectsGridEditsAndHeaderOnlyTables() throws {
        let md = """
        | Col A | Col B |
        | --- | --- |
        """
        var doc = KnowledgeEditorDocument(markdown: md)
        let headerOnly = try XCTUnwrap(doc.table(at: 0))
        let (initial, _) = headerOnly.parsedMarkdownTable()
        XCTAssertEqual(initial.header.count, 2)
        XCTAssertTrue(initial.rows.isEmpty)

        XCTAssertTrue(doc.editTable(at: 0, description: "Add row") { $0.addRow() })
        XCTAssertTrue(doc.editTableCell(at: 0, row: 1, column: 0, text: "✅ Ready"))
        XCTAssertTrue(doc.editTableCell(at: 0, row: 1, column: 1, text: "[[Projects/Vesper]]"))

        let updated = try XCTUnwrap(doc.table(at: 0))
        let (afterEdit, refs) = updated.parsedMarkdownTable()
        XCTAssertEqual(afterEdit.rows.count, 1)
        XCTAssertEqual(MarkdownTableCellStatus.split(afterEdit.rows[0][0])?.status, .yes)
        XCTAssertEqual(refs, ["Projects/Vesper"])
    }
}
