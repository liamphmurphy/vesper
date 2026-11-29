import Foundation
import XCTest
@testable import VesperCore

final class KnowledgeBaseTests: XCTestCase {
    // MARK: - Codable Round-Trips

    func testKnowledgeBaseAndQueryResultCodableRoundTrip() throws {
        let json = """
        {
          "base_id": "base-1",
          "name": "Sprint Board",
          "view_type": "board",
          "spec": {
            "folder": "Projects/Vesper",
            "view": "board",
            "group_by": "status",
            "board_columns": ["Todo", "In Progress", "Done"],
            "filters": [{"field": "priority", "op": "gte", "value": 2}],
            "sort": [{"field": "word_count", "dir": "desc"}],
            "columns": [
              {"key": "title", "label": "Title", "type": "text"},
              {"key": "status", "label": "Status", "type": "select"},
              {"key": "done", "label": "Done", "type": "checkbox"},
              {"key": "target_pct", "label": "Progress", "type": "computed", "formula": "word_count / target"}
            ],
            "limit": 50
          },
          "columns": [
            {"key": "title", "label": "Title", "type": "text"},
            {"key": "status", "label": "Status", "type": "select"},
            {"key": "done", "label": "Done", "type": "checkbox"},
            {"key": "target_pct", "label": "Progress", "type": "computed"}
          ],
          "discovered_properties": ["status", "priority", "done"],
          "rows": [
            {
              "id": "p-1",
              "title": "Knowledge Bases",
              "path": "Projects/Vesper/Knowledge Bases",
              "folder": "Projects/Vesper",
              "audience": "private",
              "summary": "Structured views over notes",
              "kind": "document",
              "properties": {"status": "In Progress", "priority": 3, "done": false},
              "computed": {"target_pct": 75.5},
              "tags": ["vesper", "design"],
              "word_count": 1510,
              "pending": 1,
              "unresolved": 0,
              "cover_url": "/api/v1/knowledge/assets/a1",
              "updated_at": "2026-11-29T00:00:00Z",
              "version_id": "v-1"
            }
          ],
          "groups": [
            {"key": "Todo", "label": "Todo", "count": 0, "rows": []},
            {"key": "In Progress", "label": "In Progress", "count": 1, "rows": [
              {
                "id": "p-1",
                "title": "Knowledge Bases",
                "path": "Projects/Vesper/Knowledge Bases",
                "folder": "Projects/Vesper",
                "audience": "private",
                "summary": "Structured views over notes",
                "kind": "document",
                "properties": {"status": "In Progress", "priority": 3, "done": false},
                "computed": {"target_pct": 75.5},
                "tags": ["vesper", "design"],
                "word_count": 1510,
                "pending": 1,
                "unresolved": 0,
                "cover_url": "/api/v1/knowledge/assets/a1",
                "updated_at": "2026-11-29T00:00:00Z",
                "version_id": "v-1"
              }
            ]}
          ],
          "total": 1,
          "has_more": false
        }
        """

        let decoded = try JSONDecoder().decode(KnowledgeBaseQueryResult.self, from: Data(json.utf8))
        XCTAssertEqual(decoded.baseId, "base-1")
        XCTAssertEqual(decoded.name, "Sprint Board")
        XCTAssertEqual(decoded.viewType, .board)
        XCTAssertEqual(decoded.spec.groupBy, "status")
        XCTAssertEqual(decoded.spec.boardColumns, ["Todo", "In Progress", "Done"])
        XCTAssertEqual(decoded.discoveredProperties, ["status", "priority", "done"])
        XCTAssertEqual(decoded.rows.count, 1)
        XCTAssertEqual(decoded.rows[0].properties["priority"], .int(3))
        XCTAssertEqual(decoded.rows[0].computed["target_pct"], .double(75.5))
        XCTAssertEqual(decoded.groups.count, 2)
        XCTAssertEqual(decoded.groups[1].rows.first?.id, "p-1")

        let reencoded = try JSONEncoder().encode(decoded)
        let roundTripped = try JSONDecoder().decode(KnowledgeBaseQueryResult.self, from: reencoded)
        XCTAssertEqual(roundTripped, decoded)
    }

