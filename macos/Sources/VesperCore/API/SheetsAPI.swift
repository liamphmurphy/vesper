import Foundation
import VesperClient

// MARK: - Native Sheets Models

/// Display formatting and visual styling for a single spreadsheet cell.
public struct SheetCellFormat: Codable, Sendable, Equatable, Hashable {
    public var kind: String?
    public var decimals: Int?
    public var currency: String?
    public var bold: Bool
    public var italic: Bool
    public var align: String?
    public var bgColor: String?
    public var textColor: String?

    enum CodingKeys: String, CodingKey {
        case kind, decimals, currency, bold, italic, align
        case bgColor = "bg_color"
        case textColor = "text_color"
    }

    public init(
        kind: String? = nil,
        decimals: Int? = nil,
        currency: String? = nil,
        bold: Bool = false,
        italic: Bool = false,
        align: String? = nil,
        bgColor: String? = nil,
        textColor: String? = nil
    ) {
        self.kind = kind
        self.decimals = decimals
        self.currency = currency
        self.bold = bold
        self.italic = italic
        self.align = align
        self.bgColor = bgColor
        self.textColor = textColor
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        kind = try c.decodeIfPresent(String.self, forKey: .kind)
        decimals = try c.decodeIfPresent(Int.self, forKey: .decimals)
        currency = try c.decodeIfPresent(String.self, forKey: .currency)
        bold = try c.decodeIfPresent(Bool.self, forKey: .bold) ?? false
        italic = try c.decodeIfPresent(Bool.self, forKey: .italic) ?? false
        align = try c.decodeIfPresent(String.self, forKey: .align)
        bgColor = try c.decodeIfPresent(String.self, forKey: .bgColor)
        textColor = try c.decodeIfPresent(String.self, forKey: .textColor)
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encodeIfPresent(kind, forKey: .kind)
        try c.encodeIfPresent(decimals, forKey: .decimals)
        try c.encodeIfPresent(currency, forKey: .currency)
        if bold { try c.encode(bold, forKey: .bold) }
        if italic { try c.encode(italic, forKey: .italic) }
        try c.encodeIfPresent(align, forKey: .align)
        try c.encodeIfPresent(bgColor, forKey: .bgColor)
        try c.encodeIfPresent(textColor, forKey: .textColor)
    }
}

/// Raw user or agent input plus optional display formatting for a cell.
public struct SheetCell: Codable, Sendable, Equatable, Hashable {
    public var raw: String
    public var format: SheetCellFormat?

    enum CodingKeys: String, CodingKey {
        case raw, format
    }

    public init(raw: String = "", format: SheetCellFormat? = nil) {
        self.raw = raw
        self.format = format
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        raw = try c.decodeIfPresent(String.self, forKey: .raw) ?? ""
        format = try c.decodeIfPresent(SheetCellFormat.self, forKey: .format)
    }
}

/// A single worksheet inside a workbook.
public struct SheetTab: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var name: String
    public var cells: [String: SheetCell]
    public var columnWidths: [String: Int]
    public var frozenRows: Int
    public var frozenCols: Int

    enum CodingKeys: String, CodingKey {
        case id, name, cells
        case columnWidths = "column_widths"
        case frozenRows = "frozen_rows"
        case frozenCols = "frozen_cols"
    }

    public init(
        id: String = "",
        name: String = "Sheet1",
        cells: [String: SheetCell] = [:],
        columnWidths: [String: Int] = [:],
        frozenRows: Int = 0,
        frozenCols: Int = 0
    ) {
        self.id = id
        self.name = name
        self.cells = cells
        self.columnWidths = columnWidths
        self.frozenRows = frozenRows
        self.frozenCols = frozenCols
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        cells = try c.decodeIfPresent([String: SheetCell].self, forKey: .cells) ?? [:]
        columnWidths = try c.decodeIfPresent([String: Int].self, forKey: .columnWidths) ?? [:]
        frozenRows = try c.decodeIfPresent(Int.self, forKey: .frozenRows) ?? 0
        frozenCols = try c.decodeIfPresent(Int.self, forKey: .frozenCols) ?? 0
    }
}

