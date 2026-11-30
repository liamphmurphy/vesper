import Foundation

// MARK: - Live Knowledge Base Bindings

/// Links a worksheet tab to a live Knowledge Base query with optional two-way frontmatter writeback.
public struct SheetBaseBinding: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var workbookId: String
    public var sheetName: String
    public var baseId: String?
    public var baseName: String
    public var queryJson: JSONValue?
    public var columns: [String]
    public var twoWay: Bool
    public var lastSyncedAt: String?
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, columns
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case workbookId = "workbook_id"
        case sheetName = "sheet_name"
        case baseId = "base_id"
        case baseName = "base_name"
        case queryJson = "query_json"
        case twoWay = "two_way"
        case lastSyncedAt = "last_synced_at"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String = "",
        workspaceId: String = "",
        userId: String = "",
        workbookId: String = "",
        sheetName: String = "",
        baseId: String? = nil,
        baseName: String = "",
        queryJson: JSONValue? = nil,
        columns: [String] = [],
        twoWay: Bool = true,
        lastSyncedAt: String? = nil,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.workbookId = workbookId
        self.sheetName = sheetName
        self.baseId = baseId
        self.baseName = baseName
        self.queryJson = queryJson
        self.columns = columns
        self.twoWay = twoWay
        self.lastSyncedAt = lastSyncedAt
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        workbookId = try c.decodeIfPresent(String.self, forKey: .workbookId) ?? ""
        sheetName = try c.decodeIfPresent(String.self, forKey: .sheetName) ?? ""
        baseId = try c.decodeIfPresent(String.self, forKey: .baseId)
        baseName = try c.decodeIfPresent(String.self, forKey: .baseName) ?? ""
        if c.contains(.queryJson), !(try c.decodeNil(forKey: .queryJson)) {
            queryJson = try c.decode(JSONValue.self, forKey: .queryJson)
        } else {
            queryJson = nil
        }
        columns = try c.decodeIfPresent([String].self, forKey: .columns) ?? []
        twoWay = try c.decodeIfPresent(Bool.self, forKey: .twoWay) ?? true
        lastSyncedAt = try c.decodeIfPresent(String.self, forKey: .lastSyncedAt)
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

/// Response wrapper for `GET /api/v1/sheets/{id}/bindings`.
public struct SheetBaseBindingListResponse: Codable, Sendable, Equatable, Hashable {
    public var bindings: [SheetBaseBinding]

    public init(bindings: [SheetBaseBinding] = []) {
        self.bindings = bindings
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        bindings = try c.decodeIfPresent([SheetBaseBinding].self, forKey: .bindings) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case bindings
    }
}

/// Combines updated workbook detail, binding metadata, and synced row count.
public struct SheetBaseBindResult: Codable, Sendable, Equatable, Hashable {
    public var workbook: SheetWorkbookDetail
    public var binding: SheetBaseBinding
    public var rowsSynced: Int

    enum CodingKeys: String, CodingKey {
        case workbook, binding
        case rowsSynced = "rows_synced"
    }

    public init(
        workbook: SheetWorkbookDetail = SheetWorkbookDetail(),
        binding: SheetBaseBinding = SheetBaseBinding(),
        rowsSynced: Int = 0
    ) {
        self.workbook = workbook
        self.binding = binding
        self.rowsSynced = rowsSynced
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        workbook = try c.decode(SheetWorkbookDetail.self, forKey: .workbook)
        binding = try c.decode(SheetBaseBinding.self, forKey: .binding)
        rowsSynced = try c.decodeIfPresent(Int.self, forKey: .rowsSynced) ?? 0
    }
}

/// Describes a cell edit on a Base-bound sheet to write back to Knowledge frontmatter.
public struct SheetBasePushEdit: Codable, Sendable, Equatable, Hashable {
    public var cell: String?
    public var row: Int?
    public var column: String?
    public var value: JSONValue?
    public var asPersona: Bool?

    enum CodingKeys: String, CodingKey {
        case cell, row, column, value
        case asPersona = "as_persona"
    }

    public init(
        cell: String? = nil,
        row: Int? = nil,
        column: String? = nil,
        value: JSONValue? = nil,
        asPersona: Bool? = nil
    ) {
        self.cell = cell
        self.row = row
        self.column = column
        self.value = value
        self.asPersona = asPersona
    }
}

/// Outcome of a single two-way writeback cell edit.
public struct SheetBasePushEditOutcome: Codable, Sendable, Equatable, Hashable {
    public var cell: String
    public var pagePath: String?
    public var property: String?
    public var status: String // applied|suggested|paused|refused
    public var reason: String?

    enum CodingKeys: String, CodingKey {
        case cell, property, status, reason
        case pagePath = "page_path"
    }

    public init(
        cell: String = "",
        pagePath: String? = nil,
        property: String? = nil,
        status: String = "applied",
        reason: String? = nil
    ) {
        self.cell = cell
        self.pagePath = pagePath
        self.property = property
        self.status = status
        self.reason = reason
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        cell = try c.decodeIfPresent(String.self, forKey: .cell) ?? ""
        pagePath = try c.decodeIfPresent(String.self, forKey: .pagePath)
        property = try c.decodeIfPresent(String.self, forKey: .property)
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "refused"
        reason = try c.decodeIfPresent(String.self, forKey: .reason)
    }
}

/// Summarizes a batch of two-way writeback edits from Sheets to Knowledge.
public struct SheetBasePushResult: Codable, Sendable, Equatable, Hashable {
    public var bindingId: String
    public var sheetName: String
    public var results: [SheetBasePushEditOutcome]
    public var applied: Int
    public var suggested: Int
    public var paused: Int
    public var refused: Int

    enum CodingKeys: String, CodingKey {
        case results, applied, suggested, paused, refused
        case bindingId = "binding_id"
        case sheetName = "sheet_name"
    }

