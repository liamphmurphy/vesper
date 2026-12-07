import Foundation
import VesperClient
#if canImport(ActivityKit) && os(iOS)
import ActivityKit
#endif

/// Static per-run attributes mirrored by Go's `push.LiveActivityAttributes`.
/// Timestamps are Unix epoch seconds so ActivityKit's default `JSONDecoder`
/// never mismatches Apple's 2001 reference date.
public struct AgentRunLiveActivityAttributesPayload: Codable, Hashable, Sendable {
    public var runID: String
    public var title: String
    public var harness: String
    public var agentName: String
    public var purpose: String
    public var chatID: String?
    public var startedAtEpoch: Int64

    public init(
        runID: String,
        title: String,
        harness: String,
        agentName: String,
        purpose: String,
        chatID: String? = nil,
        startedAtEpoch: Int64
    ) {
        self.runID = runID
        self.title = title
        self.harness = harness
        self.agentName = agentName
        self.purpose = purpose
        self.chatID = chatID
        self.startedAtEpoch = startedAtEpoch
    }

    public enum CodingKeys: String, CodingKey {
        case runID = "run_id"
        case title
        case harness
        case agentName = "agent_name"
        case purpose
        case chatID = "chat_id"
        case startedAtEpoch = "started_at"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        runID = try c.decode(String.self, forKey: .runID)
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? "Agent run"
        harness = try c.decodeIfPresent(String.self, forKey: .harness) ?? ""
        agentName = try c.decodeIfPresent(String.self, forKey: .agentName) ?? ""
        purpose = try c.decodeIfPresent(String.self, forKey: .purpose) ?? ""
        let rawChat = try c.decodeIfPresent(String.self, forKey: .chatID)?.trimmingCharacters(in: .whitespacesAndNewlines)
        chatID = (rawChat?.isEmpty == false) ? rawChat : nil
        startedAtEpoch = try c.decodeIfPresent(Int64.self, forKey: .startedAtEpoch) ?? Int64(Date().timeIntervalSince1970)
    }

    public var startedAt: Date {
        Date(timeIntervalSince1970: TimeInterval(startedAtEpoch))
    }

    public var deepLinkURL: URL {
        CompanionLiveActivityLogic.deepLinkURL(runID: runID, chatID: chatID)
    }
}

/// Dynamic run progress state mirrored by Go's `push.LiveActivityContentState` and
/// decoded directly by ActivityKit from APNs `content-state` JSON.
public struct AgentRunLiveActivityState: Codable, Hashable, Sendable {
    public var state: String
    public var statusLabel: String
    public var currentStep: String
    public var toolCalls: Int
    public var stepsDone: Int
    public var stepsTotal: Int
    public var needsAttention: Bool
    public var updatedAtEpoch: Int64

    public init(
        state: String,
        statusLabel: String,
        currentStep: String = "",
        toolCalls: Int = 0,
        stepsDone: Int = 0,
        stepsTotal: Int = 0,
        needsAttention: Bool = false,
        updatedAtEpoch: Int64 = 0
    ) {
        self.state = state
        self.statusLabel = statusLabel
        self.currentStep = currentStep
        self.toolCalls = toolCalls
        self.stepsDone = stepsDone
        self.stepsTotal = stepsTotal
        self.needsAttention = needsAttention
        self.updatedAtEpoch = updatedAtEpoch
    }

    public enum CodingKeys: String, CodingKey {
        case state
        case statusLabel = "status_label"
        case currentStep = "current_step"
        case toolCalls = "tool_calls"
        case stepsDone = "steps_done"
        case stepsTotal = "steps_total"
        case needsAttention = "needs_attention"
        case updatedAtEpoch = "updated_at"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        state = try c.decodeIfPresent(String.self, forKey: .state) ?? "running"
        statusLabel = try c.decodeIfPresent(String.self, forKey: .statusLabel) ?? "Working"
        currentStep = try c.decodeIfPresent(String.self, forKey: .currentStep) ?? ""
        toolCalls = try c.decodeIfPresent(Int.self, forKey: .toolCalls) ?? 0
        stepsDone = try c.decodeIfPresent(Int.self, forKey: .stepsDone) ?? 0
        stepsTotal = try c.decodeIfPresent(Int.self, forKey: .stepsTotal) ?? 0
        needsAttention = try c.decodeIfPresent(Bool.self, forKey: .needsAttention) ?? false
        updatedAtEpoch = try c.decodeIfPresent(Int64.self, forKey: .updatedAtEpoch) ?? 0
    }

