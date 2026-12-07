import Foundation
import VesperClient

/// Error returned when a ```chart or ```stats fence cannot be parsed or fails validation.
public struct ChatChartError: Error, Sendable, Equatable, LocalizedError {
    public var message: String

    public init(_ message: String) {
        self.message = message
    }

    public var errorDescription: String? { message }

    /// Runs a Rust chart/stats/map parser and maps `RbError.Invalid` onto `ChatChartError`.
    static func parseRust<Record, Spec>(
        _ parser: () throws -> Record,
        map: (Record) -> Spec
    ) -> Result<Spec, ChatChartError> {
        do {
            return .success(map(try parser()))
        } catch let RbError.Invalid(message) {
            return .failure(ChatChartError(message))
        } catch {
            return .failure(ChatChartError(error.localizedDescription))
        }
    }
}

public typealias ChatChartType = RbChartType

extension RbChartType: CaseIterable {
    public static var allCases: [RbChartType] {
        [
            .bar, .stackedBar, .line, .area, .stackedArea, .scatter,
            .histogram, .heatmap, .calendarHeatmap, .radar, .sparkline,
            .waterfall, .sankey,
        ]
    }

    public var rawValue: String {
        switch self {
        case .bar: "bar"
        case .stackedBar: "stacked-bar"
        case .line: "line"
        case .area: "area"
        case .stackedArea: "stacked-area"
        case .scatter: "scatter"
        case .histogram: "histogram"
        case .heatmap: "heatmap"
        case .calendarHeatmap: "calendar-heatmap"
        case .radar: "radar"
        case .sparkline: "sparkline"
        case .waterfall: "waterfall"
        case .sankey: "sankey"
        }
    }
}

public typealias ChatWaterfallItem = RbChartWaterfallItem

extension RbChartWaterfallItem: Identifiable {
    public typealias Kind = RbChartWaterfallKind

    public init(id: Int, label: String, value: Double, kind: Kind, startY: Double, endY: Double) {
        self.init(id: UInt32(clamping: id), label: label, value: value, kind: kind, startY: startY, endY: endY)
    }
}

public typealias ChatSankeyNode = RbChartSankeyNode

extension RbChartSankeyNode: Identifiable {
    public init(id: String, label: String) {
        self.init(id: id, label: label, group: nil)
    }
}

public typealias ChatSankeyLink = RbChartSankeyLink

extension RbChartSankeyLink: Identifiable {
    public var id: String { "\(from)->\(to)" }
}

public typealias ChatSankeyData = RbChartSankeyData
public typealias ChatChartPoint = RbChartPoint
public typealias ChatChartSeries = RbChartSeries

extension RbChartSeries {
    public init(name: String, values: [Double?]) {
        self.init(name: name, values: values, points: [])
    }

    public init(name: String, points: [ChatChartPoint]) {
        self.init(name: name, values: [], points: points)
    }
}

public typealias ChatChartAxis = RbChartAxis

extension RbChartAxis {
    public init() {
        self.init(label: nil, unit: nil)
    }

    public init(label: String?) {
        self.init(label: label, unit: nil)
    }
}

public struct ChatHistogramBin: Sendable, Equatable, Hashable {
    public var lower: Double
    public var upper: Double
    public var count: Int
    public var label: String

    public init(lower: Double, upper: Double, count: Int, label: String) {
        self.lower = lower
        self.upper = upper
        self.count = count
        self.label = label
    }
}

public typealias ChatHeatmapData = RbChartHeatmapData
public typealias ChatCalendarDay = RbChartCalendarDay

/// Tabular view of a chart's underlying data (for the Show Table toggle).
public struct ChatChartTable: Sendable, Equatable {
    public var headers: [String]
    public var rows: [[String]]

    public init(headers: [String], rows: [[String]]) {
        self.headers = headers
        self.rows = rows
    }
}

/// Pure Swift parser/validator/formatter for ```chart JSON specs (LAZYAGENTS-321).
public struct ChatChartSpec: Sendable, Equatable, Hashable {
    public enum Limits {
        public static let series = 8
        public static let scatterSeries = 3
        public static let categories = 60
        public static let points = 500
        public static let histogramValues = 2000
        public static let heatmapAxis = 32
        public static let calendarDays = 400
    }