    func testKnowledgeBaseDefensiveDecodingAndAPIRequests() throws {
        let minimalBaseJSON = #"{"id":"b-1","name":"Notes"}"#
        let base = try JSONDecoder().decode(KnowledgeBase.self, from: Data(minimalBaseJSON.utf8))
        XCTAssertEqual(base.id, "b-1")
        XCTAssertEqual(base.name, "Notes")
        XCTAssertEqual(base.viewType, .table)
        XCTAssertEqual(base.folder, "")

        XCTAssertEqual(KnowledgeBasesAPI.listBases().path, "/api/v1/knowledge/bases")
        XCTAssertEqual(KnowledgeBasesAPI.getBase(id: "b-1").path, "/api/v1/knowledge/bases/b-1")
        XCTAssertEqual(KnowledgeBasesAPI.getBaseRows(id: "b-1").path, "/api/v1/knowledge/bases/b-1/rows")
        XCTAssertEqual(KnowledgeBasesAPI.queryBase(raw: "view: table").path, "/api/v1/knowledge/bases/query")
        XCTAssertEqual(KnowledgeBasesAPI.updateCells([]).method, "PATCH")
        XCTAssertEqual(KnowledgeBasesAPI.updateCells([]).path, "/api/v1/knowledge/bases/cells")
    }

    // MARK: - Logic: Parsing, Formatting, Filtering, Optimistic Mutations

    func testParseEditValueAcrossColumnTypes() {
        XCTAssertNil(KnowledgeBaseLogic.parseEditValue("   ", columnType: "text"))
        XCTAssertEqual(KnowledgeBaseLogic.parseEditValue("true", columnType: "checkbox"), .bool(true))
        XCTAssertEqual(KnowledgeBaseLogic.parseEditValue("no", columnType: "checkbox"), .bool(false))
        XCTAssertEqual(KnowledgeBaseLogic.parseEditValue("42", columnType: "number"), .int(42))
        XCTAssertEqual(KnowledgeBaseLogic.parseEditValue("3.14", columnType: "number"), .double(3.14))
        XCTAssertEqual(
            KnowledgeBaseLogic.parseEditValue("#alpha, beta,  #gamma ", columnType: "tags"),
            .array([.string("alpha"), .string("beta"), .string("gamma")])
        )
        XCTAssertEqual(KnowledgeBaseLogic.parseEditValue("2026-11-29", columnType: "date"), .string("2026-11-29"))
        XCTAssertEqual(KnowledgeBaseLogic.parseEditValue("In Progress", columnType: "select"), .string("In Progress"))
    }

    func testOptimisticKanbanMoveAndCellUpdate() {
        let row1 = KnowledgeBaseRow(
            id: "r-1",
            title: "Alpha",
            properties: ["status": .string("Todo"), "done": .bool(false)],
            tags: ["work"],
            wordCount: 500
        )
        let row2 = KnowledgeBaseRow(
            id: "r-2",
            title: "Beta",
            properties: ["status": .string("Done"), "done": .bool(true)],
            tags: ["personal"],
            wordCount: 1200
        )
        let initial = KnowledgeBaseQueryResult(
            baseId: "b-1",
            name: "Tasks",
            viewType: .board,
            spec: KnowledgeBaseSpec(view: .board, groupBy: "status", boardColumns: ["Todo", "Done"]),
            rows: [row1, row2],
            groups: [
                KnowledgeBaseBoardGroup(key: "Todo", label: "Todo", count: 1, rows: [row1]),
                KnowledgeBaseBoardGroup(key: "Done", label: "Done", count: 1, rows: [row2]),
            ],
            total: 2
        )

        // Move Alpha from Todo -> Done
        let moved = KnowledgeBaseLogic.moveCard(in: initial, rowId: "r-1", toGroupKey: "Done", groupByField: "status")
        XCTAssertEqual(moved.groups[0].count, 0)
        XCTAssertTrue(moved.groups[0].rows.isEmpty)
        XCTAssertEqual(moved.groups[1].count, 2)
        XCTAssertEqual(moved.groups[1].rows.map(\.id), ["r-2", "r-1"])
        XCTAssertEqual(moved.rows.first(where: { $0.id == "r-1" })?.properties["status"], .string("Done"))

        // Move Alpha to uncategorized (empty key) unsets status
        let uncategorized = KnowledgeBaseLogic.moveCard(in: moved, rowId: "r-1", toGroupKey: "", groupByField: "status")
        XCTAssertNil(uncategorized.rows.first(where: { $0.id == "r-1" })?.properties["status"])
        XCTAssertEqual(uncategorized.groups.last?.key, "")
        XCTAssertEqual(uncategorized.groups.last?.rows.map(\.id), ["r-1"])

        let unsetPayload = KnowledgeBaseLogic.cellUpdateForMove(rowId: "r-1", toGroupKey: "", groupByField: "status")
        XCTAssertEqual(unsetPayload.unset, ["status"])
        XCTAssertNil(unsetPayload.set)

        // Inline cell update on tags keeps row.tags in sync
        let updatedTags = KnowledgeBaseLogic.applyCellUpdate(
            to: initial,
            pageId: "r-1",
            key: "tags",
            value: .array([.string("urgent"), .string("ship")])
        )
        XCTAssertEqual(updatedTags.rows.first(where: { $0.id == "r-1" })?.tags, ["urgent", "ship"])
    }

