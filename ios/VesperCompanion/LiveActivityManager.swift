import ActivityKit
import Foundation
import Observation
import VesperCore

/// Manages iOS ActivityKit Live Activities & Dynamic Island updates for active agent runs.
///
/// Works in both modes seamlessly:
/// - **Background / suspended (APNs):** uploads the device's push-to-start token and each
///   active Live Activity's per-run push token to the Mac so `vesper` can start, update,
///   and end Live Activities directly over HTTP/2 APNs.
/// - **Foreground (local ActivityKit):** reconciles active runs from the Mac's API/SSE feed
///   so Live Activities start and stay fresh immediately even while the app is open (and
///   still register their push token so the Mac seamlessly takes over when the phone locks).
@MainActor
@Observable
final class LiveActivityManager {
    static let shared = LiveActivityManager()

    private(set) var startTokenHex: String?
    private(set) var lastSyncedStartToken: String?
    var lastError: String?

    private var startedObserving = false
    private var startTokenTask: Task<Void, Never>?
    private var activityUpdatesTask: Task<Void, Never>?
    private var observedActivityIDs: Set<String> = []
    private var activityTokenTasks: [String: Task<Void, Never>] = [:]
    private var activityStateTasks: [String: Task<Void, Never>] = [:]
    private var latestRunTokens: [String: String] = [:]
    private var syncedRunTokens: [String: String] = [:]
    private var refreshInFlight = false

    #if DEBUG
    private static let apnsEnvironment = "sandbox"
    #else
    private static let apnsEnvironment = "production"
    #endif

    /// Begins observing ActivityKit push-to-start tokens, newly started activities
    /// (including those started remotely via APNs), and per-activity push tokens.
    func startObserving(connection: CompanionConnectionManager) {
        guard !startedObserving else { return }
        startedObserving = true

        // Attach token/state observers to any Live Activities already active before launch.
        for existing in Activity<AgentRunActivityAttributes>.activities {
            observeActivity(existing, connection: connection)
        }

        startTokenTask = Task { [weak self] in
            for await tokenData in Activity<AgentRunActivityAttributes>.pushToStartTokenUpdates {
                guard let self else { return }
                let hex = CompanionPushLogic.hexToken(from: tokenData)
                self.startTokenHex = hex
                await self.syncStartTokenIfReady(with: connection)
            }
        }

        activityUpdatesTask = Task { [weak self] in
            for await activity in Activity<AgentRunActivityAttributes>.activityUpdates {
                guard let self else { return }
                self.observeActivity(activity, connection: connection)
            }
        }
    }

    /// Clears synced-token markers so re-pairing in the same app session
    /// immediately re-uploads the push-to-start token and any active run tokens.
    func resetSyncedTokens() {
        lastSyncedStartToken = nil
        syncedRunTokens.removeAll()
    }

    /// Uploads the cached push-to-start token and any pending per-run push tokens whenever
    /// the paired Mac connection comes online.
    func syncTokensIfReady(with connection: CompanionConnectionManager) async {
        await syncStartTokenIfReady(with: connection)
        for (runID, token) in latestRunTokens where syncedRunTokens[runID] != token {
            await syncActivityToken(runID: runID, token: token, with: connection)
        }
    }

    /// Fetches live runs from the paired Mac and reconciles local Live Activities.
    func refreshFromServer(connection: CompanionConnectionManager) async {
        guard connection.apiClient != nil, !refreshInFlight else { return }
        refreshInFlight = true
        defer { refreshInFlight = false }

        let entry = await connection.queryStore.refetch(API.listRuns(state: .live))
        guard let data = entry.data else { return }
        await reconcile(runs: data.runs, connection: connection)
    }

    /// Reconciles active Live Activities against the latest live run snapshots.
    func reconcile(runs: [API.Run], connection: CompanionConnectionManager) async {
        let now = Date()
        let activeActivities = Activity<AgentRunActivityAttributes>.activities
        var activitiesByRunID: [String: Activity<AgentRunActivityAttributes>] = [:]
        for activity in activeActivities {
            activitiesByRunID[activity.attributes.runID] = activity
            observeActivity(activity, connection: connection)
        }

        let liveRunByID = Dictionary(uniqueKeysWithValues: runs.map { ($0.id, $0) })
        let candidates = runs
            .filter { CompanionLiveActivityLogic.shouldTrackLocally($0, now: now) }
            .sorted { a, b in
                let wa = CompanionActivityLogic.needsAttention(a)
                let wb = CompanionActivityLogic.needsAttention(b)
                if wa != wb { return wa }
                return APIDate.epoch(a.startedAt) > APIDate.epoch(b.startedAt)
            }

        // 1. Update existing activities or start new local ones (up to concurrency cap).
        var liveCount = activeActivities.filter { !$0.content.state.isTerminal }.count
        for run in candidates {
            let nextState = CompanionLiveActivityLogic.contentState(for: run, now: now)
            let content = ActivityContent(state: nextState, staleDate: now.addingTimeInterval(300))

            if let existing = activitiesByRunID[run.id] {
                if !CompanionLiveActivityLogic.visiblyEqual(existing.content.state, nextState) {
                    await Self.updateActivity(id: existing.id, content: content)
                }
                continue
            }

            guard liveCount < CompanionLiveActivityLogic.maxConcurrentLocalActivities else { continue }
            guard ActivityAuthorizationInfo().areActivitiesEnabled else { continue }

            let attrs = AgentRunActivityAttributes(payload: CompanionLiveActivityLogic.attributes(for: run))
            do {
                let created = try Activity.request(attributes: attrs, content: content, pushType: .token)
                liveCount += 1
                activitiesByRunID[run.id] = created
                observeActivity(created, connection: connection)
                lastError = nil
            } catch {
                lastError = error.localizedDescription
            }
        }

        // 2. End any non-terminal activity whose run has left the live set.
        for (runID, activity) in activitiesByRunID {
            guard liveRunByID[runID] == nil else { continue }
            guard !activity.content.state.isTerminal else { continue }

            let finalState = await resolveTerminalState(
                runID: runID,
                previous: activity.content.state,
                connection: connection,
                now: now
            )
            let finalContent = ActivityContent(state: finalState, staleDate: nil)
            await Self.endActivity(
                id: activity.id,
                content: finalContent,
                dismissalPolicy: .after(now.addingTimeInterval(300))
            )
        }
    }

