import Foundation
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
    public var ticketKey: String
    public var chatID: String?
    public var startedAtEpoch: Int64

    public init(
        runID: String,
        title: String,
        harness: String,
        agentName: String,
        purpose: String,
        ticketKey: String = "",
        chatID: String? = nil,
        startedAtEpoch: Int64
    ) {
        self.runID = runID
        self.title = title
        self.harness = harness
        self.agentName = agentName
        self.purpose = purpose
        self.ticketKey = ticketKey
        self.chatID = chatID
        self.startedAtEpoch = startedAtEpoch
    }

    public enum CodingKeys: String, CodingKey {
        case runID = "run_id"
        case title
        case harness
        case agentName = "agent_name"
        case purpose
        case ticketKey = "ticket_key"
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
        ticketKey = try c.decodeIfPresent(String.self, forKey: .ticketKey) ?? ""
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
        RunLogic.terminalStates.contains(state)
    }

    public var progressFraction: Double? {
        guard stepsTotal > 0 else { return nil }
        return min(1.0, max(0.0, Double(stepsDone) / Double(stepsTotal)))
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
    public var ticketKey: String
    public var chatID: String?
    public var startedAtEpoch: Int64

    public init(
        runID: String,
        title: String,
        harness: String,
        agentName: String,
        purpose: String,
        ticketKey: String = "",
        chatID: String? = nil,
        startedAtEpoch: Int64
    ) {
        self.runID = runID
        self.title = title
        self.harness = harness
        self.agentName = agentName
        self.purpose = purpose
        self.ticketKey = ticketKey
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
            ticketKey: payload.ticketKey,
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
        case ticketKey = "ticket_key"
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
    private static let uuidRegex = #"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\z"#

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
        let liveRunIDs = Set(liveRuns.map(\.id))

        var groupedByRunID: [String: [ExistingActivitySnapshot]] = [:]
        var runIDOrder: [String] = []
        for snapshot in existing {
            if groupedByRunID[snapshot.runID] == nil {
                runIDOrder.append(snapshot.runID)
            }
            groupedByRunID[snapshot.runID, default: []].append(snapshot)
        }

        var finishedToEnd: [ExistingActivitySnapshot] = []
        var duplicatesToEnd: [ExistingActivitySnapshot] = []
        var primaryByRunID: [String: String] = [:]
        var remainingLiveCount = 0

        for runID in runIDOrder {
            guard let group = groupedByRunID[runID], !group.isEmpty else { continue }
            if !liveRunIDs.contains(runID) {
                for item in group where !item.isTerminal {
                    finishedToEnd.append(item)
                }
                continue
            }

            // Pick the best primary for this live run: prefer non-terminal, then newest updatedAtEpoch,
            // breaking ties by keeping the first observed entry.
            let primaryIndex = group.indices.max { a, b in
                let lhs = group[a]
                let rhs = group[b]
                if lhs.isTerminal != rhs.isTerminal {
                    return lhs.isTerminal && !rhs.isTerminal
                }
                if lhs.updatedAtEpoch != rhs.updatedAtEpoch {
                    return lhs.updatedAtEpoch < rhs.updatedAtEpoch
                }
                return a > b
            } ?? 0

            let primary = group[primaryIndex]
            primaryByRunID[runID] = primary.activityID
            if !primary.isTerminal {
                remainingLiveCount += 1
            }

            for (idx, item) in group.enumerated() where idx != primaryIndex {
                duplicatesToEnd.append(item)
            }
        }

        let candidates = liveRuns
            .filter { shouldTrackLocally($0, now: now) }
            .sorted { a, b in
                let wa = CompanionActivityLogic.needsAttention(a)
                let wb = CompanionActivityLogic.needsAttention(b)
                if wa != wb { return wa }
                return APIDate.epoch(a.startedAt) > APIDate.epoch(b.startedAt)
            }

        var availableSlots = max(0, maxConcurrent - remainingLiveCount)
        var runIDsToStart: [String] = []
        for run in candidates {
            guard primaryByRunID[run.id] == nil else { continue }
            guard availableSlots > 0 else { break }
            runIDsToStart.append(run.id)
            availableSlots -= 1
        }

        return ReconcilePlan(
            finishedActivitiesToEnd: finishedToEnd,
            duplicateActivitiesToEnd: duplicatesToEnd,
            primaryActivityIDByRunID: primaryByRunID,
            runIDsToStart: runIDsToStart,
            remainingLiveCount: remainingLiveCount
        )
    }

    /// API call to upload the device's ActivityKit push-to-start token.
    public static func registerStartTokenRequest(token: String, environment: String) -> APICall {
        APICall(
            method: "PUT",
            path: "/api/v1/companion/live-activity-start-token",
            body: [
                "token": .string(token),
                "environment": .string(environment),
            ]
        )
    }

    /// API call to clear the device's ActivityKit push-to-start token.
    public static func clearStartTokenRequest() -> APICall {
        APICall(method: "DELETE", path: "/api/v1/companion/live-activity-start-token", body: [:])
    }

    /// API call to register an active Live Activity's per-run APNs update token.
    public static func registerActivityTokenRequest(runID: String, token: String) -> APICall? {
        guard isUUID(runID) else { return nil }
        return APICall(
            method: "PUT",
            path: "/api/v1/companion/live-activities/\(runID)/token",
            body: ["token": .string(token)]
        )
    }

    /// API call to remove an ended/dismissed Live Activity's per-run APNs update token.
    public static func clearActivityTokenRequest(runID: String) -> APICall? {
        guard isUUID(runID) else { return nil }
        return APICall(
            method: "DELETE",
            path: "/api/v1/companion/live-activities/\(runID)/token",
            body: [:]
        )
    }

    /// Whether a run should be tracked with a Live Activity while the companion app is active.
    public static func shouldTrackLocally(_ run: API.Run, now: Date = Date()) -> Bool {
        guard run.parentRunId == nil else { return false }
        guard RunLogic.liveStates.contains(run.state.rawValue) else { return false }
        if run.purpose != .chat {
            return true
        }
        if run.toolCalls > 0 || !run.plan.isEmpty || CompanionActivityLogic.needsAttention(run) {
            return true
        }
        guard let started = APIDate.parse(run.startedAt) else { return false }
        return now.timeIntervalSince(started) >= chatGracePeriodSeconds
    }

    /// Builds static Live Activity attributes from an API run snapshot.
    public static func attributes(for run: API.Run) -> AgentRunLiveActivityAttributesPayload {
        let startedEpoch = Int64((APIDate.parse(run.startedAt) ?? Date()).timeIntervalSince1970)
        return AgentRunLiveActivityAttributesPayload(
            runID: run.id,
            title: clip(CompanionActivityLogic.title(of: run), max: 90),
            harness: run.harness,
            agentName: clip(run.agent.name, max: 40),
            purpose: run.purpose.rawValue,
            ticketKey: run.ticketKey,
            chatID: run.chatId,
            startedAtEpoch: startedEpoch
        )
    }

    /// Builds mutable Live Activity content state from an API run snapshot.
    public static func contentState(for run: API.Run, now: Date = Date()) -> AgentRunLiveActivityState {
        let stepsTotal = run.plan.count
        let stepsDone = run.plan.filter { $0.state == .done }.count
        let currentStep = run.plan.first(where: { $0.state == .current })?.text ?? ""
        return AgentRunLiveActivityState(
            state: run.state.rawValue,
            statusLabel: statusLabel(for: run),
            currentStep: clip(currentStep, max: 90),
            toolCalls: run.toolCalls,
            stepsDone: stepsDone,
            stepsTotal: stepsTotal,
            needsAttention: CompanionActivityLogic.needsAttention(run),
            updatedAtEpoch: Int64(now.timeIntervalSince1970)
        )
    }

    /// Compares two content states ignoring `updatedAtEpoch` so foreground polling doesn't
    /// issue redundant ActivityKit updates when nothing visible changed.
    public static func visiblyEqual(_ a: AgentRunLiveActivityState, _ b: AgentRunLiveActivityState) -> Bool {
        a.state == b.state
            && a.statusLabel == b.statusLabel
            && a.currentStep == b.currentStep
            && a.toolCalls == b.toolCalls
            && a.stepsDone == b.stepsDone
            && a.stepsTotal == b.stepsTotal
            && a.needsAttention == b.needsAttention
    }

    /// Compact trailing label for the Dynamic Island pill when not showing a live timer.
    public static func compactTrailingBadge(for state: AgentRunLiveActivityState) -> String? {
        if state.needsAttention { return "Needs You" }
        switch state.state {
        case "completed": return "Done"
        case "failed": return "Failed"
        case "cancelled": return "Stopped"
        default: break
        }
        if state.stepsTotal > 0 {
            return "\(state.stepsDone)/\(state.stepsTotal)"
        }
        return nil
    }

    /// SF Symbol for a run's current state (falls back to the harness symbol while active).
    public static func statusSymbol(for state: AgentRunLiveActivityState, harness: String) -> String {
        if state.needsAttention {
            return "exclamationmark.circle.fill"
        }
        switch state.state {
        case "completed": return "checkmark.circle.fill"
        case "failed": return "xmark.circle.fill"
        case "cancelled": return "stop.circle.fill"
        case "paused": return "pause.circle.fill"
        case "waiting_for_quota": return "hourglass"
        default: return CompanionActivityLogic.harnessSymbol(harness)
        }
    }

    /// Deep link opened when tapping the Lock Screen Live Activity or Dynamic Island.
    public static func deepLinkURL(runID: String, chatID: String?) -> URL {
        if let chatID, isUUID(chatID), let url = URL(string: "vesper://chat/\(chatID)") {
            return url
        }
        if isUUID(runID), let url = URL(string: "vesper://run/\(runID)") {
            return url
        }
        return URL(string: "vesper://mission")!
    }

    private static func statusLabel(for run: API.Run) -> String {
        switch run.state {
        case .running: return "Working"
        case .starting: return "Starting"
        default: return CompanionActivityLogic.stateLabel(run)
        }
    }

    private static func isUUID(_ s: String) -> Bool {
        s.range(of: uuidRegex, options: .regularExpression) != nil
    }

    private static func clip(_ s: String, max: Int) -> String {
        let trimmed = s.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.count > max else { return trimmed }
        return String(trimmed.prefix(max - 1)) + "…"
    }
}
