import Foundation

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
        raw.trimmingCharacters(in: .whitespaces).hasPrefix("=")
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
        var params: [URLQueryItem] = []
        if let query, !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            APIQuery.append(&params, "q", query)
        }
        APIQuery.append(&params, "space_id", spaceId)
        APIQuery.append(&params, "limit", limit)
        return APIRequest(
            method: "GET",
            template: "/sheets",
            path: "/api/v1/sheets",
            query: params,
            decode: .json
        )
    }

    /// POST /api/v1/sheets
    public static func createWorkbook(
        title: String,
        description: String = "",
        spaceId: String? = nil,
        sheets: [SheetTab]? = nil
    ) -> APIRequest<SheetWorkbookDetail> {
        let body = CreateSheetWorkbookBody(
            title: title,
            description: description,
            spaceId: spaceId,
            sheets: sheets
        )
        return APIRequest(
            method: "POST",
            template: "/sheets",
            path: "/api/v1/sheets",
            body: .json(body),
            decode: .json
        )
    }

    /// GET /api/v1/sheets/{id}
    public static func getWorkbook(id: String) -> APIRequest<SheetWorkbookDetail> {
        APIRequest(
            method: "GET",
            template: "/sheets/{id}",
            path: "/api/v1/sheets/\(APIPath.escape(id))",
            decode: .json
        )
    }

    /// PATCH /api/v1/sheets/{id}
    public static func updateWorkbookMeta(
        id: String,
        title: String? = nil,
        description: String? = nil
    ) -> APIRequest<SheetWorkbookDetail> {
        let body = UpdateSheetWorkbookMetaBody(title: title, description: description)
        return APIRequest(
            method: "PATCH",
            template: "/sheets/{id}",
            path: "/api/v1/sheets/\(APIPath.escape(id))",
            body: .json(body),
            decode: .json
        )
    }

    /// DELETE /api/v1/sheets/{id} (204 No Content)
    public static func deleteWorkbook(id: String) -> APIRequest<APIEmpty> {
        APIRequest(
            method: "DELETE",
            template: "/sheets/{id}",
            path: "/api/v1/sheets/\(APIPath.escape(id))",
            decode: .empty
        )
    }

    /// POST /api/v1/sheets/{id}/mutate
    public static func mutateWorkbook(
        id: String,
        baseVersion: Int? = nil,
        ops: [SheetOp]
    ) -> APIRequest<SheetWorkbookDetail> {
        let body = MutateSheetWorkbookBody(baseVersion: baseVersion, ops: ops)
        return APIRequest(
            method: "POST",
            template: "/sheets/{id}/mutate",
            path: "/api/v1/sheets/\(APIPath.escape(id))/mutate",
            body: .json(body),
            decode: .json
        )
    }

    /// POST /api/v1/sheets/{id}/import-csv
    public static func importCSV(
        id: String,
        sheet: String,
        csv: String,
        baseVersion: Int? = nil
    ) -> APIRequest<SheetWorkbookDetail> {
        let body = ImportSheetCSVBody(sheetName: sheet, csv: csv, baseVersion: baseVersion)
        return APIRequest(
            method: "POST",
            template: "/sheets/{id}/import-csv",
            path: "/api/v1/sheets/\(APIPath.escape(id))/import-csv",
            body: .json(body),
            decode: .json
        )
    }

    /// GET /api/v1/sheets/{id}/export-csv
    public static func exportCSV(
        id: String,
        sheet: String? = nil
    ) -> APIRequest<Data> {
        var params: [URLQueryItem] = []
        APIQuery.append(&params, "sheet", sheet)
        return APIRequest(
            method: "GET",
            template: "/sheets/{id}/export-csv",
            path: "/api/v1/sheets/\(APIPath.escape(id))/export-csv",
            query: params,
            decode: .raw
        )
    }

    /// POST /api/v1/sheets/{id}/proposals/{pid}/apply
    public static func applyProposal(
        workbookId: String,
        proposalId: String
    ) -> APIRequest<ApplySheetProposalResult> {
        APIRequest(
            method: "POST",
            template: "/sheets/{id}/proposals/{pid}/apply",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/proposals/\(APIPath.escape(proposalId))/apply",
            decode: .json
        )
    }

    /// POST /api/v1/sheets/{id}/proposals/{pid}/reject
    public static func rejectProposal(
        workbookId: String,
        proposalId: String
    ) -> APIRequest<SheetProposal> {
        APIRequest(
            method: "POST",
            template: "/sheets/{id}/proposals/{pid}/reject",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/proposals/\(APIPath.escape(proposalId))/reject",
            decode: .json
        )
    }

    /// POST /api/v1/sheets/{id}/evaluate
    public static func evaluateFormula(
        workbookId: String,
        sheet: String,
        formula: String
    ) -> APIRequest<EvaluatedSheetCell> {
        let body = EvaluateSheetFormulaBody(sheet: sheet, formula: formula)
        return APIRequest(
            method: "POST",
            template: "/sheets/{id}/evaluate",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/evaluate",
            body: .json(body),
            decode: .json
        )
    }
}

// MARK: - Pure Logic Helpers

public enum SheetsLogic: Sendable {
    /// Converts a 0-based column index to an Excel column label (`0 -> "A"`, `25 -> "Z"`, `26 -> "AA"`).
    public static func columnLabel(for index: Int) -> String {
        guard index >= 0 else { return "" }
        var n = index + 1
        var chars: [Character] = []
        while n > 0 {
            n -= 1
            let scalar = UnicodeScalar(65 + (n % 26))!
            chars.append(Character(scalar))
            n /= 26
        }
        return String(chars.reversed())
    }

