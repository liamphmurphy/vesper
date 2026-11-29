import XCTest
@testable import VesperCore

final class SheetsTests: XCTestCase {
    // MARK: - SheetsLogic

    func testColumnLabelAndIndexConversion() {
        XCTAssertEqual(SheetsLogic.columnLabel(for: 0), "A")
        XCTAssertEqual(SheetsLogic.columnLabel(for: 25), "Z")
        XCTAssertEqual(SheetsLogic.columnLabel(for: 26), "AA")
        XCTAssertEqual(SheetsLogic.columnLabel(for: 27), "AB")
        XCTAssertEqual(SheetsLogic.columnLabel(for: 51), "AZ")
        XCTAssertEqual(SheetsLogic.columnLabel(for: 52), "BA")
        XCTAssertEqual(SheetsLogic.columnLabel(for: 701), "ZZ")
        XCTAssertEqual(SheetsLogic.columnLabel(for: 702), "AAA")
        XCTAssertEqual(SheetsLogic.columnLabel(for: -1), "")

        XCTAssertEqual(SheetsLogic.columnIndex(for: "A"), 0)
        XCTAssertEqual(SheetsLogic.columnIndex(for: "z"), 25)
        XCTAssertEqual(SheetsLogic.columnIndex(for: "AA"), 26)
        XCTAssertEqual(SheetsLogic.columnIndex(for: "aa"), 26)
        XCTAssertEqual(SheetsLogic.columnIndex(for: "ZZ"), 701)
        XCTAssertEqual(SheetsLogic.columnIndex(for: "AAA"), 702)
        XCTAssertNil(SheetsLogic.columnIndex(for: ""))
        XCTAssertNil(SheetsLogic.columnIndex(for: "A1"))
        XCTAssertNil(SheetsLogic.columnIndex(for: "123"))
        XCTAssertNil(SheetsLogic.columnIndex(for: "ZZZZ"))
    }

    func testCellRefFormattingAndParsing() {
        XCTAssertEqual(SheetsLogic.cellRef(col: 0, row: 1), "A1")
        XCTAssertEqual(SheetsLogic.cellRef(col: 25, row: 10), "Z10")
        XCTAssertEqual(SheetsLogic.cellRef(col: 26, row: 5), "AA5")
        XCTAssertEqual(SheetsLogic.cellRef(col: -3, row: 0), "A1")

        let a1 = SheetsLogic.parseCellRef("A1")
        XCTAssertEqual(a1?.col, 0)
        XCTAssertEqual(a1?.row, 1)

        let anchored = SheetsLogic.parseCellRef(" $aa$42 ")
        XCTAssertEqual(anchored?.col, 26)
        XCTAssertEqual(anchored?.row, 42)

        let mixed = SheetsLogic.parseCellRef("$B12")
        XCTAssertEqual(mixed?.col, 1)
        XCTAssertEqual(mixed?.row, 12)

        XCTAssertNil(SheetsLogic.parseCellRef(""))
        XCTAssertNil(SheetsLogic.parseCellRef("A0"))
        XCTAssertNil(SheetsLogic.parseCellRef("1A"))
        XCTAssertNil(SheetsLogic.parseCellRef("A1:B2"))
        XCTAssertNil(SheetsLogic.parseCellRef("$"))
    }

    func testGridDimensionsCalculation() {
        let emptySheet = SheetTab(id: "s1", name: "Sheet1", cells: [:])
        let minDims = SheetsLogic.gridDimensions(for: emptySheet)
        XCTAssertEqual(minDims.cols, 12)
        XCTAssertEqual(minDims.rows, 30)

        let sparseSheet = SheetTab(
            id: "s2",
            name: "Model",
            cells: [
                "A1": SheetCell(raw: "Header"),
                "P40": SheetCell(raw: "=SUM(B2:B39)"),
            ]
        )
        let expanded = SheetsLogic.gridDimensions(for: sparseSheet, minCols: 12, minRows: 30)
        XCTAssertEqual(expanded.cols, 16) // P is 0-based 15 -> 16 columns
        XCTAssertEqual(expanded.rows, 40)
    }

