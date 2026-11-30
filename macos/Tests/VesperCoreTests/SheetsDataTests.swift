import XCTest
@testable import VesperCore

final class SheetsDataTests: XCTestCase {
    // MARK: - Base Binding & Push Decoding

    func testSheetBaseBindingAndPushDecoding() throws {
        let bindingJSON = """
        {
          "bindings": [
            {
              "id": "b-1",
              "workspace_id": "ws-1",
              "user_id": "u-1",
              "workbook_id": "wb-1",
              "sheet_name": "Projects",
              "base_id": "kb-42",
              "base_name": "Active Projects",
              "query_json": { "folder": "projects" },
              "columns": ["_page_path", "title", "status", "owner"],
              "two_way": true,
              "last_synced_at": "2026-11-30T05:10:00Z",
              "created_at": "2026-11-29T10:00:00Z",
              "updated_at": "2026-11-30T05:10:00Z"
            }
          ]
        }
        """

        let list = try JSONDecoder().decode(SheetBaseBindingListResponse.self, from: Data(bindingJSON.utf8))
        XCTAssertEqual(list.bindings.count, 1)
        let b = try XCTUnwrap(list.bindings.first)
        XCTAssertEqual(b.id, "b-1")
        XCTAssertEqual(b.sheetName, "Projects")
        XCTAssertEqual(b.baseId, "kb-42")
        XCTAssertEqual(b.baseName, "Active Projects")
        XCTAssertEqual(b.columns, ["_page_path", "title", "status", "owner"])
        XCTAssertTrue(b.twoWay)
        XCTAssertEqual(b.lastSyncedAt, "2026-11-30T05:10:00Z")

        let pushJSON = """
        {
          "binding_id": "b-1",
          "sheet_name": "Projects",
          "results": [
            { "cell": "C2", "page_path": "projects/alpha.md", "property": "status", "status": "applied" },
            { "cell": "C3", "page_path": "projects/beta.md", "property": "status", "status": "paused", "reason": "persona edits are paused on this page" }
          ],
          "applied": 1,
          "suggested": 0,
          "paused": 1,
          "refused": 0
        }
        """
        let push = try JSONDecoder().decode(SheetBasePushResult.self, from: Data(pushJSON.utf8))
        XCTAssertEqual(push.bindingId, "b-1")
        XCTAssertEqual(push.applied, 1)
        XCTAssertEqual(push.paused, 1)
        XCTAssertEqual(push.results.count, 2)
        XCTAssertEqual(push.results[1].status, "paused")
    }

    // MARK: - Data Feed & Smart Import Decoding

    func testSheetDataFeedAndSmartImportDecoding() throws {
        let feedJSON = """
        {
          "feeds": [
            {
              "id": "f-1",
              "workspace_id": "ws-1",
              "user_id": "u-1",
              "workbook_id": "wb-1",
              "sheet_name": "Transactions",
              "name": "Bank Feed",
              "kind": "http_request",
              "http_request_id": "req-99",
              "json_path": "data.items",
              "dedup_columns": ["fitid"],
              "category_rules": [
                { "pattern": "Whole Foods", "match_mode": "contains", "category": "Groceries" }
              ],
              "auto_categorize_local": true,
              "schedule_minutes": 60,
              "last_run_at": "2026-11-30T04:00:00Z",
              "last_status": "ok",
              "last_error": "",
              "rows_imported": 42,
              "created_at": "2026-11-28T00:00:00Z",
              "updated_at": "2026-11-30T04:00:00Z"
            }
          ]
        }
        """

        let feedList = try JSONDecoder().decode(SheetDataFeedListResponse.self, from: Data(feedJSON.utf8))
        let feed = try XCTUnwrap(feedList.feeds.first)
        XCTAssertEqual(feed.id, "f-1")
        XCTAssertEqual(feed.httpRequestId, "req-99")
        XCTAssertEqual(feed.jsonPath, "data.items")
        XCTAssertEqual(feed.dedupColumns, ["fitid"])
        XCTAssertEqual(feed.categoryRules.count, 1)
        XCTAssertEqual(feed.categoryRules[0].category, "Groceries")
        XCTAssertTrue(feed.autoCategorizeLocal)
        XCTAssertEqual(feed.rowsImported, 42)

        let importJSON = """
        {
          "workbook": {
            "workbook": {
              "id": "wb-1",
              "title": "Finances",
              "version": 4,
              "sheets": []
            },
            "evaluated": { "sheets": [] },
            "proposals": []
          },
          "sheet_name": "Transactions",
          "rows_parsed": 25,
          "rows_imported": 20,
          "rows_skipped_dup": 5,
          "rows_categorized_rule": 14,
          "rows_categorized_local": 6
        }
        """
        let imp = try JSONDecoder().decode(SheetSmartImportResult.self, from: Data(importJSON.utf8))
        XCTAssertEqual(imp.sheetName, "Transactions")
        XCTAssertEqual(imp.rowsParsed, 25)
        XCTAssertEqual(imp.rowsImported, 20)
        XCTAssertEqual(imp.rowsSkippedDup, 5)
        XCTAssertEqual(imp.rowsCategorizedRule, 14)
        XCTAssertEqual(imp.rowsCategorizedLocal, 6)
        XCTAssertEqual(imp.totalCategorized, 20)
    }

