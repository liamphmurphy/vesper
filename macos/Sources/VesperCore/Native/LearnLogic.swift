import Foundation
import VesperClient

/// Guided Learning domain logic: build states, outline ordering, lesson picking,
/// time budget helpers, citation/markdown helpers, and lesson chart parsing.
/// Core logic delegated to Rust (`domains::knowledge::panels::learn`).
public enum LearnLogic {
    // MARK: Build state & stepper

    public typealias BuildState = KlLearnBuildState

    public struct BuildStep: Sendable, Equatable, Hashable {
        public var label: String
        public var state: BuildState

        public init(label: String, state: BuildState) {
            self.label = label
            self.state = state
        }
    }

    public static let buildSteps: [BuildStep] = [
        BuildStep(label: "Scoping", state: .scoping),
        BuildStep(label: "Outline", state: .outlineReady),
        BuildStep(label: "Research", state: .researching),
        BuildStep(label: "Authoring", state: .authoring),
        BuildStep(label: "Review", state: .verifying),
        BuildStep(label: "Ready", state: .ready),
    ]

    public static func buildStepIndex(_ state: String) -> Int {
        Int(klLearnBuildStepIndex(state: state))
    }

    public static func buildStepIndex(_ state: API.CourseState) -> Int {
        buildStepIndex(state.rawValue)
    }

    /// Vesper is working: nothing the person does will move it on.
    public static func courseBuilding(_ state: String) -> Bool {
        klLearnCourseBuilding(state: state)
    }

    public static func courseBuilding(_ state: API.CourseState) -> Bool {
        courseBuilding(state.rawValue)
    }

    public static let courseStateLabels: [BuildState: String] = [
        .scoping: "Drafting outline",
        .outlineReady: "Outline ready",
        .researching: "Researching",
        .authoring: "Writing",
        .verifying: "Reviewing",
        .ready: "Ready",
        .stopped: "Stopped",
        .failed: "Failed",
    ]

    public static func stateLabel(_ state: API.CourseState) -> String {
        klLearnStateLabel(state: state.rawValue)
    }

    public static func statePillTone(_ state: API.CourseState) -> String {
        klLearnStatePillTone(state: state.rawValue)
    }

    // MARK: Outline editing & lesson selection

    public typealias OutlineUnitOrder = KlLearnOutlineUnitOrder

    /// Moves a lesson one place through the module's order. At the edge of a unit
    /// it crosses into the neighbouring one. Returns the same array if it can't move.
    public static func moveLesson(_ units: [OutlineUnitOrder], key: String, dir: Int) -> [OutlineUnitOrder] {
        klLearnMoveLesson(units: units, key: key, dir: Int64(dir))
    }

    /// Runs still to go once the outline is approved: research, write and review per unit with something to teach.
    public static func estimatedRuns(_ units: [API.CourseOutlineUnit]) -> Int {
        estimatedRuns(knownFlagsByUnit: units.map { $0.lessons.map { $0.known == true } })
    }

    public static func estimatedRuns(knownFlagsByUnit units: [[Bool]]) -> Int {
        Int(klLearnEstimatedRuns(knownFlagsByUnit: units))
    }

    /// 1-based `"unit.lesson"` numbering across every unit in an outline.
    public static func lessonNumbers(in outline: API.CourseOutline) -> [String: String] {
        klLearnLessonNumbers(unitLessonKeys: outline.units.map { $0.lessons.map(\.key) })
    }

    /// The lesson to open: the one asked for, else the first with work left, else the first.
    public static func pickLesson(_ lessons: [API.CourseLesson], requested: String?) -> API.CourseLesson? {
        let items = lessons.map {
            KlLearnPickLessonItem(
                key: $0.key,
                status: $0.status.rawValue,
                progress: $0.progress.rawValue,
                hasChecks: !$0.checks.isEmpty
            )
        }
        guard let key = klLearnPickLesson(lessons: items, requested: requested) else { return nil }
        return lessons.first { $0.key == key }
    }

    // MARK: Time budget & guide options

