import Foundation
import VesperClient

/// Pure domain logic for Reports (Costs & Highlights): date range presets, micros currency
/// formatting, daily/agent/model stacked series folding (top N + Other), and routing highlights
/// aggregation. Backed by Rust core (`shell/workspace/reports.rs`).
public enum ReportsLogic {
    public static let maxRangeDays = 366
    public static let otherKey = "Other"

    public enum Tab: String, Sendable, CaseIterable, Equatable {
        case costs
        case highlights

        public var label: String {
            switch self {
            case .costs: "Costs"
            case .highlights: "Highlights"
            }
        }
    }

    public enum RangePreset: String, Sendable, CaseIterable, Equatable {
        case days7 = "7"
        case days30 = "30"
        case days90 = "90"
        case custom

        public var label: String {
            switch self {
            case .days7: "7 days"
            case .days30: "30 days"
            case .days90: "90 days"
            case .custom: "Custom"
            }
        }

        public var dayCount: Int? {
            switch self {
            case .days7: 7
            case .days30: 30
            case .days90: 90
            case .custom: nil
            }
        }
    }

    public enum GroupBy: String, Sendable, CaseIterable, Equatable {
        case agents
        case models

        public var label: String {
            switch self {
            case .agents: "By persona"
            case .models: "By model"
            }
        }
    }

    public enum EffortSelection: String, Sendable, CaseIterable, Equatable {
        case all
        case auto

        public var label: String {
            switch self {
            case .all: "All effort choices"
            case .auto: "Auto only"
            }
        }
    }

    // MARK: - Date Ranges (UTC)

    public static func utcDay(_ date: Date) -> String {
        shWsReportsUtcDay(epoch: date.timeIntervalSince1970)
    }

    public static func parseUTCDay(_ ymd: String) -> Date? {
        shWsReportsParseUtcDayEpoch(ymd: ymd).map { Date(timeIntervalSince1970: $0) }
    }

    /// The last `days` UTC days, ending today.
    public static func presetRange(days: Int, now: Date = Date()) -> (from: String, to: String) {
        let r = shWsReportsPresetRange(days: Int64(days), nowEpoch: now.timeIntervalSince1970)
        return (r.from, r.to)
    }

    public static func rangeError(from: String, to: String) -> String? {
        shWsReportsRangeError(from: from, to: to)
    }

    public static func formatUTCShortDay(_ ymd: String) -> String {
        shWsReportsFormatUtcShortDay(ymd: ymd)
    }

    public static func formatUTCWeekday(_ ymd: String) -> String {
        shWsReportsFormatUtcWeekday(ymd: ymd)
    }

    public static func formatUTCYearDay(_ ymd: String) -> String {
        shWsReportsFormatUtcYearDay(ymd: ymd)
    }

    // MARK: - Currency & Number Formatting

    /// `412_370_000` -> `"$412.37"`; spend under a cent keeps three decimals so it never reads `$0.00`.
    public static func usd(micros: Int) -> String {
        shWsReportsUsd(micros: Int64(micros))
    }

    public static func spendLabel(micros: Int, unpricedRuns: Int) -> String {
        shWsReportsSpendLabel(micros: Int64(micros), unpricedRuns: Int64(unpricedRuns))
    }

    public static func share(part: Int, total: Int) -> String {
        shWsReportsShare(part: Int64(part), total: Int64(total))
    }

    public static func costPerPoint(micros: Int, points: Int?) -> String? {
        shWsReportsCostPerPoint(micros: Int64(micros), points: points.map(Int64.init))
    }

    public static func compactCount(_ value: Int) -> String {
        shWsReportsCompactCount(value: Int64(value))
    }

    /// `"harness/model"` -> `"model"` when grouping by models.
    public static func seriesLabel(key: String, by: GroupBy, agentNames: [String: String] = [:]) -> String {
        shWsReportsSeriesLabel(key: key, by: by.rawValue, agentNames: agentNames)
    }

    // MARK: - Stacked Series Folding (Top N + Other)

    public struct StackedSegment: Sendable, Equatable, Identifiable {
        public var id: String { key }
        public var key: String
        public var costMicros: Int

        public init(key: String, costMicros: Int) {
            self.key = key; self.costMicros = costMicros
        }
    }

    public struct StackedBar: Sendable, Equatable, Identifiable {
        public var id: String { date }
        public var date: String
        public var runs: Int
        public var totalMicros: Int
        public var segments: [StackedSegment]