    func testMoveSelectionClamping() {
        XCTAssertEqual(SheetsLogic.moveSelection(from: "A1", dx: -1, dy: -1, maxCols: 12, maxRows: 30), "A1")
        XCTAssertEqual(SheetsLogic.moveSelection(from: "A1", dx: 1, dy: 2, maxCols: 12, maxRows: 30), "B3")
        XCTAssertEqual(SheetsLogic.moveSelection(from: "L30", dx: 5, dy: 5, maxCols: 12, maxRows: 30), "L30")
        XCTAssertEqual(SheetsLogic.moveSelection(from: "C5", dx: -1, dy: -1, maxCols: 12, maxRows: 30), "B4")
        XCTAssertEqual(SheetsLogic.moveSelection(from: "invalid", dx: 1, dy: 1, maxCols: 12, maxRows: 30), "A1")
    }

    func testSanitizeExportFilenameAndCSVFormatting() {
        XCTAssertEqual(
            SheetsLogic.sanitizeExportFilename("Q4 Budget / 2026", sheetName: "Summary"),
            "Q4-Budget-2026-Summary.csv"
        )
        XCTAssertEqual(
            SheetsLogic.sanitizeExportFilename("   ", sheetName: ""),
            "sheet.csv"
        )

        let evaluated = EvaluatedSheetTab(
            id: "s1",
            name: "Sheet1",
            cells: [
                "A1": EvaluatedSheetCell(raw: "Item", value: .string("Item"), display: "Item"),
                "B1": EvaluatedSheetCell(raw: "Notes, \"Quoted\"", value: .string("Notes, \"Quoted\""), display: "Notes, \"Quoted\""),
                "A2": EvaluatedSheetCell(raw: "Total", value: .string("Total"), display: "Total"),
                "B2": EvaluatedSheetCell(raw: "=1/0", value: nil, display: "", error: "#DIV/0!"),
            ]
        )
        let csv = SheetsLogic.formatCSV(from: evaluated)
        XCTAssertEqual(csv, "Item,\"Notes, \"\"Quoted\"\"\"\nTotal,#DIV/0!\n")
    }

    // MARK: - Codable Round-Trip

