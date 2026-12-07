import Foundation
import VesperClient

/// Guided Learning domain logic: build states, outline ordering, lesson picking,
/// time budget helpers, citation/markdown helpers, and lesson chart parsing.
/// Core logic delegated to Rust (`domains::knowledge::panels::learn`).
public enum LearnLogic {
    // MARK: Build state & stepper

    public enum BuildState: String, Sendable, CaseIterable, Equatable, Hashable {
        case scoping
        case outlineReady = "outline_ready"
        case researching
        case authoring
        case verifying
        case ready
        case stopped
        case failed

        public init?(courseState: API.CourseState) {
            self.init(rawValue: courseState.rawValue)
        }
    }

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

    private struct StateReq: Encodable { let state: String }
    private struct IdxRes: Decodable { let index: Int }
    private struct BoolRes: Decodable { let result: Bool }
    private struct LabelRes: Decodable { let label: String }
    private struct ToneRes: Decodable { let tone: String }
    private struct MoveReq: Encodable { let units: [OutlineUnitOrder]; let key: String; let dir: Int }
    private struct EstRunsReq: Encodable { let knownFlagsByUnit: [[Bool]] }
    private struct RunsRes: Decodable { let runs: Int }
    private struct LessonNumsReq: Encodable { let unitLessonKeys: [[String]] }
    private struct PickItemDTO: Encodable { let key: String; let status: String; let progress: String; let hasChecks: Bool }
    private struct PickReq: Encodable { let lessons: [PickItemDTO]; let requested: String? }
    private struct KeyRes: Decodable { let key: String? }
    private struct MinReq: Encodable { let minutes: Int }
    private struct PartsRes: Decodable { let parts: Int }
    private struct DetailRes: Decodable { let detail: String }
    private struct SpendReq: Encodable { let spendText: String }
    private struct OptDoubleRes: Decodable { let value: Double? }
    private struct ApproveReq: Encodable { let sources: Int; let minutes: Int; let spendText: String }
    private struct CitReq: Encodable { let numbers: [Int]? }
    private struct MdRes: Decodable { let markdown: String }
    private struct FenceReq: Encodable { let code: String; let lang: String? }
    private struct TextReq: Encodable { let text: String }
    private struct TextRes: Decodable { let text: String }
    private struct TitleRes: Decodable { let title: String? }
    private struct TutorBlockDTO: Decodable { let kind: String; let text: String?; let json: String? }
    private struct ChartPointDTO: Decodable { let x: Double; let y: Double }
    private struct ChartSeriesDTO: Decodable { let name: String; let values: [Double?]; let points: [ChartPointDTO] }
    private struct ChartSpecDTO: Decodable {
        let type: String; let title: String?; let subtitle: String?
        let xLabel: String?; let yLabel: String?; let yUnit: String?
        let categories: [String]; let series: [ChartSeriesDTO]
    }
    private struct ChartParseDTO: Decodable { let kind: String; let spec: ChartSpecDTO?; let message: String? }
    private struct ValUnitReq: Encodable { let value: Double; let unit: String? }
    private struct WithUnitReq: Encodable { let value: String; let unit: String? }

    public static func buildStepIndex(_ state: String) -> Int {
        let json = knPanelsCall(op: "learn.build_step_index", inputJson: RustBridge.encode(StateReq(state: state)))
        return RustBridge.decode(IdxRes.self, from: json)?.index ?? -1
    }

    public static func buildStepIndex(_ state: API.CourseState) -> Int {
        buildStepIndex(state.rawValue)
    }

    /// Vesper is working: nothing the person does will move it on.
    public static func courseBuilding(_ state: String) -> Bool {
        let json = knPanelsCall(op: "learn.course_building", inputJson: RustBridge.encode(StateReq(state: state)))
        return RustBridge.decode(BoolRes.self, from: json)?.result ?? false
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
        let json = knPanelsCall(op: "learn.state_label", inputJson: RustBridge.encode(StateReq(state: state.rawValue)))
        return RustBridge.decode(LabelRes.self, from: json)?.label ?? state.rawValue
    }

    public static func statePillTone(_ state: API.CourseState) -> String {
        let json = knPanelsCall(op: "learn.state_pill_tone", inputJson: RustBridge.encode(StateReq(state: state.rawValue)))
        return RustBridge.decode(ToneRes.self, from: json)?.tone ?? "neutral"
    }

    // MARK: Outline editing & lesson selection

    public struct OutlineUnitOrder: Sendable, Equatable, Hashable, Codable {
        public var title: String
        public var lessons: [String]

        public init(title: String, lessons: [String]) {
            self.title = title
            self.lessons = lessons
        }
    }