        public init(date: String, runs: Int, totalMicros: Int, segments: [StackedSegment]) {
            self.date = date; self.runs = runs; self.totalMicros = totalMicros; self.segments = segments
        }
    }

    public struct StackedSeriesResult: Sendable, Equatable {
        public var keys: [String]
        public var bars: [StackedBar]
        public var totals: [StackedSegment]

        public init(keys: [String], bars: [StackedBar], totals: [StackedSegment]) {
            self.keys = keys; self.bars = bars; self.totals = totals
        }
    }

    public struct DailyChartPoint: Sendable, Equatable, Identifiable {
        public var id: String { "\(date)::\(seriesKey)" }
        public var date: String
        public var seriesKey: String
        public var seriesLabel: String
        public var dollars: Double
        public var costMicros: Int

        public init(date: String, seriesKey: String, seriesLabel: String, costMicros: Int) {
            self.date = date
            self.seriesKey = seriesKey
            self.seriesLabel = seriesLabel
            self.costMicros = costMicros
            self.dollars = Double(costMicros) / 1_000_000.0
        }
    }

    /// Top `top` most expensive keys over the range, folding the rest into `Other`.
    public static func stackSeries(
        days: [API.CostDay],
        by: GroupBy,
        top: Int = 6
    ) -> StackedSeriesResult {
        let dayInputs = days.map { day in
            let parts = (by == .agents ? day.agents : day.models).map {
                ShWsReportsCostPart(key: $0.key, costMicros: Int64($0.costMicros))
            }
            return ShWsReportsCostDayInput(date: day.date, runs: Int64(day.runs), costMicros: Int64(day.costMicros), parts: parts)
        }
        let res = shWsReportsStackSeries(days: dayInputs, top: Int64(top))
        return StackedSeriesResult(
            keys: res.keys,
            bars: res.bars.map { b in
                StackedBar(
                    date: b.date,
                    runs: Int(b.runs),
                    totalMicros: Int(b.totalMicros),
                    segments: b.segments.map { StackedSegment(key: $0.key, costMicros: Int($0.costMicros)) }
                )
            },
            totals: res.totals.map { StackedSegment(key: $0.key, costMicros: Int($0.costMicros)) }
        )
    }

    public static func chartPoints(
        from stacked: StackedSeriesResult,
        by: GroupBy,
        agentNames: [String: String] = [:]
    ) -> [DailyChartPoint] {
        var out: [DailyChartPoint] = []
        for bar in stacked.bars {
            for seg in bar.segments where seg.costMicros > 0 {
                out.append(DailyChartPoint(
                    date: bar.date,
                    seriesKey: seg.key,
                    seriesLabel: seriesLabel(key: seg.key, by: by, agentNames: agentNames),
                    costMicros: seg.costMicros
                ))
            }
        }
        return out
    }

    /// Round axis maximum (1, 2, 2.5 or 5 × 10ⁿ dollars) at or above `maxMicros`.
    public static func axisMax(maxMicros: Int) -> Int {
        Int(shWsReportsAxisMax(maxMicros: Int64(maxMicros)))
    }

    // MARK: - Highlights Grouping

    public struct HighlightRow: Sendable, Equatable, Identifiable {
        public var id: String { key }
        public var key: String
        public var label: String
        public var turns: Int
        public var automatic: Int

        public init(key: String, label: String, turns: Int, automatic: Int) {
            self.key = key; self.label = label; self.turns = turns; self.automatic = automatic
        }

        fileprivate init(_ raw: ShWsReportsHighlightRow) {
            self.key = raw.key
            self.label = raw.label
            self.turns = Int(raw.turns)
            self.automatic = Int(raw.automatic)
        }
    }

    public struct HighlightsSummary: Sendable, Equatable {
        public var turns: Int
        public var automatic: Int
        public var chosen: Int
        public var unknown: Int
        public var raised: Int
        public var adjusted: Int
        public var timed: Int
        public var averageMs: Double?
        public var personas: [HighlightRow]
        public var models: [HighlightRow]
        public var efforts: [HighlightRow]
        public var levels: [HighlightRow]
        public var reasons: [HighlightRow]

        public init(
            turns: Int = 0, automatic: Int = 0, chosen: Int = 0, unknown: Int = 0,
            raised: Int = 0, adjusted: Int = 0, timed: Int = 0, averageMs: Double? = nil,
            personas: [HighlightRow] = [], models: [HighlightRow] = [], efforts: [HighlightRow] = [],
            levels: [HighlightRow] = [], reasons: [HighlightRow] = []
        ) {
            self.turns = turns; self.automatic = automatic; self.chosen = chosen; self.unknown = unknown
            self.raised = raised; self.adjusted = adjusted; self.timed = timed; self.averageMs = averageMs
            self.personas = personas; self.models = models; self.efforts = efforts
            self.levels = levels; self.reasons = reasons
        }
    }