    /// Above this a module is built in parts (the server's learningPartMinutes).
    public static let partMinutes = 480

    /// The time slider's stops: half hours up to 3h, then whole hours to 20h.
    public static let timeSteps: [Int] = [30, 60, 90, 120, 150, 180] + (0..<17).map { 240 + $0 * 60 }

    public static func timeLabel(_ minutes: Int) -> String {
        klLearnTimeLabel(minutes: Int64(minutes))
    }

    /// About how many parts a module of this length is planned as (the server's guidance).
    public static func partsEstimate(_ minutes: Int) -> Int {
        Int(klLearnPartsEstimate(minutes: Int64(minutes)))
    }

    public static func timeDetail(_ minutes: Int) -> String {
        klLearnTimeDetail(minutes: Int64(minutes))
    }

    /// Matches `Math.round(minutes / 6) / 10` + `"h"`.
    public static func hoursTenthsLabel(_ minutes: Int) -> String {
        klLearnHoursTenthsLabel(minutes: Int64(minutes))
    }

    public struct ConfidenceOption: Sendable, Equatable, Identifiable {
        public var value: Int
        public var label: String
        public var id: Int { value }

        public init(value: Int, label: String) {
            self.value = value
            self.label = label
        }
    }

    public static let confidenceOptions: [ConfidenceOption] = [
        ConfidenceOption(value: 1, label: "Guessing"),
        ConfidenceOption(value: 2, label: "Fairly"),
        ConfidenceOption(value: 3, label: "Certain"),
    ]

    public struct LevelOption: Sendable, Equatable, Identifiable {
        public var value: API.CourseCreate.Level
        public var label: String
        public var detail: String
        public var id: String { value.rawValue }

        public init(value: API.CourseCreate.Level, label: String, detail: String) {
            self.value = value
            self.label = label
            self.detail = detail
        }
    }

    public static let levelOptions: [LevelOption] = [
        LevelOption(value: .new, label: "New", detail: "I\u{2019}m starting from scratch."),
        LevelOption(value: .some, label: "Some background", detail: "I\u{2019}ve met the basics and want to go further."),
        LevelOption(value: .experienced, label: "Experienced", detail: "I know this area and want the depth."),
    ]

    public static let quickTutorPrompts = [
        "Explain this differently",
        "Give me an example",
        "Quiz me on this",
    ]

    // MARK: Approval limits

    public static let sourceRange = 5...200
    public static let minuteRange = 5...120

    public static func parsedSpendLimit(_ spendText: String) -> Double? {
        klLearnParsedSpendLimit(spendText: spendText)
    }

    public static func approveLimitsValid(sources: Int, minutes: Int, spendText: String) -> Bool {
        klLearnApproveLimitsValid(sources: Int64(sources), minutes: Int64(minutes), spendText: spendText)
    }

    // MARK: Markdown, citation, wizard & tutor helpers

    /// Markdown links, so a citation sits at the end of its paragraph.
    public static func citationsMarkdown(_ numbers: [Int]?) -> String {
        klLearnCitationsMarkdown(numbers: numbers?.map(Int64.init))
    }

    /// Wraps `code` in a Markdown fenced code block safe for `MarkdownView`.
    public static func codeFenceMarkdown(code: String, lang: String? = nil) -> String {
        klLearnCodeFenceMarkdown(code: code, lang: lang)
    }

    /// What an SVG's `<title>` says, for its alt text.
    public static func svgTitle(_ source: String) -> String? {
        klLearnSvgTitle(source: source)
    }

    public struct ModelSelection: Sendable, Equatable, Hashable {
        public var harness: String
        public var model: String

        public init(harness: String, model: String) {
            self.harness = harness
            self.model = model
        }
    }

    public static func defaultModelSelection(from groups: [API.ChatHarnessModels]) -> ModelSelection? {
        for group in groups {
            if let def = group.models.first(where: { $0.default }) {
                return ModelSelection(harness: group.harness.rawValue, model: def.id)
            }
        }
        return nil
    }

