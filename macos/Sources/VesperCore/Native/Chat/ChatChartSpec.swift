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

public enum ChatChartType: String, Sendable, Equatable, Hashable, Codable, CaseIterable {
    case bar
    case stackedBar = "stacked-bar"
    case line
    case area
    case stackedArea = "stacked-area"
    case scatter
    case histogram
    case heatmap
    case calendarHeatmap = "calendar-heatmap"
    case radar
    case sparkline
    case waterfall
    case sankey
}

public struct ChatWaterfallItem: Sendable, Equatable, Hashable, Identifiable {
    public enum Kind: String, Sendable, Equatable, Hashable {
        case start
        case delta
        case total
    }

    public let id: Int
    public let label: String
    public let value: Double
    public let kind: Kind
    public let startY: Double
    public let endY: Double

    public init(id: Int, label: String, value: Double, kind: Kind, startY: Double, endY: Double) {
        self.id = id
        self.label = label
        self.value = value
        self.kind = kind
        self.startY = startY
        self.endY = endY
    }
}

public struct ChatSankeyNode: Sendable, Equatable, Hashable, Identifiable {
    public let id: String
    public let label: String
    public let group: String?

    public init(id: String, label: String, group: String? = nil) {
        self.id = id
        self.label = label
        self.group = group
    }
}

public struct ChatSankeyLink: Sendable, Equatable, Hashable, Identifiable {
    public var id: String { "\(from)->\(to)" }
    public let from: String
    public let to: String
    public let value: Double

    public init(from: String, to: String, value: Double) {
        self.from = from
        self.to = to
        self.value = value
    }
}

public struct ChatSankeyData: Sendable, Equatable, Hashable {
    public let nodes: [ChatSankeyNode]
    public let links: [ChatSankeyLink]

    public init(nodes: [ChatSankeyNode], links: [ChatSankeyLink]) {
        self.nodes = nodes
        self.links = links
    }
}

public struct ChatChartPoint: Sendable, Equatable, Hashable {
    public var x: Double
    public var y: Double

    public init(x: Double, y: Double) {
        self.x = x
        self.y = y
    }
}

public struct ChatChartSeries: Sendable, Equatable, Hashable {
    public var name: String
    /// One value per category for bar/stacked-bar/line/area/stacked-area/radar; `nil` marks a gap.
    public var values: [Double?]
    /// `(x, y)` pairs for scatter charts.
    public var points: [ChatChartPoint]

    public init(name: String, values: [Double?] = [], points: [ChatChartPoint] = []) {
        self.name = name
        self.values = values
        self.points = points
    }
}

public struct ChatChartAxis: Sendable, Equatable, Hashable {
    public var label: String?
    public var unit: String?

    public init(label: String? = nil, unit: String? = nil) {
        self.label = label
        self.unit = unit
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

public struct ChatHeatmapData: Sendable, Equatable, Hashable {
    public var xLabels: [String]
    public var yLabels: [String]
    /// Row-major (`yLabels.count` rows × `xLabels.count` cols).
    public var matrix: [[Double?]]
    public var minValue: Double
    public var maxValue: Double

    public init(xLabels: [String], yLabels: [String], matrix: [[Double?]], minValue: Double, maxValue: Double) {
        self.xLabels = xLabels
        self.yLabels = yLabels
        self.matrix = matrix
        self.minValue = minValue
        self.maxValue = maxValue
    }
}

public struct ChatCalendarDay: Sendable, Equatable, Hashable {
    public var date: String
    public var value: Double

    public init(date: String, value: Double) {
        self.date = date
        self.value = value
    }
}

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
        ChatChartError.parseRust({ try parseRbChart(source: code) }, map: { chart in
            ChatChartSpec(
                type: chartType(chart.chartType),
                title: chart.title,
                subtitle: chart.subtitle,
                x: ChatChartAxis(label: chart.x.label, unit: chart.x.unit),
                y: ChatChartAxis(label: chart.y.label, unit: chart.y.unit),
                categories: chart.categories,
                series: chart.series.map {
                    ChatChartSeries(
                        name: $0.name,
                        values: $0.values,
                        points: $0.points.map { ChatChartPoint(x: $0.x, y: $0.y) }
                    )
                },
                histogramBins: chart.histogramBins.map {
                    ChatHistogramBin(lower: $0.lower, upper: $0.upper, count: Int($0.count), label: $0.label)
                },
                heatmap: chart.heatmap.map {
                    ChatHeatmapData(
                        xLabels: $0.xLabels,
                        yLabels: $0.yLabels,
                        matrix: $0.matrix,
                        minValue: $0.minValue,
                        maxValue: $0.maxValue
                    )
                },
                calendarDays: chart.calendarDays.map {
                    ChatCalendarDay(date: $0.date, value: $0.value)
                },
                radarMax: chart.radarMax,
                sparklineValues: chart.sparklineValues,
                sparklineDelta: chart.sparklineDelta,
                sparklineTone: chart.sparklineTone,
                waterfallItems: chart.waterfallItems.map {
                    ChatWaterfallItem(
                        id: Int($0.id),
                        label: $0.label,
                        value: $0.value,
                        kind: waterfallKind($0.kind),
                        startY: $0.startY,
                        endY: $0.endY
                    )
                },
                sankey: chart.sankey.map {
                    ChatSankeyData(
                        nodes: $0.nodes.map { ChatSankeyNode(id: $0.id, label: $0.label, group: $0.group) },
                        links: $0.links.map { ChatSankeyLink(from: $0.from, to: $0.to, value: $0.value) }
                    )
                }
            )
        })
    }

    private static func chartType(_ kind: RbChartType) -> ChatChartType {
        switch kind {
        case .bar: return .bar
        case .stackedBar: return .stackedBar
        case .line: return .line
        case .area: return .area
        case .stackedArea: return .stackedArea
        case .scatter: return .scatter
        case .histogram: return .histogram
        case .heatmap: return .heatmap
        case .calendarHeatmap: return .calendarHeatmap
        case .radar: return .radar
        case .sparkline: return .sparkline
        case .waterfall: return .waterfall
        case .sankey: return .sankey
        }
    }

    private static func waterfallKind(_ kind: RbChartWaterfallKind) -> ChatWaterfallItem.Kind {
        switch kind {
        case .start: return .start
        case .delta: return .delta
        case .total: return .total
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
        ChatChartError.parseRust({ try parseRbStats(source: code) }, map: { stats in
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
        })
    }
}