/// Persistent spreadsheet workbook model.
public struct SheetWorkbook: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var spaceId: String?
    public var title: String
    public var description: String
    public var sheets: [SheetTab]
    public var version: Int
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, title, description, sheets, version
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case spaceId = "space_id"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String = "",
        workspaceId: String = "",
        userId: String = "",
        spaceId: String? = nil,
        title: String = "",
        description: String = "",
        sheets: [SheetTab] = [],
        version: Int = 1,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.spaceId = spaceId
        self.title = title
        self.description = description
        self.sheets = sheets
        self.version = version
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        spaceId = try c.decodeIfPresent(String.self, forKey: .spaceId)
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        description = try c.decodeIfPresent(String.self, forKey: .description) ?? ""
        sheets = try c.decodeIfPresent([SheetTab].self, forKey: .sheets) ?? []
        version = try c.decodeIfPresent(Int.self, forKey: .version) ?? 1
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

/// Lightweight listing entry for a workbook.
public struct SheetWorkbookSummary: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var spaceId: String?
    public var title: String
    public var description: String
    public var version: Int
    public var sheetCount: Int
    public var sheetNames: [String]
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, title, description, version
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case spaceId = "space_id"
        case sheetCount = "sheet_count"
        case sheetNames = "sheet_names"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String = "",
        workspaceId: String = "",
        userId: String = "",
        spaceId: String? = nil,
        title: String = "",
        description: String = "",
        version: Int = 1,
        sheetCount: Int = 0,
        sheetNames: [String] = [],
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.spaceId = spaceId
        self.title = title
        self.description = description
        self.version = version
        self.sheetCount = sheetCount
        self.sheetNames = sheetNames
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        spaceId = try c.decodeIfPresent(String.self, forKey: .spaceId)
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        description = try c.decodeIfPresent(String.self, forKey: .description) ?? ""
        version = try c.decodeIfPresent(Int.self, forKey: .version) ?? 1
        sheetCount = try c.decodeIfPresent(Int.self, forKey: .sheetCount) ?? 0
        sheetNames = try c.decodeIfPresent([String].self, forKey: .sheetNames) ?? []
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

/// Response wrapper for `GET /api/v1/sheets`.
public struct SheetWorkbookListResponse: Codable, Sendable, Equatable, Hashable {
    public var workbooks: [SheetWorkbookSummary]

    enum CodingKeys: String, CodingKey {
        case workbooks
    }

    public init(workbooks: [SheetWorkbookSummary] = []) {
        self.workbooks = workbooks
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        workbooks = try c.decodeIfPresent([SheetWorkbookSummary].self, forKey: .workbooks) ?? []
    }
}

/// Computed output of a single evaluated cell.
public struct EvaluatedSheetCell: Codable, Sendable, Equatable, Hashable {
    public var raw: String
    public var value: JSONValue?
    public var display: String
    public var error: String?
    public var format: SheetCellFormat?

    enum CodingKeys: String, CodingKey {
        case raw, value, display, error, format
    }

    public init(
        raw: String = "",
        value: JSONValue? = nil,
        display: String = "",
        error: String? = nil,
        format: SheetCellFormat? = nil
    ) {
        self.raw = raw
        self.value = value
        self.display = display
        self.error = error
        self.format = format
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        raw = try c.decodeIfPresent(String.self, forKey: .raw) ?? ""
        if c.contains(.value), !(try c.decodeNil(forKey: .value)) {
            value = try c.decode(JSONValue.self, forKey: .value)
        } else {
            value = nil
        }
        display = try c.decodeIfPresent(String.self, forKey: .display) ?? ""
        error = try c.decodeIfPresent(String.self, forKey: .error)
        format = try c.decodeIfPresent(SheetCellFormat.self, forKey: .format)
    }

    public var isFormula: Bool {
        let json = peSheetsCall(
            op: "sheets.is_formula",
            inputJson: RustBridge.encode(SheetsIsFormulaReq(raw: raw))
        )
        return RustBridge.decode(SheetsIsFormulaRes.self, from: json)?.isFormula ?? false
    }

    public var hasError: Bool {
        if let error, !error.isEmpty { return true }
        return false
    }

    public var isNumeric: Bool {
        switch value {
        case .int, .double: return true
        default: return false
        }
    }
}