    public init(
        bindingId: String = "",
        sheetName: String = "",
        results: [SheetBasePushEditOutcome] = [],
        applied: Int = 0,
        suggested: Int = 0,
        paused: Int = 0,
        refused: Int = 0
    ) {
        self.bindingId = bindingId
        self.sheetName = sheetName
        self.results = results
        self.applied = applied
        self.suggested = suggested
        self.paused = paused
        self.refused = refused
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        bindingId = try c.decodeIfPresent(String.self, forKey: .bindingId) ?? ""
        sheetName = try c.decodeIfPresent(String.self, forKey: .sheetName) ?? ""
        results = try c.decodeIfPresent([SheetBasePushEditOutcome].self, forKey: .results) ?? []
        applied = try c.decodeIfPresent(Int.self, forKey: .applied) ?? 0
        suggested = try c.decodeIfPresent(Int.self, forKey: .suggested) ?? 0
        paused = try c.decodeIfPresent(Int.self, forKey: .paused) ?? 0
        refused = try c.decodeIfPresent(Int.self, forKey: .refused) ?? 0
    }
}

// MARK: - Embedded Sheet Range Query

/// Compact evaluated cell for embedded Knowledge `sheet-range` blocks.
public struct SheetRangeCell: Codable, Sendable, Equatable, Hashable {
    public var ref: String
    public var raw: String
    public var value: JSONValue?
    public var display: String
    public var error: String?
    public var format: SheetCellFormat?

    enum CodingKeys: String, CodingKey {
        case ref, raw, value, display, error, format
    }

    public init(
        ref: String = "",
        raw: String = "",
        value: JSONValue? = nil,
        display: String = "",
        error: String? = nil,
        format: SheetCellFormat? = nil
    ) {
        self.ref = ref
        self.raw = raw
        self.value = value
        self.display = display
        self.error = error
        self.format = format
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        ref = try c.decodeIfPresent(String.self, forKey: .ref) ?? ""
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

    public var isNumeric: Bool {
        switch value {
        case .int, .double: return true
        default: return false
        }
    }
}

/// Evaluated grid slice returned for `sheet-range` embeds.
public struct SheetRangeResult: Codable, Sendable, Equatable, Hashable {
    public var workbookId: String
    public var workbookTitle: String
    public var sheetName: String
    public var range: String
    public var headers: [String]
    public var rows: [[SheetRangeCell]]
    public var rowCount: Int
    public var colCount: Int

    enum CodingKeys: String, CodingKey {
        case range, headers, rows
        case workbookId = "workbook_id"
        case workbookTitle = "workbook_title"
        case sheetName = "sheet_name"
        case rowCount = "row_count"
        case colCount = "col_count"
    }

    public init(
        workbookId: String = "",
        workbookTitle: String = "",
        sheetName: String = "",
        range: String = "",
        headers: [String] = [],
        rows: [[SheetRangeCell]] = [],
        rowCount: Int = 0,
        colCount: Int = 0
    ) {
        self.workbookId = workbookId
        self.workbookTitle = workbookTitle
        self.sheetName = sheetName
        self.range = range
        self.headers = headers
        self.rows = rows
        self.rowCount = rowCount
        self.colCount = colCount
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        workbookId = try c.decodeIfPresent(String.self, forKey: .workbookId) ?? ""
        workbookTitle = try c.decodeIfPresent(String.self, forKey: .workbookTitle) ?? ""
        sheetName = try c.decodeIfPresent(String.self, forKey: .sheetName) ?? ""
        range = try c.decodeIfPresent(String.self, forKey: .range) ?? ""
        headers = try c.decodeIfPresent([String].self, forKey: .headers) ?? []
        rows = try c.decodeIfPresent([[SheetRangeCell]].self, forKey: .rows) ?? []
        rowCount = try c.decodeIfPresent(Int.self, forKey: .rowCount) ?? rows.count
        colCount = try c.decodeIfPresent(Int.self, forKey: .colCount) ?? headers.count
    }
}

// MARK: - Smart Import & Refreshable Data Feeds

/// Deterministic rule mapping transaction/row text to a category label.
public struct SheetCategoryRule: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { "\(matchMode):\(field ?? ""):\(pattern)->\(category)" }
    public var pattern: String
    public var matchMode: String // contains|regex|exact
    public var category: String
    public var field: String?

    enum CodingKeys: String, CodingKey {
        case pattern, category, field
        case matchMode = "match_mode"
    }

    public init(
        pattern: String = "",
        matchMode: String = "contains",
        category: String = "",
        field: String? = nil
    ) {
        self.pattern = pattern
        self.matchMode = matchMode
        self.category = category
        self.field = field
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        pattern = try c.decodeIfPresent(String.self, forKey: .pattern) ?? ""
        matchMode = try c.decodeIfPresent(String.self, forKey: .matchMode) ?? "contains"
        category = try c.decodeIfPresent(String.self, forKey: .category) ?? ""
        field = try c.decodeIfPresent(String.self, forKey: .field)
    }
}