    // MARK: - Routing

    func testKnowledgeBaseRouting() {
        let registry = NativeRouteRegistry.standard(debug: false)
        let folderMatch = registry.resolve("/knowledge/bases?folder=Projects/Vesper")
        XCTAssertEqual(folderMatch?.screen, .knowledge)
        XCTAssertEqual(
            folderMatch.map(KnowledgeShellLogic.destination(for:)),
            .folderBase(folder: "Projects/Vesper")
        )

        let allNotesMatch = registry.resolve("/knowledge/bases")
        XCTAssertEqual(
            allNotesMatch.map(KnowledgeShellLogic.destination(for:)),
            .folderBase(folder: "")
        )

        let savedBaseMatch = registry.resolve("/knowledge/bases/base-42")
        XCTAssertEqual(savedBaseMatch?.screen, .knowledge)
        XCTAssertEqual(
            savedBaseMatch.map(KnowledgeShellLogic.destination(for:)),
            .base(id: "base-42")
        )

        XCTAssertEqual(KnowledgeShellLogic.baseRoute(id: "base-42"), "/knowledge/bases/base-42")
        XCTAssertEqual(KnowledgeShellLogic.folderBaseRoute(folder: ""), "/knowledge/bases")
        XCTAssertEqual(KnowledgeShellLogic.folderBaseRoute(folder: "Projects"), "/knowledge/bases?folder=Projects")
    }

    // MARK: - MarkdownViewSegmenter ```base Extraction

    func testMarkdownViewSegmenterExtractsBaseBlocksPreservingCodeBlockIndices() {
        let md = """
        Intro text.

        ```python
        x = 1
        ```

        ```base
        folder: Projects
        view: board
        group_by: status
        ```

        ```swift
        let y = 2
        ```
        """
        let doc = MarkdownParser.parse(md, chat: false)
        XCTAssertEqual(doc.codeBlocks.count, 3)

        // Default (extractBaseBlocks: false) keeps legacy behavior
        let legacySegments = MarkdownViewSegmenter.segment(doc, extractCodeBlocks: false, extractTables: true)
        XCTAssertEqual(legacySegments.count, 1)

        // Extracting base blocks without extracting code blocks preserves global code block indices (0 before, 2 after)
        let docSegments = MarkdownViewSegmenter.segment(
            doc,
            extractCodeBlocks: false,
            extractTables: true,
            extractBaseBlocks: true
        )
        XCTAssertEqual(docSegments.count, 3)

        guard case .rich(_, let leadingMap) = docSegments[0] else {
            return XCTFail("Expected leading rich segment")
        }
        XCTAssertEqual(leadingMap, [0])

        guard case .baseBlock(let spec) = docSegments[1] else {
            return XCTFail("Expected extracted baseBlock segment")
        }
        XCTAssertTrue(spec.contains("group_by: status"))

        guard case .rich(_, let trailingMap) = docSegments[2] else {
            return XCTFail("Expected trailing rich segment")
        }
        XCTAssertEqual(trailingMap, [2])

        // Extracting both code blocks and base blocks keeps ```base as .baseBlock and aligns swift at index 2
        let chatSegments = MarkdownViewSegmenter.segment(
            doc,
            extractCodeBlocks: true,
            extractTables: true,
            extractBaseBlocks: true
        )
        XCTAssertEqual(chatSegments.count, 4)
        if case .codeBlock(let idx, let info, _) = chatSegments[1] {
            XCTAssertEqual(idx, 0)
            XCTAssertEqual(info, "python")
        } else {
            XCTFail("Expected python codeBlock at index 0")
        }
        if case .baseBlock = chatSegments[2] {
            // ok
        } else {
            XCTFail("Expected baseBlock at segment 2")
        }
        if case .codeBlock(let idx, let info, _) = chatSegments[3] {
            XCTAssertEqual(idx, 2)
            XCTAssertEqual(info, "swift")
        } else {
            XCTFail("Expected swift codeBlock at index 2")
        }
    }
}