    func testWorkbookDetailAndProposalsCodableRoundTrip() throws {
        let json = """
        {
          "workbook": {
            "id": "wb-1",
            "workspace_id": "ws-1",
            "user_id": "u-1",
            "space_id": "sp-1",
            "title": "Q4 Model",
            "description": "Forecast",
            "version": 3,
            "created_at": "2026-11-29T10:00:00Z",
            "updated_at": "2026-11-29T12:00:00Z",
            "sheets": [
              {
                "id": "sheet-1",
                "name": "Revenue",
                "cells": {
                  "A1": { "raw": "Month", "format": { "bold": true, "align": "left" } },
                  "B1": { "raw": "12000", "format": { "kind": "currency", "currency": "USD", "decimals": 2 } },
                  "B2": { "raw": "=B1*12" }
                },
                "column_widths": { "A": 140 },
                "frozen_rows": 1,
                "frozen_cols": 0
              }
            ]
          },
          "evaluated": {
            "sheets": [
              {
                "id": "sheet-1",
                "name": "Revenue",
                "row_count": 2,
                "col_count": 2,
                "cells": {
                  "A1": { "raw": "Month", "value": "Month", "display": "Month", "format": { "bold": true, "align": "left" } },
                  "B1": { "raw": "12000", "value": 12000, "display": "$12,000.00", "format": { "kind": "currency", "currency": "USD", "decimals": 2 } },
                  "B2": { "raw": "=B1*12", "value": 144000, "display": "144000" },
                  "C2": { "raw": "=1/0", "value": null, "display": "#DIV/0!", "error": "#DIV/0!" }
                }
              }
            ]
          },
          "proposals": [
            {
              "id": "prop-1",
              "workspace_id": "ws-1",
              "workbook_id": "wb-1",
              "user_id": "u-1",
              "summary": "Add annual summary row",
              "status": "pending",
              "base_version": 3,
              "created_at": "2026-11-29T12:05:00Z",
              "ops": [
                { "op": "set_cell", "sheet": "Revenue", "cell": "A5", "raw": "Annual" },
                { "op": "set_cell", "sheet": "Revenue", "cell": "B5", "raw": "=SUM(B1:B4)" }
              ],
              "diff": [
                {
                  "sheet": "Revenue",
                  "cell": "A5",
                  "old_raw": "",
                  "new_raw": "Annual",
                  "old_display": "",
                  "new_display": "Annual",
                  "kind": "added"
                }
              ]
            }
          ]
        }
        """.data(using: .utf8)!

        let detail = try JSONDecoder().decode(SheetWorkbookDetail.self, from: json)
        XCTAssertEqual(detail.workbook.id, "wb-1")
        XCTAssertEqual(detail.workbook.spaceId, "sp-1")
        XCTAssertEqual(detail.workbook.version, 3)
        XCTAssertEqual(detail.workbook.sheets.count, 1)
        XCTAssertEqual(detail.workbook.sheets[0].cells["A1"]?.format?.bold, true)
        XCTAssertEqual(detail.workbook.sheets[0].cells["B1"]?.format?.decimals, 2)
        XCTAssertEqual(detail.workbook.sheets[0].columnWidths["A"], 140)

        let evalSheet = detail.evaluated.sheets[0]
        XCTAssertEqual(evalSheet.rowCount, 2)
        XCTAssertEqual(evalSheet.cells["B2"]?.display, "144000")
        XCTAssertEqual(evalSheet.cells["B2"]?.isFormula, true)
        XCTAssertEqual(evalSheet.cells["B2"]?.isNumeric, true)
        XCTAssertEqual(evalSheet.cells["C2"]?.error, "#DIV/0!")
        XCTAssertEqual(evalSheet.cells["C2"]?.hasError, true)
        XCTAssertNil(evalSheet.cells["C2"]?.value)

        XCTAssertEqual(detail.proposals.count, 1)
        XCTAssertEqual(detail.proposals[0].diff.count, 1)
        XCTAssertEqual(detail.proposals[0].diff[0].newDisplay, "Annual")

        let encoded = try JSONEncoder().encode(detail)
        let roundTripped = try JSONDecoder().decode(SheetWorkbookDetail.self, from: encoded)
        XCTAssertEqual(roundTripped, detail)
    }

    func testWorkbookListAndApplyProposalDecoding() throws {
        let listJSON = """
        {
          "workbooks": [
            {
              "id": "wb-1",
              "workspace_id": "ws-1",
              "user_id": "u-1",
              "title": "Hiring Plan",
              "description": "Headcount",
              "version": 2,
              "sheet_count": 2,
              "sheet_names": ["Summary", "Roles"],
              "created_at": "2026-11-29T00:00:00Z",
              "updated_at": "2026-11-29T01:00:00Z"
            }
          ]
        }
        """.data(using: .utf8)!

        let list = try JSONDecoder().decode(SheetWorkbookListResponse.self, from: listJSON)
        XCTAssertEqual(list.workbooks.count, 1)
        XCTAssertEqual(list.workbooks[0].sheetCount, 2)
        XCTAssertEqual(list.workbooks[0].sheetNames, ["Summary", "Roles"])

        let applyJSON = """
        {
          "workbook": {
            "workbook": { "id": "wb-1", "title": "Hiring Plan", "version": 3, "sheets": [] },
            "evaluated": { "sheets": [] },
            "proposals": []
          },
          "proposal": {
            "id": "prop-1",
            "workbook_id": "wb-1",
            "summary": "Add roles",
            "status": "applied",
            "base_version": 2,
            "ops": []
          }
        }
        """.data(using: .utf8)!

        let applied = try JSONDecoder().decode(ApplySheetProposalResult.self, from: applyJSON)
        XCTAssertEqual(applied.workbook.workbook.version, 3)
        XCTAssertEqual(applied.proposal.status, "applied")
    }