    /// Moves a lesson one place through the module's order. At the edge of a unit
    /// it crosses into the neighbouring one. Returns the same array if it can't move.
    public static func moveLesson(_ units: [OutlineUnitOrder], key: String, dir: Int) -> [OutlineUnitOrder] {
        let json = knPanelsCall(
            op: "learn.move_lesson",
            inputJson: RustBridge.encode(MoveReq(units: units, key: key, dir: dir))
        )
        return RustBridge.decode([OutlineUnitOrder].self, from: json, fallback: units)
    }

    /// Runs still to go once the outline is approved: research, write and review per unit with something to teach.
    public static func estimatedRuns(_ units: [API.CourseOutlineUnit]) -> Int {
        estimatedRuns(knownFlagsByUnit: units.map { $0.lessons.map { $0.known == true } })
    }

    public static func estimatedRuns(knownFlagsByUnit units: [[Bool]]) -> Int {
        let json = knPanelsCall(
            op: "learn.estimated_runs",
            inputJson: RustBridge.encode(EstRunsReq(knownFlagsByUnit: units))
        )
        return RustBridge.decode(RunsRes.self, from: json)?.runs ?? 0
    }

    /// 1-based `"unit.lesson"` numbering across every unit in an outline.
    public static func lessonNumbers(in outline: API.CourseOutline) -> [String: String] {
        let keys = outline.units.map { $0.lessons.map(\.key) }
        let json = knPanelsCall(
            op: "learn.lesson_numbers",
            inputJson: RustBridge.encode(LessonNumsReq(unitLessonKeys: keys))
        )
        return RustBridge.decode([String: String].self, from: json, fallback: [:])
    }

    /// The lesson to open: the one asked for, else the first with work left, else the first.
    public static func pickLesson(_ lessons: [API.CourseLesson], requested: String?) -> API.CourseLesson? {
        let req = PickReq(
            lessons: lessons.map {
                PickItemDTO(key: $0.key, status: $0.status.rawValue, progress: $0.progress.rawValue, hasChecks: !$0.checks.isEmpty)
            },
            requested: requested
        )
        let json = knPanelsCall(op: "learn.pick_lesson", inputJson: RustBridge.encode(req))
        guard let key = RustBridge.decode(KeyRes.self, from: json)?.key else { return nil }
        return lessons.first { $0.key == key }
    }

    // MARK: Time budget & guide options

    /// Above this a module is built in parts (the server's learningPartMinutes).
    public static let partMinutes = 480

    /// The time slider's stops: half hours up to 3h, then whole hours to 20h.
    public static let timeSteps: [Int] = [30, 60, 90, 120, 150, 180] + (0..<17).map { 240 + $0 * 60 }

    public static func timeLabel(_ minutes: Int) -> String {
        let json = knPanelsCall(op: "learn.time_label", inputJson: RustBridge.encode(MinReq(minutes: minutes)))
        return RustBridge.decode(LabelRes.self, from: json)?.label ?? "\(minutes) min"
    }

    /// About how many parts a module of this length is planned as (the server's guidance).
    public static func partsEstimate(_ minutes: Int) -> Int {
        let json = knPanelsCall(op: "learn.parts_estimate", inputJson: RustBridge.encode(MinReq(minutes: minutes)))
        return RustBridge.decode(PartsRes.self, from: json)?.parts ?? 1
    }

    public static func timeDetail(_ minutes: Int) -> String {
        let json = knPanelsCall(op: "learn.time_detail", inputJson: RustBridge.encode(MinReq(minutes: minutes)))
        return RustBridge.decode(DetailRes.self, from: json)?.detail ?? ""
    }

    /// Matches `Math.round(minutes / 6) / 10` + `"h"`.
    public static func hoursTenthsLabel(_ minutes: Int) -> String {
        let json = knPanelsCall(op: "learn.hours_tenths_label", inputJson: RustBridge.encode(MinReq(minutes: minutes)))
        return RustBridge.decode(LabelRes.self, from: json)?.label ?? "0h"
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
        let json = knPanelsCall(op: "learn.parsed_spend_limit", inputJson: RustBridge.encode(SpendReq(spendText: spendText)))
        return RustBridge.decode(OptDoubleRes.self, from: json)?.value
    }

    public static func approveLimitsValid(sources: Int, minutes: Int, spendText: String) -> Bool {
        let json = knPanelsCall(
            op: "learn.approve_limits_valid",
            inputJson: RustBridge.encode(ApproveReq(sources: sources, minutes: minutes, spendText: spendText))
        )
        return RustBridge.decode(BoolRes.self, from: json)?.result ?? false
    }

    // MARK: Markdown, citation, wizard & tutor helpers

    /// Markdown links, so a citation sits at the end of its paragraph.
    public static func citationsMarkdown(_ numbers: [Int]?) -> String {
        let json = knPanelsCall(op: "learn.citations_markdown", inputJson: RustBridge.encode(CitReq(numbers: numbers)))
        return RustBridge.decode(MdRes.self, from: json)?.markdown ?? ""
    }

