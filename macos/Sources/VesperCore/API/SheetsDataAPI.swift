import Foundation
import VesperClient

// MARK: - Embedded Sheet Range & Chart Models (UniFFI `vesper-client-api`)

/// Display formatting and visual styling for a single spreadsheet cell.
public typealias SheetCellFormat = ApiSheetCellFormat

/// Compact evaluated cell for embedded Knowledge `sheet-range` blocks.
public typealias SheetRangeCell = ApiSheetRangeCell

/// Evaluated grid slice returned for `sheet-range` embeds.
public typealias SheetRangeResult = ApiSheetRangeResult

/// Persisted chart definition bound to a worksheet range.
public typealias SheetChartRecord = ApiSheetChartRecord

/// Resolved chart data returned by `GET /api/v1/sheets/{id}/charts/{cid}/data`.
public typealias SheetEvaluatedChart = ApiSheetEvaluatedChart

extension SheetRangeCell {
    public var ref: String { cellRef }

    public var value: JSONValue? {
        guard let raw = valueJson, let data = raw.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(JSONValue.self, from: data)
    }

    public var isNumeric: Bool {
        switch value {
        case .int, .double: return true
        default: return false
        }
    }
}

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

    public static func resolve(_ raw: String) -> SheetChartType {
        SheetChartType(rawValue: peShChartTypeMeta(chartType: raw).canonical) ?? .bar
    }

    public init(from decoder: any Decoder) throws {
        let raw = (try? decoder.singleValueContainer().decode(String.self)) ?? ""
        self = Self.resolve(raw)
    }
}

extension SheetChartRecord: Identifiable {
    public var resolvedChartType: SheetChartType {
        SheetChartType.resolve(chartType)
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

// MARK: - Sheets Embed Query API (Rust `vesper-client-api`)

public enum SheetsDataAPI {
    /// GET /api/v1/sheets/{id}/range?sheet=...&range=...
    public static func queryRange(
        workbookId: String,
        sheet: String? = nil,
        range: String? = nil,
        using client: APIClient
    ) async throws -> SheetRangeResult {
        try await apiSheetsQueryRange(
            config: client.rustSessionConfig,
            transport: client.asRustTransport(),
            workbookId: workbookId,
            sheet: sheet,
            range: range
        )
    }

    /// GET /api/v1/sheets/{id}/charts/{cid}/data
    public static func evaluateChart(
        workbookId: String,
        chartId: String,
        using client: APIClient
    ) async throws -> SheetEvaluatedChart {
        try await apiSheetsEvaluateChart(
            config: client.rustSessionConfig,
            transport: client.asRustTransport(),
            workbookId: workbookId,
            chartId: chartId
        )
    }
}