    /// Converts an Excel column label (`"A" -> 0`, `"Z" -> 25`, `"AA" -> 26`) to a 0-based index.
    public static func columnIndex(for label: String) -> Int? {
        let trimmed = label.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        var oneBased = 0
        for byte in trimmed.utf8 {
            let upper: UInt8
            if byte >= 97 && byte <= 122 {
                upper = byte - 32
            } else if byte >= 65 && byte <= 90 {
                upper = byte
            } else {
                return nil
            }
            oneBased = oneBased * 26 + Int(upper - 65 + 1)
            if oneBased > 16384 {
                return nil
            }
        }
        return oneBased > 0 ? (oneBased - 1) : nil
    }

    /// Formats a 0-based column index and 1-based row number as canonical A1 notation (e.g. `"B4"`).
    public static func cellRef(col: Int, row: Int) -> String {
        let safeCol = max(0, col)
        let safeRow = max(1, row)
        return "\(columnLabel(for: safeCol))\(safeRow)"
    }

    /// Parses an A1-style reference (allowing optional `$` anchors like `"$B$4"`) into 0-based `col` and 1-based `row`.
    public static func parseCellRef(_ ref: String) -> (col: Int, row: Int)? {
        let s = ref.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !s.isEmpty else { return nil }
        let bytes = Array(s.utf8)
        var i = 0
        if i < bytes.count, bytes[i] == 36 { // '$'
            i += 1
        }
        let colStart = i
        while i < bytes.count,
              (bytes[i] >= 65 && bytes[i] <= 90) || (bytes[i] >= 97 && bytes[i] <= 122)
        {
            i += 1
        }
        guard i > colStart else { return nil }
        let colStr = String(decoding: bytes[colStart..<i], as: UTF8.self)

        if i < bytes.count, bytes[i] == 36 { // '$'
            i += 1
        }
        let rowStart = i
        while i < bytes.count, bytes[i] >= 48 && bytes[i] <= 57 {
            i += 1
        }
        guard i > rowStart, i == bytes.count else { return nil }
        let rowStr = String(decoding: bytes[rowStart..<i], as: UTF8.self)

        guard let col = columnIndex(for: colStr),
              let row = Int(rowStr),
              row >= 1, row <= 1_048_576
        else {
            return nil
        }
        return (col: col, row: row)
    }

    /// Computes grid dimensions `(cols, rows)` large enough to fit all populated cells in `sheet`,
    /// bounded below by `minCols` and `minRows`.
    public static func gridDimensions(
        for sheet: SheetTab,
        minCols: Int = 12,
        minRows: Int = 30
    ) -> (cols: Int, rows: Int) {
        var cols = max(1, minCols)
        var rows = max(1, minRows)
        for key in sheet.cells.keys {
            if let parsed = parseCellRef(key) {
                cols = max(cols, parsed.col + 1)
                rows = max(rows, parsed.row)
            }
        }
        return (cols: cols, rows: rows)
    }

    /// Moves a cell selection by `(dx, dy)` columns/rows, clamping within `[0, maxCols - 1]` and `[1, maxRows]`.
    public static func moveSelection(
        from ref: String,
        dx: Int,
        dy: Int,
        maxCols: Int,
        maxRows: Int
    ) -> String {
        let safeMaxCols = max(1, maxCols)
        let safeMaxRows = max(1, maxRows)
        guard let parsed = parseCellRef(ref) else {
            return "A1"
        }
        let nextCol = max(0, min(safeMaxCols - 1, parsed.col + dx))
        let nextRow = max(1, min(safeMaxRows, parsed.row + dy))
        return cellRef(col: nextCol, row: nextRow)
    }

    /// Produces a safe `.csv` filename from workbook title and active sheet name.
    public static func sanitizeExportFilename(_ title: String, sheetName: String) -> String {
        let parts = [title, sheetName]
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        let combined = parts.joined(separator: "-")
        var scalars: [Character] = []
        var lastWasDash = false
        for ch in combined {
            if ch.isASCII && (ch.isLetter || ch.isNumber || ch == "_") {
                scalars.append(ch)
                lastWasDash = false
            } else if !lastWasDash && !scalars.isEmpty {
                scalars.append("-")
                lastWasDash = true
            }
        }
        while scalars.last == "-" {
            scalars.removeLast()
        }
        let base = scalars.isEmpty ? "sheet" : String(scalars)
        return base.lowercased().hasSuffix(".csv") ? base : "\(base).csv"
    }

    /// Formats an evaluated sheet tab as RFC 4180 CSV text for local export fallback.
    public static func formatCSV(from evaluated: EvaluatedSheetTab) -> String {
        var maxCol = -1
        var maxRow = 0
        for key in evaluated.cells.keys {
            if let parsed = parseCellRef(key) {
                maxCol = max(maxCol, parsed.col)
                maxRow = max(maxRow, parsed.row)
            }
        }
        guard maxCol >= 0, maxRow >= 1 else { return "" }

        var lines: [String] = []
        lines.reserveCapacity(maxRow)
        for row in 1...maxRow {
            var fields: [String] = []
            fields.reserveCapacity(maxCol + 1)
            for col in 0...maxCol {
                let ref = cellRef(col: col, row: row)
                let cell = evaluated.cells[ref]
                let text = cell?.error ?? cell?.display ?? ""
                fields.append(escapeCSVField(text))
            }
            lines.append(fields.joined(separator: ","))
        }
        return lines.joined(separator: "\n") + "\n"
    }

    private static func escapeCSVField(_ value: String) -> String {
        if value.contains(",") || value.contains("\"") || value.contains("\n") || value.contains("\r") {
            let escaped = value.replacingOccurrences(of: "\"", with: "\"\"")
            return "\"\(escaped)\""
        }
        return value
    }
}