/// Worksheet with all cells evaluated.
public struct EvaluatedSheetTab: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var name: String
    public var cells: [String: EvaluatedSheetCell]
    public var columnWidths: [String: Int]
    public var frozenRows: Int
    public var frozenCols: Int
    public var rowCount: Int
    public var colCount: Int

    enum CodingKeys: String, CodingKey {
        case id, name, cells
        case columnWidths = "column_widths"
        case frozenRows = "frozen_rows"
        case frozenCols = "frozen_cols"
        case rowCount = "row_count"
        case colCount = "col_count"
    }

    public init(
        id: String = "",
        name: String = "",
        cells: [String: EvaluatedSheetCell] = [:],
        columnWidths: [String: Int] = [:],
        frozenRows: Int = 0,
        frozenCols: Int = 0,
        rowCount: Int = 0,
        colCount: Int = 0
    ) {
        self.id = id
        self.name = name
        self.cells = cells
        self.columnWidths = columnWidths
        self.frozenRows = frozenRows
        self.frozenCols = frozenCols
        self.rowCount = rowCount
        self.colCount = colCount
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        cells = try c.decodeIfPresent([String: EvaluatedSheetCell].self, forKey: .cells) ?? [:]
        columnWidths = try c.decodeIfPresent([String: Int].self, forKey: .columnWidths) ?? [:]
        frozenRows = try c.decodeIfPresent(Int.self, forKey: .frozenRows) ?? 0
        frozenCols = try c.decodeIfPresent(Int.self, forKey: .frozenCols) ?? 0
        rowCount = try c.decodeIfPresent(Int.self, forKey: .rowCount) ?? 0
        colCount = try c.decodeIfPresent(Int.self, forKey: .colCount) ?? 0
    }
}

/// Evaluated worksheets for a workbook.
public struct EvaluatedSheetWorkbook: Codable, Sendable, Equatable, Hashable {
    public var sheets: [EvaluatedSheetTab]

    enum CodingKeys: String, CodingKey {
        case sheets
    }

    public init(sheets: [EvaluatedSheetTab] = []) {
        self.sheets = sheets
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        sheets = try c.decodeIfPresent([EvaluatedSheetTab].self, forKey: .sheets) ?? []
    }
}

/// A single atomic mutation applied to a workbook's sheets.
public struct SheetOp: Codable, Sendable, Equatable, Hashable {
    public var op: String
    public var sheet: String?
    public var cell: String?
    public var raw: String?
    public var format: SheetCellFormat?
    public var name: String?
    public var newName: String?
    public var row: Int?
    public var count: Int?
    public var column: String?
    public var width: Int?
    public var csv: String?

    enum CodingKeys: String, CodingKey {
        case op, sheet, cell, raw, format, name, row, count, column, width, csv
        case newName = "new_name"
    }

    public init(
        op: String,
        sheet: String? = nil,
        cell: String? = nil,
        raw: String? = nil,
        format: SheetCellFormat? = nil,
        name: String? = nil,
        newName: String? = nil,
        row: Int? = nil,
        count: Int? = nil,
        column: String? = nil,
        width: Int? = nil,
        csv: String? = nil
    ) {
        self.op = op
        self.sheet = sheet
        self.cell = cell
        self.raw = raw
        self.format = format
        self.name = name
        self.newName = newName
        self.row = row
        self.count = count
        self.column = column
        self.width = width
        self.csv = csv
    }

    public static func setCell(sheet: String, cell: String, raw: String, format: SheetCellFormat? = nil) -> SheetOp {
        SheetOp(op: "set_cell", sheet: sheet, cell: cell, raw: raw, format: format)
    }

    public static func clearCell(sheet: String, cell: String) -> SheetOp {
        SheetOp(op: "clear_cell", sheet: sheet, cell: cell)
    }

    public static func setFormat(sheet: String, cell: String, format: SheetCellFormat?) -> SheetOp {
        SheetOp(op: "set_format", sheet: sheet, cell: cell, format: format)
    }

    public static func addSheet(name: String) -> SheetOp {
        SheetOp(op: "add_sheet", name: name)
    }

    public static func renameSheet(sheet: String, newName: String) -> SheetOp {
        SheetOp(op: "rename_sheet", sheet: sheet, newName: newName)
    }

    public static func deleteSheet(sheet: String) -> SheetOp {
        SheetOp(op: "delete_sheet", sheet: sheet)
    }

    public static func insertRows(sheet: String, row: Int, count: Int = 1) -> SheetOp {
        SheetOp(op: "insert_rows", sheet: sheet, row: row, count: count)
    }

