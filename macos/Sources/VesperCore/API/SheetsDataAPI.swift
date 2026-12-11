import Foundation
import VesperClient

// MARK: - Embedded Sheet Range Query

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

// MARK: - Embedded Native Charts

/// Supported chart types for embedded Knowledge `sheet-chart` blocks.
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

// MARK: - Sheets Embed Query API

public enum SheetsDataAPI {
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

    /// GET /api/v1/sheets/{id}/charts/{cid}/data
    public static func evaluateChart(workbookId: String, chartId: String) -> APIRequest<SheetEvaluatedChart> {
        .get(
            "/sheets/\(APIPath.escape(workbookId))/charts/\(APIPath.escape(chartId))/data",
            template: "/sheets/{id}/charts/{cid}/data"
        )
    }
}