    public var type: ChatChartType
    public var title: String?
    public var subtitle: String?
    public var x: ChatChartAxis
    public var y: ChatChartAxis
    public var categories: [String]
    public var series: [ChatChartSeries]
    public var histogramBins: [ChatHistogramBin]
    public var heatmap: ChatHeatmapData?
    public var calendarDays: [ChatCalendarDay]
    public var radarMax: Double?
    public var sparklineValues: [Double]
    public var sparklineDelta: String?
    public var sparklineTone: String?
    public var waterfallItems: [ChatWaterfallItem]
    public var sankey: ChatSankeyData?

    public init(
        type: ChatChartType,
        title: String? = nil,
        subtitle: String? = nil,
        x: ChatChartAxis = ChatChartAxis(),
        y: ChatChartAxis = ChatChartAxis(),
        categories: [String] = [],
        series: [ChatChartSeries] = [],
        histogramBins: [ChatHistogramBin] = [],
        heatmap: ChatHeatmapData? = nil,
        calendarDays: [ChatCalendarDay] = [],
        radarMax: Double? = nil,
        sparklineValues: [Double] = [],
        sparklineDelta: String? = nil,
        sparklineTone: String? = nil,
        waterfallItems: [ChatWaterfallItem] = [],
        sankey: ChatSankeyData? = nil
    ) {
        self.type = type
        self.title = title
        self.subtitle = subtitle
        self.x = x
        self.y = y
        self.categories = categories
        self.series = series
        self.histogramBins = histogramBins
        self.heatmap = heatmap
        self.calendarDays = calendarDays
        self.radarMax = radarMax
        self.sparklineValues = sparklineValues
        self.sparklineDelta = sparklineDelta
        self.sparklineTone = sparklineTone
        self.waterfallItems = waterfallItems
        self.sankey = sankey
    }

    /// True when a code fence's info string starts with `chart` (case-insensitive).
    public static func isChartFence(_ info: String?) -> Bool {
        let first = (info ?? "")
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .split(whereSeparator: \.isWhitespace)
            .first
        return first?.lowercased() == "chart"
    }

    /// Parses and validates a ```chart JSON payload via the Rust core (`rich_blocks/charts/chart.rs`).
    public static func parse(_ code: String) -> Result<ChatChartSpec, ChatChartError> {
        ChatChartError.parseRust({ try parseRbChart(source: code) }) { chart in
            ChatChartSpec(
                type: chart.chartType,
                title: chart.title,
                subtitle: chart.subtitle,
                x: chart.x,
                y: chart.y,
                categories: chart.categories,
                series: chart.series,
                histogramBins: chart.histogramBins.map {
                    ChatHistogramBin(lower: $0.lower, upper: $0.upper, count: Int($0.count), label: $0.label)
                },
                heatmap: chart.heatmap,
                calendarDays: chart.calendarDays,
                radarMax: chart.radarMax,
                sparklineValues: chart.sparklineValues,
                sparklineDelta: chart.sparklineDelta,
                sparklineTone: chart.sparklineTone,
                waterfallItems: chart.waterfallItems,
                sankey: chart.sankey
            )
        }
    }

    public static func computeHistogramBins(values: [Double], binCount: Int, minVal: Double, maxVal: Double) -> [ChatHistogramBin] {
        guard !values.isEmpty else { return [] }
        if minVal == maxVal {
            let label = compactNumber(minVal)
            return [ChatHistogramBin(lower: minVal, upper: maxVal, count: values.count, label: label)]
        }
        let count = max(2, binCount)
        let width = (maxVal - minVal) / Double(count)
        var counts = Array(repeating: 0, count: count)
        for v in values {
            // Clamp as a Double: a range too wide (`maxVal - minVal` overflows) or too narrow (`width`
            // underflows to 0) makes the position infinite or NaN, and `Int(_:)` traps on either.
            // NaN is 0/0 at the minimum or inf/inf toward the maximum.
            let position = ((v - minVal) / width).rounded(.down)
            let idx = position.isNaN ? (v > minVal ? count - 1 : 0) : Int(min(max(position, 0), Double(count - 1)))
            counts[idx] += 1
        }
        return (0..<count).map { i in
            let lo = minVal + Double(i) * width
            let hi = minVal + Double(i + 1) * width
            return ChatHistogramBin(
                lower: lo,
                upper: hi,
                count: counts[i],
                label: "\(compactNumber(lo))–\(compactNumber(hi))"
            )
        }
    }