    // MARK: - API Request Builders

    func testSheetsAPIRequestPathsAndMethods() throws {
        let listReq = SheetsAPI.listWorkbooks(query: "budget", spaceId: "sp-1", limit: 25)
        XCTAssertEqual(listReq.method, "GET")
        XCTAssertEqual(listReq.path, "/api/v1/sheets")
        XCTAssertEqual(listReq.pathAndQuery, "/api/v1/sheets?q=budget&space_id=sp-1&limit=25")

        let createReq = SheetsAPI.createWorkbook(title: "Tracker", description: "Ops")
        XCTAssertEqual(createReq.method, "POST")
        XCTAssertEqual(createReq.path, "/api/v1/sheets")

        let getReq = SheetsAPI.getWorkbook(id: "wb-123")
        XCTAssertEqual(getReq.method, "GET")
        XCTAssertEqual(getReq.path, "/api/v1/sheets/wb-123")

        let patchReq = SheetsAPI.updateWorkbookMeta(id: "wb-123", title: "Renamed")
        XCTAssertEqual(patchReq.method, "PATCH")
        XCTAssertEqual(patchReq.path, "/api/v1/sheets/wb-123")

        let deleteReq = SheetsAPI.deleteWorkbook(id: "wb-123")
        XCTAssertEqual(deleteReq.method, "DELETE")
        XCTAssertEqual(deleteReq.path, "/api/v1/sheets/wb-123")
        _ = try deleteReq.decoding.decode(Data())

        let mutateReq = SheetsAPI.mutateWorkbook(
            id: "wb-123",
            baseVersion: 4,
            ops: [.setCell(sheet: "Sheet1", cell: "B2", raw: "=SUM(A1:A5)")]
        )
        XCTAssertEqual(mutateReq.method, "POST")
        XCTAssertEqual(mutateReq.path, "/api/v1/sheets/wb-123/mutate")
        let (mutateData, mutateCT) = try XCTUnwrap(mutateReq.body?.encode())
        XCTAssertEqual(mutateCT, "application/json")
        let mutateObj = try XCTUnwrap(JSONSerialization.jsonObject(with: mutateData) as? [String: Any])
        XCTAssertEqual(mutateObj["base_version"] as? Int, 4)

        let importReq = SheetsAPI.importCSV(id: "wb-123", sheet: "Q1", csv: "a,b\n1,2")
        XCTAssertEqual(importReq.method, "POST")
        XCTAssertEqual(importReq.path, "/api/v1/sheets/wb-123/import-csv")
        let (importData, _) = try XCTUnwrap(importReq.body?.encode())
        let importObj = try XCTUnwrap(JSONSerialization.jsonObject(with: importData) as? [String: Any])
        XCTAssertEqual(importObj["sheet_name"] as? String, "Q1")
        XCTAssertEqual(importObj["csv"] as? String, "a,b\n1,2")

        let applyReq = SheetsAPI.applyProposal(workbookId: "wb-123", proposalId: "prop-9")
        XCTAssertEqual(applyReq.method, "POST")
        XCTAssertEqual(applyReq.path, "/api/v1/sheets/wb-123/proposals/prop-9/apply")

        let rejectReq = SheetsAPI.rejectProposal(workbookId: "wb-123", proposalId: "prop-9")
        XCTAssertEqual(rejectReq.method, "POST")
        XCTAssertEqual(rejectReq.path, "/api/v1/sheets/wb-123/proposals/prop-9/reject")

        let evalReq = SheetsAPI.evaluateFormula(workbookId: "wb-123", sheet: "Sheet1", formula: "=1+2")
        XCTAssertEqual(evalReq.method, "POST")
        XCTAssertEqual(evalReq.path, "/api/v1/sheets/wb-123/evaluate")
    }
}