    public static func deleteRows(sheet: String, row: Int, count: Int = 1) -> SheetOp {
        SheetOp(op: "delete_rows", sheet: sheet, row: row, count: count)
    }

    public static func setColumnWidth(sheet: String, column: String, width: Int) -> SheetOp {
        SheetOp(op: "set_column_width", sheet: sheet, column: column, width: width)
    }

    public static func importCSV(sheet: String, csv: String) -> SheetOp {
        SheetOp(op: "import_csv", sheet: sheet, csv: csv)
    }
}

/// Cell-level before/after diff entry for proposal previews.
public struct SheetCellDiff: Codable, Sendable, Equatable, Hashable {
    public var sheet: String
    public var cell: String
    public var oldRaw: String
    public var newRaw: String
    public var oldDisplay: String
    public var newDisplay: String
    public var kind: String

    enum CodingKeys: String, CodingKey {
        case sheet, cell, kind
        case oldRaw = "old_raw"
        case newRaw = "new_raw"
        case oldDisplay = "old_display"
        case newDisplay = "new_display"
    }

    public init(
        sheet: String = "",
        cell: String = "",
        oldRaw: String = "",
        newRaw: String = "",
        oldDisplay: String = "",
        newDisplay: String = "",
        kind: String = "modified"
    ) {
        self.sheet = sheet
        self.cell = cell
        self.oldRaw = oldRaw
        self.newRaw = newRaw
        self.oldDisplay = oldDisplay
        self.newDisplay = newDisplay
        self.kind = kind
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        sheet = try c.decodeIfPresent(String.self, forKey: .sheet) ?? ""
        cell = try c.decodeIfPresent(String.self, forKey: .cell) ?? ""
        oldRaw = try c.decodeIfPresent(String.self, forKey: .oldRaw) ?? ""
        newRaw = try c.decodeIfPresent(String.self, forKey: .newRaw) ?? ""
        oldDisplay = try c.decodeIfPresent(String.self, forKey: .oldDisplay) ?? ""
        newDisplay = try c.decodeIfPresent(String.self, forKey: .newDisplay) ?? ""
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? "modified"
    }
}

/// Staged set of SheetOps proposed by a persona/agent for human review before applying.
public struct SheetProposal: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var workbookId: String
    public var userId: String
    public var sessionId: String?
    public var personaId: String?
    public var summary: String
    public var ops: [SheetOp]
    public var status: String
    public var baseVersion: Int
    public var createdAt: String
    public var decidedAt: String?
    public var diff: [SheetCellDiff]

    enum CodingKeys: String, CodingKey {
        case id, summary, ops, status, diff
        case workspaceId = "workspace_id"
        case workbookId = "workbook_id"
        case userId = "user_id"
        case sessionId = "session_id"
        case personaId = "persona_id"
        case baseVersion = "base_version"
        case createdAt = "created_at"
        case decidedAt = "decided_at"
    }

    public init(
        id: String = "",
        workspaceId: String = "",
        workbookId: String = "",
        userId: String = "",
        sessionId: String? = nil,
        personaId: String? = nil,
        summary: String = "",
        ops: [SheetOp] = [],
        status: String = "pending",
        baseVersion: Int = 1,
        createdAt: String = "",
        decidedAt: String? = nil,
        diff: [SheetCellDiff] = []
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.workbookId = workbookId
        self.userId = userId
        self.sessionId = sessionId
        self.personaId = personaId
        self.summary = summary
        self.ops = ops
        self.status = status
        self.baseVersion = baseVersion
        self.createdAt = createdAt
        self.decidedAt = decidedAt
        self.diff = diff
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        workbookId = try c.decodeIfPresent(String.self, forKey: .workbookId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        sessionId = try c.decodeIfPresent(String.self, forKey: .sessionId)
        personaId = try c.decodeIfPresent(String.self, forKey: .personaId)
        summary = try c.decodeIfPresent(String.self, forKey: .summary) ?? ""
        ops = try c.decodeIfPresent([SheetOp].self, forKey: .ops) ?? []
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "pending"
        baseVersion = try c.decodeIfPresent(Int.self, forKey: .baseVersion) ?? 1
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        decidedAt = try c.decodeIfPresent(String.self, forKey: .decidedAt)
        diff = try c.decodeIfPresent([SheetCellDiff].self, forKey: .diff) ?? []
    }
}