/// Saved refreshable data feed attached to a workbook sheet.
public struct SheetDataFeed: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var workbookId: String
    public var sheetName: String
    public var name: String
    public var kind: String // csv|ofx|qif|pdf_statement|http_request
    public var httpRequestId: String?
    public var jsonPath: String
    public var dedupColumns: [String]
    public var categoryRules: [SheetCategoryRule]
    public var autoCategorizeLocal: Bool
    public var scheduleMinutes: Int
    public var lastRunAt: String?
    public var lastStatus: String
    public var lastError: String
    public var rowsImported: Int
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, name, kind
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case workbookId = "workbook_id"
        case sheetName = "sheet_name"
        case httpRequestId = "http_request_id"
        case jsonPath = "json_path"
        case dedupColumns = "dedup_columns"
        case categoryRules = "category_rules"
        case autoCategorizeLocal = "auto_categorize_local"
        case scheduleMinutes = "schedule_minutes"
        case lastRunAt = "last_run_at"
        case lastStatus = "last_status"
        case lastError = "last_error"
        case rowsImported = "rows_imported"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String = "",
        workspaceId: String = "",
        userId: String = "",
        workbookId: String = "",
        sheetName: String = "",
        name: String = "",
        kind: String = "http_request",
        httpRequestId: String? = nil,
        jsonPath: String = "",
        dedupColumns: [String] = [],
        categoryRules: [SheetCategoryRule] = [],
        autoCategorizeLocal: Bool = false,
        scheduleMinutes: Int = 0,
        lastRunAt: String? = nil,
        lastStatus: String = "",
        lastError: String = "",
        rowsImported: Int = 0,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.workbookId = workbookId
        self.sheetName = sheetName
        self.name = name
        self.kind = kind
        self.httpRequestId = httpRequestId
        self.jsonPath = jsonPath
        self.dedupColumns = dedupColumns
        self.categoryRules = categoryRules
        self.autoCategorizeLocal = autoCategorizeLocal
        self.scheduleMinutes = scheduleMinutes
        self.lastRunAt = lastRunAt
        self.lastStatus = lastStatus
        self.lastError = lastError
        self.rowsImported = rowsImported
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        workbookId = try c.decodeIfPresent(String.self, forKey: .workbookId) ?? ""
        sheetName = try c.decodeIfPresent(String.self, forKey: .sheetName) ?? ""
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? "http_request"
        httpRequestId = try c.decodeIfPresent(String.self, forKey: .httpRequestId)
        jsonPath = try c.decodeIfPresent(String.self, forKey: .jsonPath) ?? ""
        dedupColumns = try c.decodeIfPresent([String].self, forKey: .dedupColumns) ?? []
        categoryRules = try c.decodeIfPresent([SheetCategoryRule].self, forKey: .categoryRules) ?? []
        autoCategorizeLocal = try c.decodeIfPresent(Bool.self, forKey: .autoCategorizeLocal) ?? false
        scheduleMinutes = try c.decodeIfPresent(Int.self, forKey: .scheduleMinutes) ?? 0
        lastRunAt = try c.decodeIfPresent(String.self, forKey: .lastRunAt)
        lastStatus = try c.decodeIfPresent(String.self, forKey: .lastStatus) ?? ""
        lastError = try c.decodeIfPresent(String.self, forKey: .lastError) ?? ""
        rowsImported = try c.decodeIfPresent(Int.self, forKey: .rowsImported) ?? 0
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

/// Response wrapper for `GET /api/v1/sheets/{id}/feeds`.
public struct SheetDataFeedListResponse: Codable, Sendable, Equatable, Hashable {
    public var feeds: [SheetDataFeed]

    public init(feeds: [SheetDataFeed] = []) {
        self.feeds = feeds
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        feeds = try c.decodeIfPresent([SheetDataFeed].self, forKey: .feeds) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case feeds
    }
}

/// Summary returned after a smart CSV/OFX/QIF/PDF import or HTTP feed ingestion run.
public struct SheetSmartImportResult: Codable, Sendable, Equatable, Hashable {
    public var workbook: SheetWorkbookDetail
    public var sheetName: String
    public var rowsParsed: Int
    public var rowsImported: Int
    public var rowsSkippedDup: Int
    public var rowsCategorizedRule: Int
    public var rowsCategorizedLocal: Int

    enum CodingKeys: String, CodingKey {
        case workbook
        case sheetName = "sheet_name"
        case rowsParsed = "rows_parsed"
        case rowsImported = "rows_imported"
        case rowsSkippedDup = "rows_skipped_dup"
        case rowsCategorizedRule = "rows_categorized_rule"
        case rowsCategorizedLocal = "rows_categorized_local"
    }

    public init(
        workbook: SheetWorkbookDetail = SheetWorkbookDetail(),
        sheetName: String = "",
        rowsParsed: Int = 0,
        rowsImported: Int = 0,
        rowsSkippedDup: Int = 0,
        rowsCategorizedRule: Int = 0,
        rowsCategorizedLocal: Int = 0
    ) {
        self.workbook = workbook
        self.sheetName = sheetName
        self.rowsParsed = rowsParsed
        self.rowsImported = rowsImported
        self.rowsSkippedDup = rowsSkippedDup
        self.rowsCategorizedRule = rowsCategorizedRule
        self.rowsCategorizedLocal = rowsCategorizedLocal
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        workbook = try c.decode(SheetWorkbookDetail.self, forKey: .workbook)
        sheetName = try c.decodeIfPresent(String.self, forKey: .sheetName) ?? ""
        rowsParsed = try c.decodeIfPresent(Int.self, forKey: .rowsParsed) ?? 0
        rowsImported = try c.decodeIfPresent(Int.self, forKey: .rowsImported) ?? 0
        rowsSkippedDup = try c.decodeIfPresent(Int.self, forKey: .rowsSkippedDup) ?? 0
        rowsCategorizedRule = try c.decodeIfPresent(Int.self, forKey: .rowsCategorizedRule) ?? 0
        rowsCategorizedLocal = try c.decodeIfPresent(Int.self, forKey: .rowsCategorizedLocal) ?? 0
    }

    public var totalCategorized: Int {
        rowsCategorizedRule + rowsCategorizedLocal
    }
}

/// Pairs the updated feed metadata with its import summary.
public struct SheetRunFeedResult: Codable, Sendable, Equatable, Hashable {
    public var feed: SheetDataFeed
    public var importResult: SheetSmartImportResult

    enum CodingKeys: String, CodingKey {
        case feed
        case importResult = "import"
    }

    public init(feed: SheetDataFeed, importResult: SheetSmartImportResult) {
        self.feed = feed
        self.importResult = importResult
    }
}

// MARK: - Native Charts & Pivot Summaries

/// Supported chart types for native Sheets charts.
public enum SheetChartType: String, Codable, Sendable, Equatable, Hashable, CaseIterable, Identifiable {
    case line
    case bar
    case stackedBar = "stacked_bar"
    case area
    case waterfall
    case pie

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .line: return "Line"
        case .bar: return "Bar"
        case .stackedBar: return "Stacked Bar"
        case .area: return "Area"
        case .waterfall: return "Waterfall"
        case .pie: return "Pie / Donut"
        }
    }

    public var sfSymbol: String {
        switch self {
        case .line: return "chart.xyaxis.line"
        case .bar: return "chart.bar"
        case .stackedBar: return "chart.bar.xaxis"
        case .area: return "waveform.path.ecg"
        case .waterfall: return "chart.bar.doc.horizontal"
        case .pie: return "chart.pie"
        }
    }

    public init(from decoder: any Decoder) throws {
        let raw = (try? decoder.singleValueContainer().decode(String.self))?
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .lowercased() ?? ""
        self = SheetChartType(rawValue: raw) ?? .bar
    }
}