    public static func effortName(_ raw: String) -> String {
        shWsReportsEffortName(raw: raw)
    }

    public static func reasonName(_ raw: String) -> String {
        shWsReportsReasonName(raw: raw)
    }

    public static func filterBuckets(
        _ buckets: [API.HighlightsBucket],
        personaId: String,
        selection: EffortSelection
    ) -> [API.HighlightsBucket] {
        buckets.filter { b in
            let personaOK = personaId == "all" || personaId.isEmpty || b.personaId == personaId
            let selectionOK = selection == .all || !b.effortLevel.isEmpty
            return personaOK && selectionOK
        }
    }

    public static func routingHighlights(_ buckets: [API.HighlightsBucket]) -> HighlightsSummary {
        let inputs = buckets.map { b in
            ShWsReportsHighlightsBucketInput(
                personaId: b.personaId,
                persona: b.persona,
                harness: b.harness,
                model: b.model,
                effort: b.effort,
                effortLevel: b.effortLevel,
                reasons: b.reasons,
                turns: Int64(b.turns),
                timedTurns: Int64(b.timedTurns),
                durationMs: Int64(b.durationMs)
            )
        }
        let s = shWsReportsRoutingHighlights(buckets: inputs)
        return HighlightsSummary(
            turns: Int(s.turns),
            automatic: Int(s.automatic),
            chosen: Int(s.chosen),
            unknown: Int(s.unknown),
            raised: Int(s.raised),
            adjusted: Int(s.adjusted),
            timed: Int(s.timed),
            averageMs: s.averageMs,
            personas: s.personas.map(HighlightRow.init),
            models: s.models.map(HighlightRow.init),
            efforts: s.efforts.map(HighlightRow.init),
            levels: s.levels.map(HighlightRow.init),
            reasons: s.reasons.map(HighlightRow.init)
        )
    }

    // MARK: - Sidebar NavModel

    public static let navId = "reports"
    public static let tabPickerId = "reports-tab"
    public static let rangeFilterId = "reports-range"
    public static let groupFilterId = "reports-group"

    public static func navModel(
        tab: Tab,
        preset: RangePreset,
        groupBy: GroupBy
    ) -> NavModel {
        var filters: [NavFilterMenu] = [
            NavFilterMenu(
                id: rangeFilterId,
                label: "Range",
                icon: "clock",
                options: RangePreset.allCases.map {
                    NavFilterOption(value: $0.rawValue, label: $0.label, checked: preset == $0)
                }
            ),
        ]
        if tab == .costs {
            filters.append(NavFilterMenu(
                id: groupFilterId,
                label: "Group",
                icon: "sliders",
                options: GroupBy.allCases.map {
                    NavFilterOption(value: $0.rawValue, label: $0.label, checked: groupBy == $0)
                }
            ))
        }

        return NavModel(
            id: navId,
            title: "Reports",
            picker: NavPicker(
                id: tabPickerId,
                value: tab.rawValue,
                options: Tab.allCases.map { NavPickerOption(value: $0.rawValue, label: $0.label) }
            ),
            filters: filters,
            sections: [],
            selectedId: nil
        )
    }

    public enum NavActionResult: Sendable, Equatable {
        case selectTab(Tab)
        case selectRange(RangePreset)
        case selectGroup(GroupBy)
    }

    public static func navAction(for command: NativeCommand) -> NavActionResult? {
        let raw: ShWsReportsNavAction?
        switch command {
        case .navPicker(let nId, let pickerId, let value):
            raw = shWsReportsNavAction(commandKind: "navPicker", navigatorId: nId, controlId: pickerId, value: value)
        case .navFilter(let nId, let filterId, let value, _):
            raw = shWsReportsNavAction(commandKind: "navFilter", navigatorId: nId, controlId: filterId, value: value)
        default:
            return nil
        }
        switch raw {
        case .selectTab(let t): return Tab(rawValue: t).map(NavActionResult.selectTab)
        case .selectRange(let r): return RangePreset(rawValue: r).map(NavActionResult.selectRange)
        case .selectGroup(let g): return GroupBy(rawValue: g).map(NavActionResult.selectGroup)
        case nil: return nil
        }
    }
}