    // MARK: - Evaluated Chart & Pivot Decoding

    func testEvaluatedChartAndPivotDecoding() throws {
        let chartJSON = """
        {
          "chart": {
            "id": "ch-1",
            "workspace_id": "ws-1",
            "user_id": "u-1",
            "workbook_id": "wb-1",
            "sheet_name": "Cashflow",
            "title": "Q4 Bridge",
            "chart_type": "waterfall",
            "range_a1": "A1:B5",
            "category_col": "Item",
            "value_cols": ["Delta"],
            "options": {},
            "position": 0,
            "created_at": "2026-11-30T01:00:00Z",
            "updated_at": "2026-11-30T01:00:00Z"
          },
          "categories": ["Start", "Sales", "Costs"],
          "series": [
            { "name": "Delta", "values": [1000, 450, -300], "color_hint": "#6366f1" }
          ],
          "waterfall": [
            { "label": "Start", "delta": 1000, "start": 0, "end": 1000 },
            { "label": "Sales", "delta": 450, "start": 1000, "end": 1450 },
            { "label": "Costs", "delta": -300, "start": 1450, "end": 1150 },
            { "label": "Total", "delta": 1150, "start": 0, "end": 1150, "is_total": true }
          ],
          "slices": [
            { "label": "Start", "value": 1000, "percent": 57.14, "color_hint": "#6366f1" }
          ],
          "total": 1150
        }
        """

        let evaluated = try JSONDecoder().decode(SheetEvaluatedChart.self, from: Data(chartJSON.utf8))
        XCTAssertEqual(evaluated.chart.chartType, .waterfall)
        XCTAssertEqual(evaluated.categories, ["Start", "Sales", "Costs"])
        XCTAssertEqual(evaluated.series.count, 1)
        XCTAssertEqual(evaluated.waterfall.count, 4)
        XCTAssertTrue(evaluated.waterfall[3].isTotal)
        XCTAssertEqual(evaluated.total, 1150)

        let pivotJSON = """
        {
          "sheet_name": "Transactions",
          "row_field": "category",
          "col_field": "month",
          "value_field": "amount",
          "agg": "sum",
          "col_keys": ["2026-10", "2026-11"],
          "rows": [
            { "key": "Groceries", "values": { "2026-10": 320.5, "2026-11": 280.0 }, "total": 600.5, "count": 9 }
          ],
          "col_totals": { "2026-10": 320.5, "2026-11": 280.0 },
          "grand_total": 600.5,
          "total_rows": 9
        }
        """

        let pivot = try JSONDecoder().decode(SheetPivotResult.self, from: Data(pivotJSON.utf8))
        XCTAssertEqual(pivot.sheetName, "Transactions")
        XCTAssertEqual(pivot.rowField, "category")
        XCTAssertEqual(pivot.colField, "month")
        XCTAssertEqual(pivot.colKeys, ["2026-10", "2026-11"])
        XCTAssertEqual(pivot.rows.count, 1)
        XCTAssertEqual(pivot.rows[0].values["2026-10"], 320.5)
        XCTAssertEqual(pivot.grandTotal, 600.5)
        XCTAssertEqual(pivot.totalRows, 9)
    }