/// Persisted chart definition bound to a worksheet range.
public struct SheetChartRecord: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var workbookId: String
    public var sheetName: String
    public var title: String
    public var chartType: SheetChartType
    public var rangeA1: String
    public var categoryCol: String
    public var valueCols: [String]
    public var options: JSONValue?
    public var position: Int
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, title, options, position
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case workbookId = "workbook_id"
        case sheetName = "sheet_name"
        case chartType = "chart_type"
        case rangeA1 = "range_a1"
        case categoryCol = "category_col"
        case valueCols = "value_cols"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String = "",
        workspaceId: String = "",
        userId: String = "",
        workbookId: String = "",
        sheetName: String = "",
        title: String = "",
        chartType: SheetChartType = .bar,
        rangeA1: String = "",
        categoryCol: String = "",
        valueCols: [String] = [],
        options: JSONValue? = nil,
        position: Int = 0,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.workbookId = workbookId
        self.sheetName = sheetName
        self.title = title
        self.chartType = chartType
        self.rangeA1 = rangeA1
        self.categoryCol = categoryCol
        self.valueCols = valueCols
        self.options = options
        self.position = position
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        workbookId = try c.decodeIfPresent(String.self, forKey: .workbookId) ?? ""
        sheetName = try c.decodeIfPresent(String.self, forKey: .sheetName) ?? ""
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        chartType = try c.decodeIfPresent(SheetChartType.self, forKey: .chartType) ?? .bar
        rangeA1 = try c.decodeIfPresent(String.self, forKey: .rangeA1) ?? ""
        categoryCol = try c.decodeIfPresent(String.self, forKey: .categoryCol) ?? ""
        valueCols = try c.decodeIfPresent([String].self, forKey: .valueCols) ?? []
        if c.contains(.options), !(try c.decodeNil(forKey: .options)) {
            options = try c.decode(JSONValue.self, forKey: .options)
        } else {
            options = nil
        }
        position = try c.decodeIfPresent(Int.self, forKey: .position) ?? 0
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

/// Response wrapper for `GET /api/v1/sheets/{id}/charts`.
public struct SheetChartListResponse: Codable, Sendable, Equatable, Hashable {
    public var charts: [SheetChartRecord]

    public init(charts: [SheetChartRecord] = []) {
        self.charts = charts
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        charts = try c.decodeIfPresent([SheetChartRecord].self, forKey: .charts) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case charts
    }
}

/// One numeric series evaluated from a chart's worksheet range.
public struct SheetChartSeries: Codable, Sendable, Equatable, Hashable {
    public var name: String
    public var values: [Double]
    public var colorHint: String

    enum CodingKeys: String, CodingKey {
        case name, values
        case colorHint = "color_hint"
    }

    public init(name: String = "", values: [Double] = [], colorHint: String = "") {
        self.name = name
        self.values = values
        self.colorHint = colorHint
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        values = try c.decodeIfPresent([Double].self, forKey: .values) ?? []
        colorHint = try c.decodeIfPresent(String.self, forKey: .colorHint) ?? ""
    }
}

/// One delta or total step in an evaluated waterfall chart.
public struct SheetWaterfallStep: Codable, Sendable, Equatable, Hashable {
    public var label: String
    public var delta: Double
    public var start: Double
    public var end: Double
    public var isTotal: Bool

    enum CodingKeys: String, CodingKey {
        case label, delta, start, end
        case isTotal = "is_total"
    }

    public init(
        label: String = "",
        delta: Double = 0,
        start: Double = 0,
        end: Double = 0,
        isTotal: Bool = false
    ) {
        self.label = label
        self.delta = delta
        self.start = start
        self.end = end
        self.isTotal = isTotal
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        label = try c.decodeIfPresent(String.self, forKey: .label) ?? ""
        delta = try c.decodeIfPresent(Double.self, forKey: .delta) ?? 0
        start = try c.decodeIfPresent(Double.self, forKey: .start) ?? 0
        end = try c.decodeIfPresent(Double.self, forKey: .end) ?? 0
        isTotal = try c.decodeIfPresent(Bool.self, forKey: .isTotal) ?? false
    }
}

/// One slice in an evaluated pie / donut chart.
public struct SheetPieSlice: Codable, Sendable, Equatable, Hashable {
    public var label: String
    public var value: Double
    public var percent: Double
    public var colorHint: String

    enum CodingKeys: String, CodingKey {
        case label, value, percent
        case colorHint = "color_hint"
    }

    public init(
        label: String = "",
        value: Double = 0,
        percent: Double = 0,
        colorHint: String = ""
    ) {
        self.label = label
        self.value = value
        self.percent = percent
        self.colorHint = colorHint
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        label = try c.decodeIfPresent(String.self, forKey: .label) ?? ""
        value = try c.decodeIfPresent(Double.self, forKey: .value) ?? 0
        percent = try c.decodeIfPresent(Double.self, forKey: .percent) ?? 0
        colorHint = try c.decodeIfPresent(String.self, forKey: .colorHint) ?? ""
    }
}

/// Resolved chart data returned by `GET /api/v1/sheets/{id}/charts/{cid}/data`.
public struct SheetEvaluatedChart: Codable, Sendable, Equatable, Hashable {
    public var chart: SheetChartRecord
    public var categories: [String]
    public var series: [SheetChartSeries]
    public var waterfall: [SheetWaterfallStep]
    public var slices: [SheetPieSlice]
    public var total: Double

    enum CodingKeys: String, CodingKey {
        case chart, categories, series, waterfall, slices, total
    }