    public var updatedAt: Date {
        Date(timeIntervalSince1970: TimeInterval(updatedAtEpoch))
    }

    public var isTerminal: Bool {
        ccCompLiveActivityIsTerminal(state: state)
    }

    public var progressFraction: Double? {
        ccCompLiveActivityProgressFraction(stepsDone: Int64(stepsDone), stepsTotal: Int64(stepsTotal))
    }
}

#if canImport(ActivityKit) && os(iOS)
/// Shared ActivityKit attributes used by both `VesperCompanion` and `VesperWidgets`.
/// Type name MUST match `push.LiveActivityAttributesType` ("AgentRunActivityAttributes")
/// for APNs push-to-start decoding.
public struct AgentRunActivityAttributes: ActivityAttributes, Hashable, Sendable {
    public typealias ContentState = AgentRunLiveActivityState

    public var runID: String
    public var title: String
    public var harness: String
    public var agentName: String
    public var purpose: String
    public var chatID: String?
    public var startedAtEpoch: Int64

    public init(
        runID: String,
        title: String,
        harness: String,
        agentName: String,
        purpose: String,
        chatID: String? = nil,
        startedAtEpoch: Int64
    ) {
        self.runID = runID
        self.title = title
        self.harness = harness
        self.agentName = agentName
        self.purpose = purpose
        self.chatID = chatID
        self.startedAtEpoch = startedAtEpoch
    }

    public init(payload: AgentRunLiveActivityAttributesPayload) {
        self.init(
            runID: payload.runID,
            title: payload.title,
            harness: payload.harness,
            agentName: payload.agentName,
            purpose: payload.purpose,
            chatID: payload.chatID,
            startedAtEpoch: payload.startedAtEpoch
        )
    }

    public enum CodingKeys: String, CodingKey {
        case runID = "run_id"
        case title
        case harness
        case agentName = "agent_name"
        case purpose
        case chatID = "chat_id"
        case startedAtEpoch = "started_at"
    }

    public init(from decoder: Decoder) throws {
        let payload = try AgentRunLiveActivityAttributesPayload(from: decoder)
        self.init(payload: payload)
    }

    public var startedAt: Date {
        Date(timeIntervalSince1970: TimeInterval(startedAtEpoch))
    }

    public var deepLinkURL: URL {
        CompanionLiveActivityLogic.deepLinkURL(runID: runID, chatID: chatID)
    }
}
#endif

/// Pure Live Activity token-sync, run-selection, deep-link, and formatting logic shared
/// between `VesperCompanion`, `VesperWidgets`, and unit tests.
public enum CompanionLiveActivityLogic {
    /// Chat turns without tool calls wait briefly before starting a Live Activity so quick
    /// conversational replies don't flicker Dynamic Island.
    public static let chatGracePeriodSeconds: TimeInterval = 4

    /// Maximum concurrent local Live Activities started by the foreground app.
    public static let maxConcurrentLocalActivities = 3

    /// Minimal snapshot of an existing ActivityKit Live Activity used for reconciliation planning.
    public struct ExistingActivitySnapshot: Hashable, Sendable {
        public var activityID: String
        public var runID: String
        public var isTerminal: Bool
        public var updatedAtEpoch: Int64

        public init(activityID: String, runID: String, isTerminal: Bool, updatedAtEpoch: Int64 = 0) {
            self.activityID = activityID
            self.runID = runID
            self.isTerminal = isTerminal
            self.updatedAtEpoch = updatedAtEpoch
        }
    }

    /// Reconciliation plan computed so finished and duplicate activities are ended BEFORE
    /// evaluating the concurrency cap for starting new local Live Activities.
    public struct ReconcilePlan: Equatable, Sendable {
        /// Non-terminal activities whose run is no longer in the live set.
        public var finishedActivitiesToEnd: [ExistingActivitySnapshot]
        /// Extra duplicate activities for a live run (all except the chosen primary).
        public var duplicateActivitiesToEnd: [ExistingActivitySnapshot]
        /// Primary existing activity ID per live run ID.
        public var primaryActivityIDByRunID: [String: String]
        /// Ordered candidate run IDs without an existing activity that fit within `maxConcurrent`
        /// after finished and duplicate activities are ended.
        public var runIDsToStart: [String]
        /// Non-terminal primary activities remaining active before starting `runIDsToStart`.
        public var remainingLiveCount: Int