    public static func modelDisplayLabel(groups: [API.ChatHarnessModels], selection: ModelSelection) -> (harness: String, model: String) {
        let group = groups.first { $0.harness.rawValue == selection.harness }
        let harnessLabel = group?.label ?? selection.harness
        let modelLabel = group?.models.first(where: { $0.id == selection.model })?.label ?? selection.model
        return (harnessLabel, modelLabel)
    }

    public typealias TutorContentBlock = KlLearnTutorContentBlock

    /// Splits top-level ```` ```chart ```` fenced blocks out of tutor markdown so native Swift Charts
    /// can render them inline alongside `MarkdownView`.
    public static func splitTutorMarkdown(_ markdown: String) -> [TutorContentBlock] {
        klLearnSplitTutorMarkdown(markdown: markdown)
    }

    // MARK: Charts

    public typealias ChartType = KlLearnChartType
    public typealias ChartPoint = KlLearnChartPoint
    public typealias ChartSeries = KlLearnChartSeries
    public typealias ChartSpec = KlLearnChartSpec
    public typealias ChartParseResult = KlLearnChartParseResult

    public static let chartMaxSeries = 8
    public static let chartMaxScatterSeries = 3
    public static let chartMaxCategories = 60
    public static let chartMaxPoints = 500

    public static func parseChart(_ code: String) -> ChartParseResult {
        klLearnParseChart(code: code)
    }

    /// Compact from 1,000 up: 1K, 2.5M.
    public static func compactNumber(_ value: Double) -> String {
        klLearnCompactNumber(value: value)
    }

    /// A currency symbol leads the number; any other unit follows it.
    public static func withUnit(_ value: String, unit: String?) -> String {
        klLearnWithUnit(value: value, unit: unit)
    }

    public static func formatChartValue(_ value: Double, unit: String?) -> String {
        klLearnFormatChartValue(value: value, unit: unit)
    }
}

extension KlLearnBuildState: RawRepresentable, CaseIterable {
    public static let allCases: [KlLearnBuildState] = [
        .scoping, .outlineReady, .researching, .authoring, .verifying, .ready, .stopped, .failed,
    ]

    public var rawValue: String {
        switch self {
        case .scoping: "scoping"
        case .outlineReady: "outline_ready"
        case .researching: "researching"
        case .authoring: "authoring"
        case .verifying: "verifying"
        case .ready: "ready"
        case .stopped: "stopped"
        case .failed: "failed"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "scoping": self = .scoping
        case "outline_ready": self = .outlineReady
        case "researching": self = .researching
        case "authoring": self = .authoring
        case "verifying": self = .verifying
        case "ready": self = .ready
        case "stopped": self = .stopped
        case "failed": self = .failed
        default: return nil
        }
    }

    public init?(courseState: API.CourseState) {
        self.init(rawValue: courseState.rawValue)
    }
}

extension KlLearnOutlineUnitOrder: Codable {
    private enum CodingKeys: String, CodingKey { case title, lessons }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            title: try c.decode(String.self, forKey: .title),
            lessons: try c.decode([String].self, forKey: .lessons)
        )
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(title, forKey: .title)
        try c.encode(lessons, forKey: .lessons)
    }
}

extension KlLearnChartType: RawRepresentable {
    public var rawValue: String {
        switch self {
        case .bar: "bar"
        case .line: "line"
        case .scatter: "scatter"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "bar": self = .bar
        case "line": self = .line
        case "scatter": self = .scatter
        default: return nil
        }
    }
}

extension KlLearnChartSpec {
    public var type: KlLearnChartType {
        get { chartType }
        set { chartType = newValue }
    }

    public init(
        type: KlLearnChartType,
        title: String? = nil,
        subtitle: String? = nil,
        xLabel: String? = nil,
        yLabel: String? = nil,
        yUnit: String? = nil,
        categories: [String] = [],
        series: [KlLearnChartSeries]
    ) {
        self.init(
            chartType: type,
            title: title,
            subtitle: subtitle,
            xLabel: xLabel,
            yLabel: yLabel,
            yUnit: yUnit,
            categories: categories,
            series: series
        )
    }
}