    public init(
        chart: SheetChartRecord = SheetChartRecord(),
        categories: [String] = [],
        series: [SheetChartSeries] = [],
        waterfall: [SheetWaterfallStep] = [],
        slices: [SheetPieSlice] = [],
        total: Double = 0
    ) {
        self.chart = chart
        self.categories = categories
        self.series = series
        self.waterfall = waterfall
        self.slices = slices
        self.total = total
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        chart = try c.decode(SheetChartRecord.self, forKey: .chart)
        categories = try c.decodeIfPresent([String].self, forKey: .categories) ?? []
        series = try c.decodeIfPresent([SheetChartSeries].self, forKey: .series) ?? []
        waterfall = try c.decodeIfPresent([SheetWaterfallStep].self, forKey: .waterfall) ?? []
        slices = try c.decodeIfPresent([SheetPieSlice].self, forKey: .slices) ?? []
        total = try c.decodeIfPresent(Double.self, forKey: .total) ?? 0
    }
}

/// Filter applied to worksheet rows before pivot aggregation.
public struct SheetPivotFilter: Codable, Sendable, Equatable, Hashable {
    public var field: String
    public var op: String // eq|neq|contains|gt|gte|lt|lte
    public var value: String

    public init(field: String, op: String = "eq", value: String) {
        self.field = field
        self.op = op
        self.value = value
    }
}

/// Query payload for `POST /api/v1/sheets/{id}/pivot`.
public struct SheetPivotQuery: Codable, Sendable, Equatable, Hashable {
    public var sheetName: String?
    public var rowField: String
    public var colField: String?
    public var valueField: String?
    public var agg: String // sum|avg|count|min|max
    public var filters: [SheetPivotFilter]?
    public var sortBy: String?
    public var sortDir: String?

    enum CodingKeys: String, CodingKey {
        case agg, filters
        case sheetName = "sheet_name"
        case rowField = "row_field"
        case colField = "col_field"
        case valueField = "value_field"
        case sortBy = "sort_by"
        case sortDir = "sort_dir"
    }

    public init(
        sheetName: String? = nil,
        rowField: String,
        colField: String? = nil,
        valueField: String? = nil,
        agg: String = "sum",
        filters: [SheetPivotFilter]? = nil,
        sortBy: String? = nil,
        sortDir: String? = nil
    ) {
        self.sheetName = sheetName
        self.rowField = rowField
        self.colField = colField
        self.valueField = valueField
        self.agg = agg
        self.filters = filters
        self.sortBy = sortBy
        self.sortDir = sortDir
    }
}

/// One grouped row in a `SheetPivotResult`.
public struct SheetPivotRow: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { key }
    public var key: String
    public var values: [String: Double]
    public var total: Double
    public var count: Int

    public init(key: String = "", values: [String: Double] = [:], total: Double = 0, count: Int = 0) {
        self.key = key
        self.values = values
        self.total = total
        self.count = count
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        key = try c.decodeIfPresent(String.self, forKey: .key) ?? ""
        values = try c.decodeIfPresent([String: Double].self, forKey: .values) ?? [:]
        total = try c.decodeIfPresent(Double.self, forKey: .total) ?? 0
        count = try c.decodeIfPresent(Int.self, forKey: .count) ?? 0
    }

    enum CodingKeys: String, CodingKey {
        case key, values, total, count
    }
}

/// Computed pivot summary table with row, column, and grand totals.
public struct SheetPivotResult: Codable, Sendable, Equatable, Hashable {
    public var sheetName: String
    public var rowField: String
    public var colField: String?
    public var valueField: String
    public var agg: String
    public var colKeys: [String]
    public var rows: [SheetPivotRow]
    public var colTotals: [String: Double]
    public var grandTotal: Double
    public var totalRows: Int

    enum CodingKeys: String, CodingKey {
        case agg, rows
        case sheetName = "sheet_name"
        case rowField = "row_field"
        case colField = "col_field"
        case valueField = "value_field"
        case colKeys = "col_keys"
        case colTotals = "col_totals"
        case grandTotal = "grand_total"
        case totalRows = "total_rows"
    }

    public init(
        sheetName: String = "",
        rowField: String = "",
        colField: String? = nil,
        valueField: String = "",
        agg: String = "sum",
        colKeys: [String] = [],
        rows: [SheetPivotRow] = [],
        colTotals: [String: Double] = [:],
        grandTotal: Double = 0,
        totalRows: Int = 0
    ) {
        self.sheetName = sheetName
        self.rowField = rowField
        self.colField = colField
        self.valueField = valueField
        self.agg = agg
        self.colKeys = colKeys
        self.rows = rows
        self.colTotals = colTotals
        self.grandTotal = grandTotal
        self.totalRows = totalRows
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        sheetName = try c.decodeIfPresent(String.self, forKey: .sheetName) ?? ""
        rowField = try c.decodeIfPresent(String.self, forKey: .rowField) ?? ""
        colField = try c.decodeIfPresent(String.self, forKey: .colField)
        valueField = try c.decodeIfPresent(String.self, forKey: .valueField) ?? ""
        agg = try c.decodeIfPresent(String.self, forKey: .agg) ?? "sum"
        colKeys = try c.decodeIfPresent([String].self, forKey: .colKeys) ?? []
        rows = try c.decodeIfPresent([SheetPivotRow].self, forKey: .rows) ?? []
        colTotals = try c.decodeIfPresent([String: Double].self, forKey: .colTotals) ?? [:]
        grandTotal = try c.decodeIfPresent(Double.self, forKey: .grandTotal) ?? 0
        totalRows = try c.decodeIfPresent(Int.self, forKey: .totalRows) ?? 0
    }
}

// MARK: - Embedded Knowledge Block Spec Parser

/// Parsed specification for ```` ```sheet-range ```` and ```` ```sheet-chart ```` fenced blocks
/// embedded inside Knowledge pages. Supports both JSON objects and simple `key: value` YAML lines.
public struct SheetEmbedSpec: Sendable, Equatable, Hashable {
    public var workbookId: String
    public var sheet: String?
    public var range: String?
    public var chartId: String?
    public var title: String?
    public var height: Double?

    public init(
        workbookId: String,
        sheet: String? = nil,
        range: String? = nil,
        chartId: String? = nil,
        title: String? = nil,
        height: Double? = nil
    ) {
        self.workbookId = workbookId
        self.sheet = sheet
        self.range = range
        self.chartId = chartId
        self.title = title
        self.height = height
    }