    /// Wraps `code` in a Markdown fenced code block safe for `MarkdownView`.
    public static func codeFenceMarkdown(code: String, lang: String? = nil) -> String {
        let json = knPanelsCall(op: "learn.code_fence_markdown", inputJson: RustBridge.encode(FenceReq(code: code, lang: lang)))
        return RustBridge.decode(MdRes.self, from: json)?.markdown ?? ""
    }

    /// What an SVG's `<title>` says, for its alt text.
    public static func svgTitle(_ source: String) -> String? {
        let json = knPanelsCall(op: "learn.svg_title", inputJson: RustBridge.encode(TextReq(text: source)))
        return RustBridge.decode(TitleRes.self, from: json)?.title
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

    public enum TutorContentBlock: Sendable, Equatable {
        case markdown(String)
        case chart(String)
    }

    /// Splits top-level ```` ```chart ```` fenced blocks out of tutor markdown so native Swift Charts
    /// can render them inline alongside `MarkdownView`.
    public static func splitTutorMarkdown(_ markdown: String) -> [TutorContentBlock] {
        let json = knPanelsCall(op: "learn.split_tutor_markdown", inputJson: RustBridge.encode(TextReq(text: markdown)))
        return RustBridge.decode([TutorBlockDTO].self, from: json, fallback: []).compactMap { b in
            switch b.kind {
            case "markdown": return .markdown(b.text ?? "")
            case "chart": return .chart(b.json ?? "")
            default: return nil
            }
        }
    }

    // MARK: Charts

    public enum ChartType: String, Sendable, Equatable {
        case bar
        case line
        case scatter
    }

    public struct ChartPoint: Sendable, Equatable {
        public var x: Double
        public var y: Double

        public init(x: Double, y: Double) {
            self.x = x
            self.y = y
        }
    }

    public struct ChartSeries: Sendable, Equatable {
        public var name: String
        public var values: [Double?]
        public var points: [ChartPoint]

        public init(name: String, values: [Double?] = [], points: [ChartPoint] = []) {
            self.name = name
            self.values = values
            self.points = points
        }
    }

    public struct ChartSpec: Sendable, Equatable {
        public var type: ChartType
        public var title: String?
        public var subtitle: String?
        public var xLabel: String?
        public var yLabel: String?
        public var yUnit: String?
        public var categories: [String]
        public var series: [ChartSeries]

        public init(
            type: ChartType,
            title: String? = nil,
            subtitle: String? = nil,
            xLabel: String? = nil,
            yLabel: String? = nil,
            yUnit: String? = nil,
            categories: [String] = [],
            series: [ChartSeries]
        ) {
            self.type = type
            self.title = title
            self.subtitle = subtitle
            self.xLabel = xLabel
            self.yLabel = yLabel
            self.yUnit = yUnit
            self.categories = categories
            self.series = series
        }
    }

    public enum ChartParseResult: Sendable, Equatable {
        case spec(ChartSpec)
        case error(String)
    }

    public static let chartMaxSeries = 8
    public static let chartMaxScatterSeries = 3
    public static let chartMaxCategories = 60
    public static let chartMaxPoints = 500

    public static func parseChart(_ code: String) -> ChartParseResult {
        let json = knPanelsCall(op: "learn.parse_chart", inputJson: RustBridge.encode(TextReq(text: code)))
        guard let dto = RustBridge.decode(ChartParseDTO.self, from: json) else {
            return .error("This chart isn't valid JSON.")
        }
        if dto.kind == "spec", let s = dto.spec, let chartType = ChartType(rawValue: s.type) {
            return .spec(ChartSpec(
                type: chartType,
                title: s.title,
                subtitle: s.subtitle,
                xLabel: s.xLabel,
                yLabel: s.yLabel,
                yUnit: s.yUnit,
                categories: s.categories,
                series: s.series.map { ser in
                    ChartSeries(
                        name: ser.name,
                        values: ser.values,
                        points: ser.points.map { ChartPoint(x: $0.x, y: $0.y) }
                    )
                }
            ))
        }
        return .error(dto.message ?? "This chart isn't valid JSON.")
    }

    /// Compact from 1,000 up: 1K, 2.5M.
    public static func compactNumber(_ value: Double) -> String {
        let json = knPanelsCall(op: "learn.compact_number", inputJson: RustBridge.encode(ValUnitReq(value: value, unit: nil)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? String(value)
    }

    /// A currency symbol leads the number; any other unit follows it.
    public static func withUnit(_ value: String, unit: String?) -> String {
        let json = knPanelsCall(op: "learn.with_unit", inputJson: RustBridge.encode(WithUnitReq(value: value, unit: unit)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? value
    }

    public static func formatChartValue(_ value: Double, unit: String?) -> String {
        let json = knPanelsCall(op: "learn.format_chart_value", inputJson: RustBridge.encode(ValUnitReq(value: value, unit: unit)))
        return RustBridge.decode(TextRes.self, from: json)?.text ?? String(value)
    }
}
