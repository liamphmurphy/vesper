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

    public static func courseBuilding(_ state: API.CourseState) -> Bool {
        klLearnCourseBuilding(state: state.rawValue)
    }

    public static func stateLabel(_ state: API.CourseState) -> String {
        klLearnStateLabel(state: state.rawValue)
    }

    // MARK: Outline editing & lesson selection

    /// Runs still to go once the outline is approved: research, write and review per unit with something to teach.
    public static func estimatedRuns(_ units: [API.CourseOutlineUnit]) -> Int {
        estimatedRuns(knownFlagsByUnit: units.map { $0.lessons.map { $0.known == true } })
    }

    public static func estimatedRuns(knownFlagsByUnit units: [[Bool]]) -> Int {
        Int(klLearnEstimatedRuns(knownFlagsByUnit: units))
    }

    // MARK: Approval limits

    public static let sourceRange = 5...200

    // MARK: Markdown, citation, wizard & tutor helpers

    public struct ModelSelection: Sendable, Equatable, Hashable {
        public var harness: String
        public var model: String

        public init(harness: String, model: String) {
            self.harness = harness
            self.model = model
        }
    }

    public static func modelDisplayLabel(groups: [API.ChatHarnessModels], selection: ModelSelection) -> (harness: String, model: String) {
        let group = groups.first { $0.harness.rawValue == selection.harness }
        let harnessLabel = group?.label ?? selection.harness
        let modelLabel = group?.models.first(where: { $0.id == selection.model })?.label ?? selection.model
        return (harnessLabel, modelLabel)
    }

    // MARK: Charts

    public typealias ChartSeries = KlLearnChartSeries
}
