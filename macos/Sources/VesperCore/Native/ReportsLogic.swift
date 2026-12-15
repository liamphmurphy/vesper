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

    public typealias StackedSeriesResult = ShWsReportsStackedSeriesResult
    public typealias DailyChartPoint = ShWsReportsChartPoint

    /// Top `top` most expensive keys over the range, folding the rest into `Other`.
    public static func stackSeries(
        days: [API.CostDay],
        by: GroupBy,
        top: Int = 6
    ) -> StackedSeriesResult {
        shWsReportsStackSeries(days: days, by: by.rawValue, top: Int64(top))
    }

    public static func chartPoints(
        from stacked: StackedSeriesResult,
        by: GroupBy,
        agentNames: [String: String] = [:]
    ) -> [DailyChartPoint] {
        shWsReportsChartPoints(stacked: stacked, by: by.rawValue, agentNames: agentNames)
    }

    /// Round axis maximum (1, 2, 2.5 or 5 × 10ⁿ dollars) at or above `maxMicros`.
    public static func axisMax(maxMicros: Int) -> Int {
        Int(shWsReportsAxisMax(maxMicros: Int64(maxMicros)))
    }

    // MARK: - Highlights Grouping

    public typealias HighlightRow = ShWsReportsHighlightRow
    public typealias HighlightsSummary = ShWsReportsHighlightsSummary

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
        shWsReportsRoutingHighlights(buckets: buckets)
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

extension ShWsReportsChartPoint: Identifiable {
    public var id: String { "\(date)::\(seriesKey)" }
}

extension ShWsReportsHighlightRow: Identifiable {
    public var id: String { key }
}
