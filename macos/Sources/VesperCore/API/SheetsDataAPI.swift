import Foundation
import VesperClient

// MARK: - Embedded Sheet Range & Chart Models (UniFFI `vesper-client-api`)

/// Compact evaluated cell for embedded Knowledge `sheet-range` blocks.
public typealias SheetRangeCell = ApiSheetRangeCell

/// Evaluated grid slice returned for `sheet-range` embeds.
public typealias SheetRangeResult = ApiSheetRangeResult

/// Persisted chart definition bound to a worksheet range.
public typealias SheetChartRecord = ApiSheetChartRecord

extension SheetRangeCell {
    public var ref: String { cellRef }

    public var value: JSONValue? {
        guard let raw = valueJson, let data = raw.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(JSONValue.self, from: data)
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
}