    public static func parse(_ raw: String) -> SheetEmbedSpec? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }

        // 1) Try JSON object first when block starts with `{`.
        if trimmed.hasPrefix("{"),
           let data = trimmed.data(using: .utf8),
           let obj = try? JSONDecoder().decode([String: JSONValue].self, from: data)
        {
            return buildSpec(from: obj)
        }

        // 2) Fallback: simple `key: value` YAML lines.
        var map: [String: JSONValue] = [:]
        for rawLine in trimmed.split(whereSeparator: \.isNewline) {
            let line = rawLine.trimmingCharacters(in: .whitespaces)
            if line.isEmpty || line.hasPrefix("#") || line == "---" {
                continue
            }
            guard let colonIdx = line.firstIndex(of: ":") else { continue }
            let key = String(line[..<colonIdx]).trimmingCharacters(in: .whitespacesAndNewlines)
            var val = String(line[line.index(after: colonIdx)...]).trimmingCharacters(in: .whitespacesAndNewlines)
            if key.isEmpty { continue }

            // Strip inline comments outside quotes.
            if val.hasPrefix("\"") || val.hasPrefix("'") {
                let quote = val.first!
                var endQuoteIdx: String.Index?
                var idx = val.index(after: val.startIndex)
                while idx < val.endIndex {
                    if val[idx] == "\\" && quote == "\"" {
                        idx = val.index(after: idx)
                        if idx < val.endIndex {
                            idx = val.index(after: idx)
                        }
                        continue
                    }
                    if val[idx] == quote {
                        endQuoteIdx = idx
                        break
                    }
                    idx = val.index(after: idx)
                }
                if let endIdx = endQuoteIdx {
                    val = String(val[val.startIndex...endIdx])
                }
            } else if let hashIdx = val.range(of: " #")?.lowerBound {
                val = String(val[..<hashIdx]).trimmingCharacters(in: .whitespaces)
            }
            val = unquote(val)
            if !val.isEmpty {
                if let d = Double(val) {
                    // Store numeric strings as string unless height, so IDs/ranges stay strings.
                    if key.lowercased() == "height" {
                        map[key] = .double(d)
                        continue
                    }
                }
                map[key] = .string(val)
            }
        }
        return buildSpec(from: map)
    }

    private static func buildSpec(from dict: [String: JSONValue]) -> SheetEmbedSpec? {
        func stringFor(_ keys: [String]) -> String? {
            for k in keys {
                for (dk, dv) in dict where dk.caseInsensitiveCompare(k) == .orderedSame {
                    switch dv {
                    case .string(let s):
                        let t = s.trimmingCharacters(in: .whitespacesAndNewlines)
                        if !t.isEmpty { return t }
                    case .int(let i):
                        return String(i)
                    case .double(let d):
                        return String(d)
                    default:
                        break
                    }
                }
            }
            return nil
        }

        func doubleFor(_ keys: [String]) -> Double? {
            for k in keys {
                for (dk, dv) in dict where dk.caseInsensitiveCompare(k) == .orderedSame {
                    switch dv {
                    case .double(let d): return d
                    case .int(let i): return Double(i)
                    case .string(let s):
                        if let parsed = Double(s.trimmingCharacters(in: .whitespacesAndNewlines)) {
                            return parsed
                        }
                    default:
                        break
                    }
                }
            }
            return nil
        }

        guard let workbookId = stringFor(["workbook_id", "workbookId", "workbook"]) else {
            return nil
        }

        return SheetEmbedSpec(
            workbookId: workbookId,
            sheet: stringFor(["sheet", "sheet_name", "sheetName"]),
            range: stringFor(["range", "range_a1", "rangeA1"]),
            chartId: stringFor(["chart_id", "chartId", "chart"]),
            title: stringFor(["title"]),
            height: doubleFor(["height"])
        )
    }

    private static func unquote(_ s: String) -> String {
        if s.count >= 2 {
            if (s.hasPrefix("\"") && s.hasSuffix("\"")) || (s.hasPrefix("'") && s.hasSuffix("'")) {
                return String(s.dropFirst().dropLast())
            }
        }
        return s
    }
}

// MARK: - Request Bodies

private struct BindBaseRequestBody: Codable, Sendable {
    var sheetName: String
    var baseId: String?
    var baseName: String?
    var queryJson: JSONValue?
    var columns: [String]?
    var twoWay: Bool?

    enum CodingKeys: String, CodingKey {
        case columns
        case sheetName = "sheet_name"
        case baseId = "base_id"
        case baseName = "base_name"
        case queryJson = "query_json"
        case twoWay = "two_way"
    }
}

private struct PushBaseEditsRequestBody: Codable, Sendable {
    var sheetName: String?
    var edits: [SheetBasePushEdit]

    enum CodingKeys: String, CodingKey {
        case edits
        case sheetName = "sheet_name"
    }
}

private struct ImportSmartRequestBody: Codable, Sendable {
    var sheetName: String
    var kind: String
    var content: String?
    var contentBase64: String?
    var dedupColumns: [String]?
    var categoryRules: [SheetCategoryRule]?
    var autoCategorizeLocal: Bool?

    enum CodingKeys: String, CodingKey {
        case kind, content
        case sheetName = "sheet_name"
        case contentBase64 = "content_base64"
        case dedupColumns = "dedup_columns"
        case categoryRules = "category_rules"
        case autoCategorizeLocal = "auto_categorize_local"
    }
}

private struct CreateFeedRequestBody: Codable, Sendable {
    var sheetName: String
    var name: String
    var kind: String
    var httpRequestId: String?
    var jsonPath: String?
    var dedupColumns: [String]?
    var categoryRules: [SheetCategoryRule]?
    var autoCategorizeLocal: Bool?
    var scheduleMinutes: Int?

    enum CodingKeys: String, CodingKey {
        case name, kind
        case sheetName = "sheet_name"
        case httpRequestId = "http_request_id"
        case jsonPath = "json_path"
        case dedupColumns = "dedup_columns"
        case categoryRules = "category_rules"
        case autoCategorizeLocal = "auto_categorize_local"
        case scheduleMinutes = "schedule_minutes"
    }
}