/// Full workbook detail combining raw workbook, evaluated sheets, and pending proposals.
public struct SheetWorkbookDetail: Codable, Sendable, Equatable, Hashable {
    public var workbook: SheetWorkbook
    public var evaluated: EvaluatedSheetWorkbook
    public var proposals: [SheetProposal]

    enum CodingKeys: String, CodingKey {
        case workbook, evaluated, proposals
    }

    public init(
        workbook: SheetWorkbook = SheetWorkbook(),
        evaluated: EvaluatedSheetWorkbook = EvaluatedSheetWorkbook(),
        proposals: [SheetProposal] = []
    ) {
        self.workbook = workbook
        self.evaluated = evaluated
        self.proposals = proposals
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        workbook = try c.decode(SheetWorkbook.self, forKey: .workbook)
        evaluated = try c.decodeIfPresent(EvaluatedSheetWorkbook.self, forKey: .evaluated) ?? EvaluatedSheetWorkbook()
        proposals = try c.decodeIfPresent([SheetProposal].self, forKey: .proposals) ?? []
    }
}

/// Response returned when a proposal is applied to a workbook.
public struct ApplySheetProposalResult: Codable, Sendable, Equatable, Hashable {
    public var workbook: SheetWorkbookDetail
    public var proposal: SheetProposal

    enum CodingKeys: String, CodingKey {
        case workbook, proposal
    }

    public init(workbook: SheetWorkbookDetail, proposal: SheetProposal) {
        self.workbook = workbook
        self.proposal = proposal
    }
}

// MARK: - Request Bodies

private struct CreateSheetWorkbookBody: Codable, Sendable {
    var title: String
    var description: String
    var spaceId: String?
    var sheets: [SheetTab]?

    enum CodingKeys: String, CodingKey {
        case title, description, sheets
        case spaceId = "space_id"
    }
}

private struct UpdateSheetWorkbookMetaBody: Codable, Sendable {
    var title: String?
    var description: String?
}

private struct MutateSheetWorkbookBody: Codable, Sendable {
    var baseVersion: Int?
    var ops: [SheetOp]

    enum CodingKeys: String, CodingKey {
        case ops
        case baseVersion = "base_version"
    }
}

private struct ImportSheetCSVBody: Codable, Sendable {
    var sheetName: String
    var csv: String
    var baseVersion: Int?

    enum CodingKeys: String, CodingKey {
        case csv
        case sheetName = "sheet_name"
        case baseVersion = "base_version"
    }
}

private struct EvaluateSheetFormulaBody: Codable, Sendable {
    var sheet: String
    var formula: String
}

// MARK: - Native Sheets API

public enum SheetsAPI {
    /// GET /api/v1/sheets
    public static func listWorkbooks(
        query: String? = nil,
        spaceId: String? = nil,
        limit: Int? = nil
    ) -> APIRequest<SheetWorkbookListResponse> {
        .get("/sheets", query: APIQuery.items(
            ("q", query.flatMap { $0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : $0 }),
            ("space_id", spaceId),
            ("limit", limit)
        ))
    }

    /// POST /api/v1/sheets
    public static func createWorkbook(
        title: String,
        description: String = "",
        spaceId: String? = nil,
        sheets: [SheetTab]? = nil
    ) -> APIRequest<SheetWorkbookDetail> {
        .post("/sheets", body: .json(CreateSheetWorkbookBody(
            title: title,
            description: description,
            spaceId: spaceId,
            sheets: sheets
        )))
    }

    /// GET /api/v1/sheets/{id}
    public static func getWorkbook(id: String) -> APIRequest<SheetWorkbookDetail> {
        .get("/sheets/\(APIPath.escape(id))", template: "/sheets/{id}")
    }

    /// PATCH /api/v1/sheets/{id}
    public static func updateWorkbookMeta(
        id: String,
        title: String? = nil,
        description: String? = nil
    ) -> APIRequest<SheetWorkbookDetail> {
        .patch(
            "/sheets/\(APIPath.escape(id))",
            template: "/sheets/{id}",
            body: .json(UpdateSheetWorkbookMetaBody(title: title, description: description))
        )
    }

    /// DELETE /api/v1/sheets/{id} (204 No Content)
    public static func deleteWorkbook(id: String) -> APIRequest<APIEmpty> {
        .delete("/sheets/\(APIPath.escape(id))", template: "/sheets/{id}", decode: .empty)
    }