    // MARK: - Ticks & Formatting

    /// Evenly spaced round numbers covering `min...max`, widening endpoints to land on ticks.
    public static func niceTicks(min: Double, max: Double, count: Int = 5) -> [Double] {
        if min == max {
            let pad = abs(min) == 0 ? 1.0 : abs(min)
            return niceTicks(min: min - pad, max: max + pad, count: count)
        }
        let lo = Swift.min(min, max)
        let hi = Swift.max(min, max)
        let rough = (hi - lo) / Double(Swift.max(1, count - 1))
        let mag = pow(10.0, floor(log10(rough)))
        let candidates = [1.0, 2.0, 2.5, 5.0, 10.0].map { $0 * mag }
        let step = candidates.first(where: { $0 >= rough }) ?? (10.0 * mag)
        // A span that overflows, or underflows to a zero step, makes these NaN or infinite, where
        // `Int(_:)` traps; such a range just gets its endpoints.
        guard let first = Int(exactly: floor(lo / step)), let last = Int(exactly: ceil(hi / step)),
              last >= first else { return [lo, hi] }
        return (first...last).map { i in
            roundToPrecision(Double(i) * step, significantDigits: 12)
        }
    }

    /// Compact representation from 1,000 up: `1K`, `2.5M`, `1.25B`, `3T`.
    public static func compactNumber(_ value: Double) -> String {
        guard value.isFinite else { return "—" }
        let absVal = abs(value)
        let scales: [(Double, String)] = [
            (1e12, "T"),
            (1e9, "B"),
            (1e6, "M"),
            (1e3, "K"),
        ]
        for (limit, suffix) in scales where absVal >= limit {
            let scaled = roundToPrecision(value / limit, significantDigits: 3)
            return "\(formatCleanNumber(scaled))\(suffix)"
        }
        let rounded = roundToPrecision(value, significantDigits: 4)
        return formatCleanNumber(rounded)
    }

    /// Formats a value string with its unit: currency symbols lead (after `-`), `%`/`°` attach directly, others follow with a space.
    public static func withUnit(_ value: String, unit: String?) -> String {
        guard let unit, !unit.isEmpty else { return value }
        if unit == "$" || unit == "€" || unit == "£" || unit == "¥" {
            if value.hasPrefix("-") {
                return "-\(unit)\(value.dropFirst())"
            }
            return "\(unit)\(value)"
        }
        if unit.hasPrefix("%") || unit.hasPrefix("°") {
            return "\(value)\(unit)"
        }
        return "\(value) \(unit)"
    }

    /// Formatted value using `compactNumber` and this chart's `y.unit`.
    public func formattedValue(_ value: Double) -> String {
        Self.withUnit(Self.compactNumber(value), unit: y.unit)
    }