        public init(
            finishedActivitiesToEnd: [ExistingActivitySnapshot],
            duplicateActivitiesToEnd: [ExistingActivitySnapshot],
            primaryActivityIDByRunID: [String: String],
            runIDsToStart: [String],
            remainingLiveCount: Int
        ) {
            self.finishedActivitiesToEnd = finishedActivitiesToEnd
            self.duplicateActivitiesToEnd = duplicateActivitiesToEnd
            self.primaryActivityIDByRunID = primaryActivityIDByRunID
            self.runIDsToStart = runIDsToStart
            self.remainingLiveCount = remainingLiveCount
        }
    }

    /// Plans Live Activity reconciliation:
    /// 1. Groups existing activities by `runID` (preserving all duplicates).
    /// 2. Schedules ending all non-terminal activities whose run left `liveRuns`, plus any
    ///    duplicate activities for the same live `runID` (keeping the newest non-terminal one).
    /// 3. Computes `remainingLiveCount` from the kept primaries and selects new candidate runs
    ///    up to `maxConcurrent`.
    public static func planReconcile(
        existing: [ExistingActivitySnapshot],
        liveRuns: [API.Run],
        now: Date = Date(),
        maxConcurrent: Int = maxConcurrentLocalActivities
    ) -> ReconcilePlan {
        let plan = ccCompLiveActivityPlanReconcile(
            existing: existing.map {
                CcCompExistingActivitySnapshot(
                    activityId: $0.activityID,
                    runId: $0.runID,
                    isTerminal: $0.isTerminal,
                    updatedAtEpoch: $0.updatedAtEpoch
                )
            },
            liveRuns: liveRuns.map(rustRunSnapshot),
            nowEpochSecs: now.timeIntervalSince1970,
            maxConcurrent: Int64(maxConcurrent)
        )
        var primaryByRunID: [String: String] = [:]
        for item in plan.primaryActivityByRunId {
            primaryByRunID[item.runId] = item.activityId
        }
        return ReconcilePlan(
            finishedActivitiesToEnd: plan.finishedActivitiesToEnd.map {
                ExistingActivitySnapshot(
                    activityID: $0.activityId,
                    runID: $0.runId,
                    isTerminal: $0.isTerminal,
                    updatedAtEpoch: $0.updatedAtEpoch
                )
            },
            duplicateActivitiesToEnd: plan.duplicateActivitiesToEnd.map {
                ExistingActivitySnapshot(
                    activityID: $0.activityId,
                    runID: $0.runId,
                    isTerminal: $0.isTerminal,
                    updatedAtEpoch: $0.updatedAtEpoch
                )
            },
            primaryActivityIDByRunID: primaryByRunID,
            runIDsToStart: plan.runIdsToStart,
            remainingLiveCount: Int(plan.remainingLiveCount)
        )
    }

    /// API call to upload the device's ActivityKit push-to-start token.
    public static func registerStartTokenRequest(token: String, environment: String) -> APICall {
        decodeAPICall(ccCompLiveActivityRegisterStartTokenRequest(token: token, environment: environment))
    }

    /// API call to clear the device's ActivityKit push-to-start token.
    public static func clearStartTokenRequest() -> APICall {
        decodeAPICall(ccCompLiveActivityClearStartTokenRequest())
    }

    /// API call to register an active Live Activity's per-run APNs update token.
    public static func registerActivityTokenRequest(runID: String, token: String) -> APICall? {
        ccCompLiveActivityRegisterActivityTokenRequest(runId: runID, token: token).map(decodeAPICall)
    }

    /// API call to remove an ended/dismissed Live Activity's per-run APNs update token.
    public static func clearActivityTokenRequest(runID: String) -> APICall? {
        ccCompLiveActivityClearActivityTokenRequest(runId: runID).map(decodeAPICall)
    }

