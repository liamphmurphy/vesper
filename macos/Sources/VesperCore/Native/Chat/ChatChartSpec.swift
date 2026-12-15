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


public typealias ChatHeatmapData = RbChartHeatmapData
public typealias ChatCalendarDay = RbChartCalendarDay

public typealias ChatChartSpec = RbChartSpec

extension RbChartSpec {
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
        ChatChartError.parseRust({ try parseRbChart(source: code) }, map: { $0 })
    }
}

// MARK: - Stat Tiles / KPI Row (`stats` fence, LAZYAGENTS-321)


extension ChatStatsSpec {
    public static func isStatsFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "stats"
    }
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