    /// Builds an accessible data table mirroring the chart's underlying values for every chart type.
    public func tableRows() -> ChatChartTable {
        switch type {
        case .scatter:
            let xHeader = x.label ?? "X"
            let yHeader = y.label ?? "Y"
            let showSeries = series.count > 1
            let headers = showSeries ? ["Series", xHeader, yHeader] : [xHeader, yHeader]
            var rows: [[String]] = []
            for s in series {
                for p in s.points {
                    let xStr = Self.compactNumber(p.x)
                    let yStr = formattedValue(p.y)
                    rows.append(showSeries ? [s.name, xStr, yStr] : [xStr, yStr])
                }
            }
            return ChatChartTable(headers: headers, rows: rows)

        case .histogram:
            let headers = [x.label ?? "Range", y.label ?? "Count"]
            let rows = histogramBins.map { [$0.label, String($0.count)] }
            return ChatChartTable(headers: headers, rows: rows)

        case .heatmap:
            guard let hm = heatmap else { return ChatChartTable(headers: [], rows: []) }
            let headers = [y.label ?? "Row"] + hm.xLabels
            let rows = hm.yLabels.enumerated().map { rIdx, yLab in
                [yLab] + hm.matrix[rIdx].map { v in v.map(formattedValue) ?? "—" }
            }
            return ChatChartTable(headers: headers, rows: rows)

        case .calendarHeatmap:
            let headers = ["Date", y.label ?? "Value"]
            let rows = calendarDays.map { [$0.date, formattedValue($0.value)] }
            return ChatChartTable(headers: headers, rows: rows)

        case .sparkline:
            let headers = ["Point", y.label ?? "Value"]
            let rows = sparklineValues.enumerated().map { [String($0.offset + 1), formattedValue($0.element)] }
            return ChatChartTable(headers: headers, rows: rows)

        case .waterfall:
            let headers = [x.label ?? "Step", "Change", "Running Total"]
            let rows = waterfallItems.map { item in
                let change = item.kind == .delta && item.value > 0
                    ? "+\(formattedValue(item.value))"
                    : formattedValue(item.value)
                return [item.label, change, formattedValue(item.endY)]
            }
            return ChatChartTable(headers: headers, rows: rows)

        case .sankey:
            let headers = ["From", "To", y.label ?? "Flow"]
            let labels = Dictionary(uniqueKeysWithValues: (sankey?.nodes ?? []).map { ($0.id, $0.label) })
            let rows = (sankey?.links ?? []).map { link in
                [labels[link.from] ?? link.from, labels[link.to] ?? link.to, formattedValue(link.value)]
            }
            return ChatChartTable(headers: headers, rows: rows)

        case .bar, .stackedBar, .line, .area, .stackedArea, .radar:
            let catHeader = x.label ?? (type == .radar ? "Axis" : "Category")
            let valueHeaders = series.map { $0.name.isEmpty ? (y.label ?? "Value") : $0.name }
            let headers = [catHeader] + valueHeaders
            var rows: [[String]] = []
            rows.reserveCapacity(categories.count)
            for (idx, cat) in categories.enumerated() {
                var row = [cat]
                for s in series {
                    if idx < s.values.count, let v = s.values[idx] {
                        row.append(formattedValue(v))
                    } else {
                        row.append("—")
                    }
                }
                rows.append(row)
            }
            return ChatChartTable(headers: headers, rows: rows)
        }
    }

    // MARK: - Private Number Helpers

    private static func roundToPrecision(_ value: Double, significantDigits: Int) -> Double {
        guard value != 0, value.isFinite else { return 0 }
        let magnitude = floor(log10(abs(value)))
        let factor = pow(10.0, Double(significantDigits - 1) - magnitude)
        let rounded = (value * factor).rounded() / factor
        return rounded == 0 ? 0 : rounded
    }

    private static func formatCleanNumber(_ value: Double) -> String {
        if value == 0 { return "0" }
        if value.rounded() == value && abs(value) < 1e15 {
            return String(Int64(value))
        }
        let s = String(format: "%.12g", value)
        return s == "-0" ? "0" : s
    }
}

// MARK: - Stat Tiles / KPI Row (`stats` fence, LAZYAGENTS-321)

public struct ChatStatTile: Sendable, Equatable, Hashable, Identifiable {
    public var id: Int
    public var label: String
    public var value: String
    public var delta: String?
    public var tone: String?
    public var subtitle: String?
    public var sparkline: [Double]

    public init(
        id: Int,
        label: String,
        value: String,
        delta: String? = nil,
        tone: String? = nil,
        subtitle: String? = nil,
        sparkline: [Double] = []
    ) {
        self.id = id
        self.label = label
        self.value = value
        self.delta = delta
        self.tone = tone
        self.subtitle = subtitle
        self.sparkline = sparkline
    }
}

public struct ChatStatsSpec: Sendable, Equatable, Hashable {
    public var title: String?
    public var subtitle: String?
    public var items: [ChatStatTile]

    public init(title: String? = nil, subtitle: String? = nil, items: [ChatStatTile]) {
        self.title = title
        self.subtitle = subtitle
        self.items = items
    }

    public static func isStatsFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "stats"
    }

    /// Parses and validates a ```stats JSON payload via the Rust core (`rich_blocks/charts/stats.rs`).
    public static func parse(_ code: String) -> Result<ChatStatsSpec, ChatChartError> {
        ChatChartError.parseRust({ try parseRbStats(source: code) }) { stats in
            ChatStatsSpec(
                title: stats.title,
                subtitle: stats.subtitle,
                items: stats.items.map {
                    ChatStatTile(
                        id: Int($0.id),
                        label: $0.label,
                        value: $0.value,
                        delta: $0.delta,
                        tone: $0.tone,
                        subtitle: $0.subtitle,
                        sparkline: $0.sparkline
                    )
                }
            )
        }
    }
}