    /// Whether a run should be tracked with a Live Activity while the companion app is active.
    public static func shouldTrackLocally(_ run: API.Run, now: Date = Date()) -> Bool {
        ccCompLiveActivityShouldTrackLocally(run: rustRunSnapshot(run), nowEpochSecs: now.timeIntervalSince1970)
    }

    /// Builds static Live Activity attributes from an API run snapshot.
    public static func attributes(for run: API.Run) -> AgentRunLiveActivityAttributesPayload {
        let attrs = ccCompLiveActivityAttributes(run: rustRunSnapshot(run), nowEpochSecs: Date().timeIntervalSince1970)
        return AgentRunLiveActivityAttributesPayload(
            runID: attrs.runId,
            title: attrs.title,
            harness: attrs.harness,
            agentName: attrs.agentName,
            purpose: attrs.purpose,
            chatID: attrs.chatId,
            startedAtEpoch: attrs.startedAtEpoch
        )
    }

    /// Builds mutable Live Activity content state from an API run snapshot.
    public static func contentState(for run: API.Run, now: Date = Date()) -> AgentRunLiveActivityState {
        let s = ccCompLiveActivityContentState(run: rustRunSnapshot(run), nowEpochSecs: now.timeIntervalSince1970)
        return AgentRunLiveActivityState(
            state: s.state,
            statusLabel: s.statusLabel,
            currentStep: s.currentStep,
            toolCalls: Int(s.toolCalls),
            stepsDone: Int(s.stepsDone),
            stepsTotal: Int(s.stepsTotal),
            needsAttention: s.needsAttention,
            updatedAtEpoch: s.updatedAtEpoch
        )
    }

    /// Compares two content states ignoring `updatedAtEpoch` so foreground polling doesn't
    /// issue redundant ActivityKit updates when nothing visible changed.
    public static func visiblyEqual(_ a: AgentRunLiveActivityState, _ b: AgentRunLiveActivityState) -> Bool {
        ccCompLiveActivityVisiblyEqual(a: rustState(a), b: rustState(b))
    }

    /// Compact trailing label for the Dynamic Island pill when not showing a live timer.
    public static func compactTrailingBadge(for state: AgentRunLiveActivityState) -> String? {
        ccCompLiveActivityCompactTrailingBadge(state: rustState(state))
    }

    /// SF Symbol for a run's current state (falls back to the harness symbol while active).
    public static func statusSymbol(for state: AgentRunLiveActivityState, harness: String) -> String {
        ccCompLiveActivityStatusSymbol(state: rustState(state), harness: harness)
    }

    /// Deep link opened when tapping the Lock Screen Live Activity or Dynamic Island.
    public static func deepLinkURL(runID: String, chatID: String?) -> URL {
        URL(string: ccCompLiveActivityDeepLink(runId: runID, chatId: chatID)) ?? URL(string: "vesper://mission")!
    }

    private static func rustRunSnapshot(_ run: API.Run) -> CcCompRunSnapshot {
        CcCompRunSnapshot(
            id: run.id,
            state: run.state.rawValue,
            purpose: run.purpose.rawValue,
            waitReason: run.waitReason?.rawValue,
            workTitle: run.workTitle,
            harness: run.harness,
            agentName: run.agent.name,
            chatId: run.chatId,
            startedAt: run.startedAt,
            toolCalls: Int64(run.toolCalls),
            plan: run.plan.map { CcCompPlanStepInput(state: $0.state.rawValue, text: $0.text) }
        )
    }

    private static func rustState(_ state: AgentRunLiveActivityState) -> CcCompLiveActivityState {
        CcCompLiveActivityState(
            state: state.state,
            statusLabel: state.statusLabel,
            currentStep: state.currentStep,
            toolCalls: Int64(state.toolCalls),
            stepsDone: Int64(state.stepsDone),
            stepsTotal: Int64(state.stepsTotal),
            needsAttention: state.needsAttention,
            updatedAtEpoch: state.updatedAtEpoch
        )
    }

    private static func decodeAPICall(_ call: CcCompApiCall) -> APICall {
        let body = (try? JSONDecoder().decode(APIBody.self, from: Data(call.bodyJson.utf8))) ?? [:]
        return APICall(method: call.method, path: call.path, body: body)
    }
}