private struct UpdateFeedRequestBody: Codable, Sendable {
    var sheetName: String?
    var name: String?
    var httpRequestId: String?
    var clearHttpRequest: Bool?
    var jsonPath: String?
    var dedupColumns: [String]?
    var categoryRules: [SheetCategoryRule]?
    var autoCategorizeLocal: Bool?
    var scheduleMinutes: Int?

    enum CodingKeys: String, CodingKey {
        case name
        case sheetName = "sheet_name"
        case httpRequestId = "http_request_id"
        case clearHttpRequest = "clear_http_request"
        case jsonPath = "json_path"
        case dedupColumns = "dedup_columns"
        case categoryRules = "category_rules"
        case autoCategorizeLocal = "auto_categorize_local"
        case scheduleMinutes = "schedule_minutes"
    }
}

private struct CreateChartRequestBody: Codable, Sendable {
    var sheetName: String
    var title: String
    var chartType: SheetChartType
    var rangeA1: String?
    var categoryCol: String?
    var valueCols: [String]?
    var options: JSONValue?
    var position: Int?

    enum CodingKeys: String, CodingKey {
        case title, options, position
        case sheetName = "sheet_name"
        case chartType = "chart_type"
        case rangeA1 = "range_a1"
        case categoryCol = "category_col"
        case valueCols = "value_cols"
    }
}

private struct UpdateChartRequestBody: Codable, Sendable {
    var sheetName: String?
    var title: String?
    var chartType: SheetChartType?
    var rangeA1: String?
    var categoryCol: String?
    var valueCols: [String]?
    var options: JSONValue?
    var position: Int?

    enum CodingKeys: String, CodingKey {
        case title, options, position
        case sheetName = "sheet_name"
        case chartType = "chart_type"
        case rangeA1 = "range_a1"
        case categoryCol = "category_col"
        case valueCols = "value_cols"
    }
}

// MARK: - Sheets Data Layer API

public enum SheetsDataAPI {
    // MARK: Base Bindings

    /// GET /api/v1/sheets/{id}/bindings
    public static func listBindings(workbookId: String) -> APIRequest<SheetBaseBindingListResponse> {
        APIRequest(
            method: "GET",
            template: "/sheets/{id}/bindings",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/bindings",
            decode: .json
        )
    }

    /// POST /api/v1/sheets/{id}/bindings
    public static func bindBase(
        workbookId: String,
        sheetName: String,
        baseId: String? = nil,
        baseName: String? = nil,
        queryJson: JSONValue? = nil,
        columns: [String]? = nil,
        twoWay: Bool = true
    ) -> APIRequest<SheetBaseBindResult> {
        let body = BindBaseRequestBody(
            sheetName: sheetName,
            baseId: baseId,
            baseName: baseName,
            queryJson: queryJson,
            columns: columns,
            twoWay: twoWay
        )
        return APIRequest(
            method: "POST",
            template: "/sheets/{id}/bindings",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/bindings",
            body: .json(body),
            decode: .json
        )
    }

    /// DELETE /api/v1/sheets/{id}/bindings/{bid}
    public static func deleteBinding(workbookId: String, bindingId: String) -> APIRequest<APIEmpty> {
        APIRequest(
            method: "DELETE",
            template: "/sheets/{id}/bindings/{bid}",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/bindings/\(APIPath.escape(bindingId))",
            decode: .empty
        )
    }

    /// POST /api/v1/sheets/{id}/bindings/{bid}/sync
    public static func syncBinding(workbookId: String, bindingId: String) -> APIRequest<SheetBaseBindResult> {
        APIRequest(
            method: "POST",
            template: "/sheets/{id}/bindings/{bid}/sync",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/bindings/\(APIPath.escape(bindingId))/sync",
            decode: .json
        )
    }

    /// POST /api/v1/sheets/{id}/bindings/{bid}/push
    public static func pushBaseEdits(
        workbookId: String,
        bindingId: String,
        sheetName: String? = nil,
        edits: [SheetBasePushEdit]
    ) -> APIRequest<SheetBasePushResult> {
        let body = PushBaseEditsRequestBody(sheetName: sheetName, edits: edits)
        return APIRequest(
            method: "POST",
            template: "/sheets/{id}/bindings/{bid}/push",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/bindings/\(APIPath.escape(bindingId))/push",
            body: .json(body),
            decode: .json
        )
    }

    // MARK: Embedded Range Query

