import Foundation
import XCTest
@testable import VesperCore

final class KnowledgeRichBlockEditorTests: XCTestCase {
    private let sampleStatblock = """
    {"kind":"creature","name":"Umbral Lantern-Wight","size":"Medium","creatureType":"Undead","ac":14,"hp":45}
    """

    private let sampleChart = """
    {"type":"bar","title":"Sessions","categories":["May","Jun"],"series":[{"name":"Hours","values":[4,6]}]}
    """

    func testExtractsRichBlocksAlongsideProseAndTablesWithExactRoundTrip() throws {
        let md = """
        ---
        type: NPC
        cr: "3"
        ---

        # Umbral Lantern-Wight

        Intro prose with a table:

        | Aspect | Value |
        | --- | --- |
        | Role | Sentinel |

        ```statblock
        \(sampleStatblock)
        ```

        ```swift
        let staysProse = true
        ```

        ```mermaid
        graph LR
          A --> B
        ```

        ```base
        source: NPCs
        view: table
        ```

        Closing notes.
        """

        let doc = KnowledgeEditorDocument(markdown: md)
        XCTAssertFalse(doc.isDirty)
        XCTAssertEqual(doc.serialize(), md, "no-op open/save must stay byte-for-byte identical")
        XCTAssertEqual(doc.tableSegmentIndices.count, 1)
        XCTAssertEqual(doc.richBlockSegmentIndices.count, 3)

        let blocks = doc.richBlockSegmentIndices.compactMap { doc.richBlock(at: $0) }
        XCTAssertEqual(blocks.map(\.tag), ["statblock", "mermaid", "base"])

        if case .richBlock(.statblock(let spec)) = blocks[0].payload {
            XCTAssertEqual(spec.name, "Umbral Lantern-Wight")
        } else {
            XCTFail("expected parsed statblock payload, got \(blocks[0].payload)")
        }
        XCTAssertEqual(blocks[1].payload, .embedded(.mermaid))
        XCTAssertEqual(blocks[2].payload, .base)

        // Regular ```swift fence remains in prose.
        let joinedProse = doc.segments.compactMap { seg -> String? in
            if case .prose(let p) = seg { return p.text }
            return nil
        }.joined()
        XCTAssertTrue(joinedProse.contains("let staysProse = true"))
    }

    func testChatOnlyFencesAndUnclosedFencesStayInProse() {
        let md = """
        ```ask
        {"questions":[{"id":"q1","prompt":"Pick one","options":["A","B"]}]}
        ```

        ```choices
        Pick one
        - A
        - B
        ```

        ```statblock
        {"name":"Still typing...
        """

        let doc = KnowledgeEditorDocument(markdown: md)
        XCTAssertTrue(doc.richBlockSegmentIndices.isEmpty)
        XCTAssertEqual(doc.segments.count, 1)
        XCTAssertEqual(doc.serialize(), md)
    }

    func testInvalidRichBlockParsesAsInvalidAndCanBeFixedWithUndoRedo() throws {
        let md = """
        # Chart Note

        ```chart
        {not valid json
        ```

        Tail.
        """

        var doc = KnowledgeEditorDocument(markdown: md)
        XCTAssertEqual(doc.richBlockSegmentIndices, [1])
        let initial = try XCTUnwrap(doc.richBlock(at: 1))
        XCTAssertTrue(initial.payload.isInvalid)
        XCTAssertEqual(doc.serialize(), md)

        XCTAssertTrue(doc.applyRichBlockBody(sampleChart, at: 1))
        XCTAssertTrue(doc.isDirty)
        let fixed = try XCTUnwrap(doc.richBlock(at: 1))
        XCTAssertFalse(fixed.payload.isInvalid)
        if case .chart(let spec) = fixed.payload {
            XCTAssertEqual(spec.title, "Sessions")
        } else {
            XCTFail("expected valid chart payload after fix")
        }

        XCTAssertTrue(doc.undo())
        XCTAssertEqual(doc.serialize(), md)
        XCTAssertTrue(try XCTUnwrap(doc.richBlock(at: 1)).payload.isInvalid)

        XCTAssertTrue(doc.redo())
        XCTAssertFalse(try XCTUnwrap(doc.richBlock(at: 1)).payload.isInvalid)
    }

    func testSerializeEscapesBackticksAndPreservesCRLFAndTildes() throws {
        let crlf = "Before\r\n~~~kv\r\nKey: Value\r\n~~~\r\nAfter\r\n"
        var doc = KnowledgeEditorDocument(markdown: crlf)
        XCTAssertEqual(doc.serialize(), crlf)
        XCTAssertEqual(doc.richBlockSegmentIndices, [1])

        XCTAssertTrue(doc.applyRichBlockBody("Key: Updated\n~~~", at: 1))
        let out = doc.serialize()
        XCTAssertTrue(out.contains("~~~~kv\r\nKey: Updated\r\n~~~\r\n~~~~"), "got: \(out)")
    }

    func testRemoveRichBlockCoalescesAdjacentProseAndSupportsUndo() {
        let md = "Before\n\n```kv\nA: 1\n```\n\nAfter\n"
        var doc = KnowledgeEditorDocument(markdown: md)
        XCTAssertEqual(doc.segments.count, 3)

        XCTAssertTrue(doc.removeRichBlock(at: 1))
        XCTAssertEqual(doc.segments.count, 1)
        XCTAssertEqual(doc.serialize(), "Before\n\n\nAfter\n")

        XCTAssertTrue(doc.undo())
        XCTAssertEqual(doc.segments.count, 3)
        XCTAssertEqual(doc.serialize(), md)
    }

    func testFindMatchesIncludesRichBlocksInDocumentOrder() {
        let md = """
        Lantern in prose.

        | Name | Item |
        | --- | --- |
        | Wight | Lantern |

        ```statblock
        \(sampleStatblock)
        ```

        Final Lantern.
        """

        let doc = KnowledgeEditorDocument(markdown: md)
        let matches = doc.findMatches(query: "lantern")
        XCTAssertEqual(matches.count, 4)
        XCTAssertFalse(matches[0].isInTable)
        XCTAssertFalse(matches[0].isInRichBlock)
        XCTAssertTrue(matches[1].isInTable)
        XCTAssertTrue(matches[2].isInRichBlock)
        XCTAssertFalse(matches[2].isInTable)
        XCTAssertFalse(matches[3].isInTable)
        XCTAssertFalse(matches[3].isInRichBlock)
    }

    func testSupportsSheetRangeAndSheetChartBlocks() {
        let md = """
        ```sheet-range
        {"workbook_id":"wb1","sheet_name":"Sheet1","range":"A1:B3"}
        ```

        ```sheet-chart
        {"workbook_id":"wb1","chart_id":"c1"}
        ```
        """
        let doc = KnowledgeEditorDocument(markdown: md)
        let payloads = doc.richBlockSegmentIndices.compactMap { doc.richBlock(at: $0)?.payload }
        XCTAssertEqual(payloads, [.sheetRange, .sheetChart])
        XCTAssertEqual(doc.serialize(), md)
    }
}