    // MARK: - SheetEmbedSpec Parsing (JSON & YAML)

    func testSheetEmbedSpecParsesJSONBlocks() {
        let rangeJSON = """
        {
          "workbook_id": "11111111-2222-3333-4444-555555555555",
          "sheet": "Budget",
          "range": "A1:D10",
          "title": "Q4 Budget Slice"
        }
        """
        let rangeSpec = SheetEmbedSpec.parse(rangeJSON)
        XCTAssertEqual(rangeSpec?.workbookId, "11111111-2222-3333-4444-555555555555")
        XCTAssertEqual(rangeSpec?.sheet, "Budget")
        XCTAssertEqual(rangeSpec?.range, "A1:D10")
        XCTAssertEqual(rangeSpec?.title, "Q4 Budget Slice")

        let chartJSON = """
        {
          "workbookId": "wb-99",
          "chartId": "ch-7",
          "title": "Burn Rate",
          "height": 280
        }
        """
        let chartSpec = SheetEmbedSpec.parse(chartJSON)
        XCTAssertEqual(chartSpec?.workbookId, "wb-99")
        XCTAssertEqual(chartSpec?.chartId, "ch-7")
        XCTAssertEqual(chartSpec?.title, "Burn Rate")
        XCTAssertEqual(chartSpec?.height, 280)
    }

    func testSheetEmbedSpecParsesYAMLBlocks() {
        let rangeYAML = """
        # Embedded live range
        workbook_id: wb-abc-123
        sheet: "Transactions"
        range: 'A1:E20' # top 20 rows
        title: Recent Spend
        """
        let rangeSpec = SheetEmbedSpec.parse(rangeYAML)
        XCTAssertEqual(rangeSpec?.workbookId, "wb-abc-123")
        XCTAssertEqual(rangeSpec?.sheet, "Transactions")
        XCTAssertEqual(rangeSpec?.range, "A1:E20")
        XCTAssertEqual(rangeSpec?.title, "Recent Spend")

        let chartYAML = """
        workbook_id: wb-abc-123
        chart_id: ch-xyz-456
        title: "Monthly Breakdown"
        height: 300
        """
        let chartSpec = SheetEmbedSpec.parse(chartYAML)
        XCTAssertEqual(chartSpec?.workbookId, "wb-abc-123")
        XCTAssertEqual(chartSpec?.chartId, "ch-xyz-456")
        XCTAssertEqual(chartSpec?.title, "Monthly Breakdown")
        XCTAssertEqual(chartSpec?.height, 300)

        XCTAssertNil(SheetEmbedSpec.parse(""))
        XCTAssertNil(SheetEmbedSpec.parse("sheet: Budget\nrange: A1:B2"))
    }

    // MARK: - API Route Builders

    func testSheetsDataAPIRouteBuilders() {
        let rangeReq = SheetsDataAPI.queryRange(workbookId: "wb-1", sheet: "Summary", range: "A1:C5")
        XCTAssertEqual(rangeReq.method, "GET")
        XCTAssertEqual(rangeReq.path, "/api/v1/sheets/wb-1/range")
        XCTAssertEqual(rangeReq.query.first(where: { $0.name == "sheet" })?.value, "Summary")
        XCTAssertEqual(rangeReq.query.first(where: { $0.name == "range" })?.value, "A1:C5")

        let evalReq = SheetsDataAPI.evaluateChart(workbookId: "wb-1", chartId: "ch-2")
        XCTAssertEqual(evalReq.method, "GET")
        XCTAssertEqual(evalReq.path, "/api/v1/sheets/wb-1/charts/ch-2/data")

        let pushReq = SheetsDataAPI.pushBaseEdits(
            workbookId: "wb-1",
            bindingId: "b-1",
            sheetName: "Projects",
            edits: [SheetBasePushEdit(cell: "C2", value: .string("done"))]
        )
        XCTAssertEqual(pushReq.method, "POST")
        XCTAssertEqual(pushReq.path, "/api/v1/sheets/wb-1/bindings/b-1/push")
    }
}