    /// POST /api/v1/sheets/{id}/mutate
    public static func mutateWorkbook(
        id: String,
        baseVersion: Int? = nil,
        ops: [SheetOp]
    ) -> APIRequest<SheetWorkbookDetail> {
        .post(
            "/sheets/\(APIPath.escape(id))/mutate",
            template: "/sheets/{id}/mutate",
            body: .json(MutateSheetWorkbookBody(baseVersion: baseVersion, ops: ops))
        )
    }

    /// POST /api/v1/sheets/{id}/import-csv
    public static func importCSV(
        id: String,
        sheet: String,
        csv: String,
        baseVersion: Int? = nil
    ) -> APIRequest<SheetWorkbookDetail> {
        .post(
            "/sheets/\(APIPath.escape(id))/import-csv",
            template: "/sheets/{id}/import-csv",
            body: .json(ImportSheetCSVBody(sheetName: sheet, csv: csv, baseVersion: baseVersion))
        )
    }

    /// GET /api/v1/sheets/{id}/export-csv
    public static func exportCSV(
        id: String,
        sheet: String? = nil
    ) -> APIRequest<Data> {
        .get(
            "/sheets/\(APIPath.escape(id))/export-csv",
            template: "/sheets/{id}/export-csv",
            query: APIQuery.items(("sheet", sheet)),
            decode: .raw
        )
    }

    /// POST /api/v1/sheets/{id}/proposals/{pid}/apply
    public static func applyProposal(
        workbookId: String,
        proposalId: String
    ) -> APIRequest<ApplySheetProposalResult> {
        .post(
            "/sheets/\(APIPath.escape(workbookId))/proposals/\(APIPath.escape(proposalId))/apply",
            template: "/sheets/{id}/proposals/{pid}/apply"
        )
    }

    /// POST /api/v1/sheets/{id}/proposals/{pid}/reject
    public static func rejectProposal(
        workbookId: String,
        proposalId: String
    ) -> APIRequest<SheetProposal> {
        .post(
            "/sheets/\(APIPath.escape(workbookId))/proposals/\(APIPath.escape(proposalId))/reject",
            template: "/sheets/{id}/proposals/{pid}/reject"
        )
    }

    /// POST /api/v1/sheets/{id}/evaluate
    public static func evaluateFormula(
        workbookId: String,
        sheet: String,
        formula: String
    ) -> APIRequest<EvaluatedSheetCell> {
        .post(
            "/sheets/\(APIPath.escape(workbookId))/evaluate",
            template: "/sheets/{id}/evaluate",
            body: .json(EvaluateSheetFormulaBody(sheet: sheet, formula: formula))
        )
    }
}

// MARK: - Pure Logic Helpers (delegated to Rust `domains/personal/sheets`)

private struct SheetsIsFormulaReq: Encodable { let raw: String }
private struct SheetsIsFormulaRes: Decodable { let isFormula: Bool }

public enum SheetsLogic: Sendable {
    private struct ColLabelReq: Encodable { let index: Int }
    private struct ColLabelRes: Decodable { let label: String }
    private struct ColIndexReq: Encodable { let label: String }
    private struct ColIndexRes: Decodable { let index: Int? }
    private struct CellRefReq: Encodable { let col: Int; let row: Int }
    private struct CellRefRes: Decodable { let ref: String }
    private struct ParseCellRefReq: Encodable { let ref: String }
    private struct ParseCellRefCoord: Decodable { let col: Int; let row: Int }
    private struct ParseCellRefRes: Decodable { let parsed: ParseCellRefCoord? }
    private struct GridDimsReq: Encodable { let cellKeys: [String]; let minCols: Int; let minRows: Int }
    private struct GridDimsRes: Decodable { let cols: Int; let rows: Int }
    private struct MoveSelReq: Encodable { let from: String; let dx: Int; let dy: Int; let maxCols: Int; let maxRows: Int }
    private struct SanitizeFilenameReq: Encodable { let title: String; let sheetName: String }
    private struct SanitizeFilenameRes: Decodable { let filename: String }
    private struct CsvCellInput: Encodable { let display: String; let error: String? }
    private struct FormatCSVReq: Encodable { let cells: [String: CsvCellInput] }
    private struct FormatCSVRes: Decodable { let csv: String }