    /// GET /api/v1/sheets/{id}/range?sheet=...&range=...
    public static func queryRange(
        workbookId: String,
        sheet: String? = nil,
        range: String? = nil
    ) -> APIRequest<SheetRangeResult> {
        var params: [URLQueryItem] = []
        if let sheet, !sheet.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            APIQuery.append(&params, "sheet", sheet)
        }
        if let range, !range.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            APIQuery.append(&params, "range", range)
        }
        return APIRequest(
            method: "GET",
            template: "/sheets/{id}/range",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/range",
            query: params,
            decode: .json
        )
    }

    // MARK: Smart Import & Feeds

    /// POST /api/v1/sheets/{id}/import-smart
    public static func importSmart(
        workbookId: String,
        sheetName: String,
        kind: String,
        content: String? = nil,
        contentBase64: String? = nil,
        dedupColumns: [String]? = nil,
        categoryRules: [SheetCategoryRule]? = nil,
        autoCategorizeLocal: Bool = false
    ) -> APIRequest<SheetSmartImportResult> {
        let body = ImportSmartRequestBody(
            sheetName: sheetName,
            kind: kind,
            content: content,
            contentBase64: contentBase64,
            dedupColumns: dedupColumns,
            categoryRules: categoryRules,
            autoCategorizeLocal: autoCategorizeLocal
        )
        return APIRequest(
            method: "POST",
            template: "/sheets/{id}/import-smart",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/import-smart",
            body: .json(body),
            decode: .json
        )
    }

    /// GET /api/v1/sheets/{id}/feeds
    public static func listFeeds(workbookId: String) -> APIRequest<SheetDataFeedListResponse> {
        APIRequest(
            method: "GET",
            template: "/sheets/{id}/feeds",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/feeds",
            decode: .json
        )
    }

    /// POST /api/v1/sheets/{id}/feeds
    public static func createFeed(
        workbookId: String,
        sheetName: String,
        name: String,
        kind: String = "http_request",
        httpRequestId: String? = nil,
        jsonPath: String? = nil,
        dedupColumns: [String]? = nil,
        categoryRules: [SheetCategoryRule]? = nil,
        autoCategorizeLocal: Bool = false,
        scheduleMinutes: Int = 0
    ) -> APIRequest<SheetDataFeed> {
        let body = CreateFeedRequestBody(
            sheetName: sheetName,
            name: name,
            kind: kind,
            httpRequestId: httpRequestId,
            jsonPath: jsonPath,
            dedupColumns: dedupColumns,
            categoryRules: categoryRules,
            autoCategorizeLocal: autoCategorizeLocal,
            scheduleMinutes: scheduleMinutes
        )
        return APIRequest(
            method: "POST",
            template: "/sheets/{id}/feeds",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/feeds",
            body: .json(body),
            decode: .json
        )
    }

    /// PATCH /api/v1/sheets/{id}/feeds/{fid}
    public static func updateFeed(
        workbookId: String,
        feedId: String,
        sheetName: String? = nil,
        name: String? = nil,
        httpRequestId: String? = nil,
        clearHttpRequest: Bool? = nil,
        jsonPath: String? = nil,
        dedupColumns: [String]? = nil,
        categoryRules: [SheetCategoryRule]? = nil,
        autoCategorizeLocal: Bool? = nil,
        scheduleMinutes: Int? = nil
    ) -> APIRequest<SheetDataFeed> {
        let body = UpdateFeedRequestBody(
            sheetName: sheetName,
            name: name,
            httpRequestId: httpRequestId,
            clearHttpRequest: clearHttpRequest,
            jsonPath: jsonPath,
            dedupColumns: dedupColumns,
            categoryRules: categoryRules,
            autoCategorizeLocal: autoCategorizeLocal,
            scheduleMinutes: scheduleMinutes
        )
        return APIRequest(
            method: "PATCH",
            template: "/sheets/{id}/feeds/{fid}",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/feeds/\(APIPath.escape(feedId))",
            body: .json(body),
            decode: .json
        )
    }

    /// DELETE /api/v1/sheets/{id}/feeds/{fid}
    public static func deleteFeed(workbookId: String, feedId: String) -> APIRequest<APIEmpty> {
        APIRequest(
            method: "DELETE",
            template: "/sheets/{id}/feeds/{fid}",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/feeds/\(APIPath.escape(feedId))",
            decode: .empty
        )
    }

    /// POST /api/v1/sheets/{id}/feeds/{fid}/run
    public static func runFeed(workbookId: String, feedId: String) -> APIRequest<SheetRunFeedResult> {
        APIRequest(
            method: "POST",
            template: "/sheets/{id}/feeds/{fid}/run",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/feeds/\(APIPath.escape(feedId))/run",
            decode: .json
        )
    }

    // MARK: Native Charts

    /// GET /api/v1/sheets/{id}/charts
    public static func listCharts(workbookId: String) -> APIRequest<SheetChartListResponse> {
        APIRequest(
            method: "GET",
            template: "/sheets/{id}/charts",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/charts",
            decode: .json
        )
    }

    /// POST /api/v1/sheets/{id}/charts
    public static func createChart(
        workbookId: String,
        sheetName: String,
        title: String,
        chartType: SheetChartType,
        rangeA1: String? = nil,
        categoryCol: String? = nil,
        valueCols: [String]? = nil,
        options: JSONValue? = nil,
        position: Int? = nil
    ) -> APIRequest<SheetChartRecord> {
        let body = CreateChartRequestBody(
            sheetName: sheetName,
            title: title,
            chartType: chartType,
            rangeA1: rangeA1,
            categoryCol: categoryCol,
            valueCols: valueCols,
            options: options,
            position: position
        )
        return APIRequest(
            method: "POST",
            template: "/sheets/{id}/charts",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/charts",
            body: .json(body),
            decode: .json
        )
    }

    /// PATCH /api/v1/sheets/{id}/charts/{cid}
    public static func updateChart(
        workbookId: String,
        chartId: String,
        sheetName: String? = nil,
        title: String? = nil,
        chartType: SheetChartType? = nil,
        rangeA1: String? = nil,
        categoryCol: String? = nil,
        valueCols: [String]? = nil,
        options: JSONValue? = nil,
        position: Int? = nil
    ) -> APIRequest<SheetChartRecord> {
        let body = UpdateChartRequestBody(
            sheetName: sheetName,
            title: title,
            chartType: chartType,
            rangeA1: rangeA1,
            categoryCol: categoryCol,
            valueCols: valueCols,
            options: options,
            position: position
        )
        return APIRequest(
            method: "PATCH",
            template: "/sheets/{id}/charts/{cid}",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/charts/\(APIPath.escape(chartId))",
            body: .json(body),
            decode: .json
        )
    }

    /// DELETE /api/v1/sheets/{id}/charts/{cid}
    public static func deleteChart(workbookId: String, chartId: String) -> APIRequest<APIEmpty> {
        APIRequest(
            method: "DELETE",
            template: "/sheets/{id}/charts/{cid}",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/charts/\(APIPath.escape(chartId))",
            decode: .empty
        )
    }

    /// GET /api/v1/sheets/{id}/charts/{cid}/data
    public static func evaluateChart(workbookId: String, chartId: String) -> APIRequest<SheetEvaluatedChart> {
        APIRequest(
            method: "GET",
            template: "/sheets/{id}/charts/{cid}/data",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/charts/\(APIPath.escape(chartId))/data",
            decode: .json
        )
    }

    // MARK: Pivot Summaries

    /// POST /api/v1/sheets/{id}/pivot
    public static func queryPivot(workbookId: String, query: SheetPivotQuery) -> APIRequest<SheetPivotResult> {
        APIRequest(
            method: "POST",
            template: "/sheets/{id}/pivot",
            path: "/api/v1/sheets/\(APIPath.escape(workbookId))/pivot",
            body: .json(query),
            decode: .json
        )
    }
}