    private nonisolated static func updateActivity(
        id: String,
        content: ActivityContent<AgentRunLiveActivityState>
    ) async {
        guard let activity = Activity<AgentRunActivityAttributes>.activities.first(where: { $0.id == id }) else {
            return
        }
        await activity.update(content)
    }

    private nonisolated static func endActivity(
        id: String,
        content: ActivityContent<AgentRunLiveActivityState>,
        dismissalPolicy: ActivityUIDismissalPolicy
    ) async {
        guard let activity = Activity<AgentRunActivityAttributes>.activities.first(where: { $0.id == id }) else {
            return
        }
        await activity.end(content, dismissalPolicy: dismissalPolicy)
    }

    private func resolveTerminalState(
        runID: String,
        previous: AgentRunLiveActivityState,
        connection: CompanionConnectionManager,
        now: Date
    ) async -> AgentRunLiveActivityState {
        if let client = connection.apiClient,
           let detail = try? await client.send(API.getRun(id: runID))
        {
            return CompanionLiveActivityLogic.contentState(for: detail.run, now: now)
        }
        return AgentRunLiveActivityState(
            state: "completed",
            statusLabel: "Completed",
            currentStep: previous.currentStep,
            toolCalls: previous.toolCalls,
            stepsDone: previous.stepsTotal > 0 ? previous.stepsTotal : previous.stepsDone,
            stepsTotal: previous.stepsTotal,
            needsAttention: false,
            updatedAtEpoch: Int64(now.timeIntervalSince1970)
        )
    }

    private func observeActivity(
        _ activity: Activity<AgentRunActivityAttributes>,
        connection: CompanionConnectionManager
    ) {
        let activityID = activity.id
        let runID = activity.attributes.runID
        guard !observedActivityIDs.contains(activityID) else { return }
        observedActivityIDs.insert(activityID)

        if let existingToken = activity.pushToken {
            let hex = CompanionPushLogic.hexToken(from: existingToken)
            latestRunTokens[runID] = hex
            Task { [weak self] in
                await self?.syncActivityToken(runID: runID, token: hex, with: connection)
            }
        }

        activityTokenTasks[activityID] = Task { [weak self] in
            for await tokenData in activity.pushTokenUpdates {
                guard let self else { return }
                let hex = CompanionPushLogic.hexToken(from: tokenData)
                self.latestRunTokens[runID] = hex
                await self.syncActivityToken(runID: runID, token: hex, with: connection)
            }
        }

        activityStateTasks[activityID] = Task { [weak self] in
            for await state in activity.activityStateUpdates {
                guard let self else { return }
                if state == .dismissed || state == .ended {
                    self.cleanupActivityObservers(activityID: activityID, runID: runID, with: connection)
                    break
                }
            }
        }
    }

    private func cleanupActivityObservers(
        activityID: String,
        runID: String,
        with connection: CompanionConnectionManager
    ) {
        observedActivityIDs.remove(activityID)
        activityTokenTasks.removeValue(forKey: activityID)?.cancel()
        activityStateTasks.removeValue(forKey: activityID)?.cancel()
        latestRunTokens.removeValue(forKey: runID)
        syncedRunTokens.removeValue(forKey: runID)

        Task {
            guard let client = connection.apiClient,
                  let call = CompanionLiveActivityLogic.clearActivityTokenRequest(runID: runID)
            else { return }
            _ = try? await client.send(call)
        }
    }

    private func syncStartTokenIfReady(with connection: CompanionConnectionManager) async {
        guard let token = startTokenHex, !token.isEmpty else { return }
        guard lastSyncedStartToken != token else { return }
        guard let client = connection.apiClient else { return }
        do {
            let call = CompanionLiveActivityLogic.registerStartTokenRequest(
                token: token,
                environment: Self.apnsEnvironment
            )
            try await client.send(call)
            lastSyncedStartToken = token
            lastError = nil
        } catch {
            lastError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func syncActivityToken(
        runID: String,
        token: String,
        with connection: CompanionConnectionManager
    ) async {
        guard !token.isEmpty else { return }
        guard syncedRunTokens[runID] != token else { return }
        guard let client = connection.apiClient,
              let call = CompanionLiveActivityLogic.registerActivityTokenRequest(runID: runID, token: token)
        else { return }
        do {
            try await client.send(call)
            syncedRunTokens[runID] = token
            lastError = nil
        } catch {
            lastError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}