    /// Converts a 0-based column index to an Excel column label (`0 -> "A"`, `25 -> "Z"`, `26 -> "AA"`).
    public static func columnLabel(for index: Int) -> String {
        let json = peSheetsCall(
            op: "sheets.column_label",
            inputJson: RustBridge.encode(ColLabelReq(index: index))
        )
        return RustBridge.decode(ColLabelRes.self, from: json)?.label ?? ""
    }

    /// Converts an Excel column label (`"A" -> 0`, `"Z" -> 25`, `"AA" -> 26`) to a 0-based index.
    public static func columnIndex(for label: String) -> Int? {
        let json = peSheetsCall(
            op: "sheets.column_index",
            inputJson: RustBridge.encode(ColIndexReq(label: label))
        )
        return RustBridge.decode(ColIndexRes.self, from: json)?.index
    }

    /// Formats a 0-based column index and 1-based row number as canonical A1 notation (e.g. `"B4"`).
    public static func cellRef(col: Int, row: Int) -> String {
        let json = peSheetsCall(
            op: "sheets.cell_ref",
            inputJson: RustBridge.encode(CellRefReq(col: col, row: row))
        )
        return RustBridge.decode(CellRefRes.self, from: json)?.ref ?? "A1"
    }

    /// Parses an A1-style reference (allowing optional `$` anchors like `"$B$4"`) into 0-based `col` and 1-based `row`.
    public static func parseCellRef(_ ref: String) -> (col: Int, row: Int)? {
        let json = peSheetsCall(
            op: "sheets.parse_cell_ref",
            inputJson: RustBridge.encode(ParseCellRefReq(ref: ref))
        )
        guard let coord = RustBridge.decode(ParseCellRefRes.self, from: json)?.parsed else {
            return nil
        }
        return (col: coord.col, row: coord.row)
    }

    /// Computes grid dimensions `(cols, rows)` large enough to fit all populated cells in `sheet`,
    /// bounded below by `minCols` and `minRows`.
    public static func gridDimensions(
        for sheet: SheetTab,
        minCols: Int = 12,
        minRows: Int = 30
    ) -> (cols: Int, rows: Int) {
        let req = GridDimsReq(cellKeys: Array(sheet.cells.keys), minCols: minCols, minRows: minRows)
        let json = peSheetsCall(
            op: "sheets.grid_dimensions",
            inputJson: RustBridge.encode(req)
        )
        if let res = RustBridge.decode(GridDimsRes.self, from: json) {
            return (cols: res.cols, rows: res.rows)
        }
        return (cols: max(1, minCols), rows: max(1, minRows))
    }

    /// Moves a cell selection by `(dx, dy)` columns/rows, clamping within `[0, maxCols - 1]` and `[1, maxRows]`.
    public static func moveSelection(
        from ref: String,
        dx: Int,
        dy: Int,
        maxCols: Int,
        maxRows: Int
    ) -> String {
        let req = MoveSelReq(from: ref, dx: dx, dy: dy, maxCols: maxCols, maxRows: maxRows)
        let json = peSheetsCall(
            op: "sheets.move_selection",
            inputJson: RustBridge.encode(req)
        )
        return RustBridge.decode(CellRefRes.self, from: json)?.ref ?? "A1"
    }

    /// Produces a safe `.csv` filename from workbook title and active sheet name.
    public static func sanitizeExportFilename(_ title: String, sheetName: String) -> String {
        let req = SanitizeFilenameReq(title: title, sheetName: sheetName)
        let json = peSheetsCall(
            op: "sheets.sanitize_export_filename",
            inputJson: RustBridge.encode(req)
        )
        return RustBridge.decode(SanitizeFilenameRes.self, from: json)?.filename ?? "sheet.csv"
    }

    /// Formats an evaluated sheet tab as RFC 4180 CSV text for local export fallback.
    public static func formatCSV(from evaluated: EvaluatedSheetTab) -> String {
        let cells = evaluated.cells.mapValues { CsvCellInput(display: $0.display, error: $0.error) }
        let json = peSheetsCall(
            op: "sheets.format_csv",
            inputJson: RustBridge.encode(FormatCSVReq(cells: cells))
        )
        return RustBridge.decode(FormatCSVRes.self, from: json)?.csv ?? ""
    }
}
