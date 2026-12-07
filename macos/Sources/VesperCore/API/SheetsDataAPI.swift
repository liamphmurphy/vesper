import Foundation
import VesperClient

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

/// Outcome of a single two-way writeback cell edit.

/// Summarizes a batch of two-way writeback edits from Sheets to Knowledge.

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
extension SheetCategoryRule: Identifiable {
    public var id: String { "\(matchMode):\(field ?? ""):\(pattern)->\(category)" }
}

/// Saved refreshable data feed attached to a workbook sheet.

/// Response wrapper for `GET /api/v1/sheets/{id}/feeds`.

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
        peShChartTypeMeta(chartType: rawValue).label
    }

    public var sfSymbol: String {
        peShChartTypeMeta(chartType: rawValue).sfSymbol
    }

    public init(from decoder: any Decoder) throws {
        let raw = (try? decoder.singleValueContainer().decode(String.self)) ?? ""
        let canonical = peShChartTypeMeta(chartType: raw).canonical
        self = SheetChartType(rawValue: canonical) ?? .bar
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

/// One delta or total step in an evaluated waterfall chart.

/// One slice in an evaluated pie / donut chart.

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

/// Query payload for `POST /api/v1/sheets/{id}/pivot`.

/// One grouped row in a `SheetPivotResult`.
extension SheetPivotRow: Identifiable {
    public var id: String { key }
}

/// Computed pivot summary table with row, column, and grand totals.

// MARK: - Embedded Knowledge Block Spec Parser

/// Parsed specification for ```` ```sheet-range ```` and ```` ```sheet-chart ```` fenced blocks
/// embedded inside Knowledge pages. Supports both JSON objects and simple `key: value` YAML lines.
extension SheetEmbedSpec {
    public static func parse(_ raw: String) -> SheetEmbedSpec? {
        guard let dto = peShParseEmbedSpec(raw: raw) else {
            return nil
        }
        return SheetEmbedSpec(
            workbookId: dto.workbookId,
            sheet: dto.sheet,
            range: dto.range,
            chartId: dto.chartId,
            title: dto.title,
            height: dto.height
        )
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
        .get("/sheets/\(APIPath.escape(workbookId))/bindings", template: "/sheets/{id}/bindings")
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
        .post(
            "/sheets/\(APIPath.escape(workbookId))/bindings",
            template: "/sheets/{id}/bindings",
            body: .json(BindBaseRequestBody(
                sheetName: sheetName,
                baseId: baseId,
                baseName: baseName,
                queryJson: queryJson,
                columns: columns,
                twoWay: twoWay
            ))
        )
    }

    /// DELETE /api/v1/sheets/{id}/bindings/{bid}
    public static func deleteBinding(workbookId: String, bindingId: String) -> APIRequest<APIEmpty> {
        .delete(
            "/sheets/\(APIPath.escape(workbookId))/bindings/\(APIPath.escape(bindingId))",
            template: "/sheets/{id}/bindings/{bid}",
            decode: .empty
        )
    }

    /// POST /api/v1/sheets/{id}/bindings/{bid}/sync
    public static func syncBinding(workbookId: String, bindingId: String) -> APIRequest<SheetBaseBindResult> {
        .post(
            "/sheets/\(APIPath.escape(workbookId))/bindings/\(APIPath.escape(bindingId))/sync",
            template: "/sheets/{id}/bindings/{bid}/sync"
        )
    }

    /// POST /api/v1/sheets/{id}/bindings/{bid}/push
    public static func pushBaseEdits(
        workbookId: String,
        bindingId: String,
        sheetName: String? = nil,
        edits: [SheetBasePushEdit]
    ) -> APIRequest<SheetBasePushResult> {
        .post(
            "/sheets/\(APIPath.escape(workbookId))/bindings/\(APIPath.escape(bindingId))/push",
            template: "/sheets/{id}/bindings/{bid}/push",
            body: .json(PushBaseEditsRequestBody(sheetName: sheetName, edits: edits))
        )
    }

    // MARK: Embedded Range Query

    /// GET /api/v1/sheets/{id}/range?sheet=...&range=...
    public static func queryRange(
        workbookId: String,
        sheet: String? = nil,
        range: String? = nil
    ) -> APIRequest<SheetRangeResult> {
        .get(
            "/sheets/\(APIPath.escape(workbookId))/range",
            template: "/sheets/{id}/range",
            query: APIQuery.items(
                ("sheet", sheet.flatMap { $0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : $0 }),
                ("range", range.flatMap { $0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : $0 })
            )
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
        .post(
            "/sheets/\(APIPath.escape(workbookId))/import-smart",
            template: "/sheets/{id}/import-smart",
            body: .json(ImportSmartRequestBody(
                sheetName: sheetName,
                kind: kind,
                content: content,
                contentBase64: contentBase64,
                dedupColumns: dedupColumns,
                categoryRules: categoryRules,
                autoCategorizeLocal: autoCategorizeLocal
            ))
        )
    }

    /// GET /api/v1/sheets/{id}/feeds
    public static func listFeeds(workbookId: String) -> APIRequest<SheetDataFeedListResponse> {
        .get("/sheets/\(APIPath.escape(workbookId))/feeds", template: "/sheets/{id}/feeds")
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
        .post(
            "/sheets/\(APIPath.escape(workbookId))/feeds",
            template: "/sheets/{id}/feeds",
            body: .json(CreateFeedRequestBody(
                sheetName: sheetName,
                name: name,
                kind: kind,
                httpRequestId: httpRequestId,
                jsonPath: jsonPath,
                dedupColumns: dedupColumns,
                categoryRules: categoryRules,
                autoCategorizeLocal: autoCategorizeLocal,
                scheduleMinutes: scheduleMinutes
            ))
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
        .patch(
            "/sheets/\(APIPath.escape(workbookId))/feeds/\(APIPath.escape(feedId))",
            template: "/sheets/{id}/feeds/{fid}",
            body: .json(UpdateFeedRequestBody(
                sheetName: sheetName,
                name: name,
                httpRequestId: httpRequestId,
                clearHttpRequest: clearHttpRequest,
                jsonPath: jsonPath,
                dedupColumns: dedupColumns,
                categoryRules: categoryRules,
                autoCategorizeLocal: autoCategorizeLocal,
                scheduleMinutes: scheduleMinutes
            ))
        )
    }

    /// DELETE /api/v1/sheets/{id}/feeds/{fid}
    public static func deleteFeed(workbookId: String, feedId: String) -> APIRequest<APIEmpty> {
        .delete(
            "/sheets/\(APIPath.escape(workbookId))/feeds/\(APIPath.escape(feedId))",
            template: "/sheets/{id}/feeds/{fid}",
            decode: .empty
        )
    }

    /// POST /api/v1/sheets/{id}/feeds/{fid}/run
    public static func runFeed(workbookId: String, feedId: String) -> APIRequest<SheetRunFeedResult> {
        .post(
            "/sheets/\(APIPath.escape(workbookId))/feeds/\(APIPath.escape(feedId))/run",
            template: "/sheets/{id}/feeds/{fid}/run"
        )
    }

    // MARK: Native Charts

    /// GET /api/v1/sheets/{id}/charts
    public static func listCharts(workbookId: String) -> APIRequest<SheetChartListResponse> {
        .get("/sheets/\(APIPath.escape(workbookId))/charts", template: "/sheets/{id}/charts")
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
        .post(
            "/sheets/\(APIPath.escape(workbookId))/charts",
            template: "/sheets/{id}/charts",
            body: .json(CreateChartRequestBody(
                sheetName: sheetName,
                title: title,
                chartType: chartType,
                rangeA1: rangeA1,
                categoryCol: categoryCol,
                valueCols: valueCols,
                options: options,
                position: position
            ))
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
        .patch(
            "/sheets/\(APIPath.escape(workbookId))/charts/\(APIPath.escape(chartId))",
            template: "/sheets/{id}/charts/{cid}",
            body: .json(UpdateChartRequestBody(
                sheetName: sheetName,
                title: title,
                chartType: chartType,
                rangeA1: rangeA1,
                categoryCol: categoryCol,
                valueCols: valueCols,
                options: options,
                position: position
            ))
        )
    }

    /// DELETE /api/v1/sheets/{id}/charts/{cid}
    public static func deleteChart(workbookId: String, chartId: String) -> APIRequest<APIEmpty> {
        .delete(
            "/sheets/\(APIPath.escape(workbookId))/charts/\(APIPath.escape(chartId))",
            template: "/sheets/{id}/charts/{cid}",
            decode: .empty
        )
    }

    /// GET /api/v1/sheets/{id}/charts/{cid}/data
    public static func evaluateChart(workbookId: String, chartId: String) -> APIRequest<SheetEvaluatedChart> {
        .get(
            "/sheets/\(APIPath.escape(workbookId))/charts/\(APIPath.escape(chartId))/data",
            template: "/sheets/{id}/charts/{cid}/data"
        )
    }

    // MARK: Pivot Summaries

    /// POST /api/v1/sheets/{id}/pivot
    public static func queryPivot(workbookId: String, query: SheetPivotQuery) -> APIRequest<SheetPivotResult> {
        .post("/sheets/\(APIPath.escape(workbookId))/pivot", template: "/sheets/{id}/pivot", body: .json(query))
    }
}
