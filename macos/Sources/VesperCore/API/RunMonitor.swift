import Foundation
import VesperClient

private struct RunsResponse: Decodable { var runs: [RunSummary]? }

private func seRunSummary(from run: RunSummary) -> SeRunSummary {
    SeRunSummary(
        id: run.id,
        state: run.state,
        purpose: run.purpose,
        workTitle: run.workTitle,
        outcome: run.outcome,
        agentName: run.agent?.name
    )
}

extension SeDesktopAlert {
    var desktopAlert: DesktopAlert {
        DesktopAlert(
            title: title,
            body: body,
            href: href,
            signature: signature,
            kind: kind,
            itemId: itemId,
            runId: runId,
            agentHandle: agentHandle
        )
    }
}

extension RunLogic {
    /// States in GET /runs?state=live.
    public static let liveStates: Set<String> = ["queued", "starting", "running", "waiting", "waiting_for_quota", "paused"]
    /// States a run that was live can end in.
    public static let terminalStates: Set<String> = ["completed", "failed", "blocked", "cancelled"]

    /// Finds runs that were live at the previous poll and have now ended, and returns one alert per
    /// run, never twice for the same run (`notified` is updated). Cancelled runs get no alert.
    public static func detectFinishedRuns(
        previousLive: [RunSummary], currentLive: [RunSummary], recent: [RunSummary], notified: inout Set<String>
    ) -> [DesktopAlert] {
        let result = seRunMonitorDetectFinishedRuns(
            previousLive: previousLive.map(seRunSummary(from:)),
            currentLive: currentLive.map(seRunSummary(from:)),
            recent: recent.map(seRunSummary(from:)),
            notified: Array(notified)
        )
        notified = Set(result.notified)
        return result.alerts.map(\.desktopAlert)
    }

    /// Sent for every batch of a run's streamed output (up to every 50 ms while a persona works).
    /// Run state and the inbox change through `run.updated` and friends, never through this hint,
    /// so the app-wide monitors ignore it; only the run's own event queries refetch (`LiveUpdates`).
    public static let streamedEventsHint = "run.events"

    public static func shouldRefreshRuns(forEvent type: String) -> Bool {
        seRunMonitorShouldRefresh(eventType: type)
    }
}

/// Polls GET /api/v1/runs?state=live&include_chat=true (every 20 s while runs are live, backed off
/// to 60 s when idle; SSE `run.*` events wake it immediately via `handleServerEvent`). When a
/// non-chat run leaves the live list, fetches the newest page of all runs to learn how it ended.
@MainActor
public final class RunMonitor {
    public static let defaultPollInterval: Duration = .seconds(20)
    public static let defaultIdlePollInterval: Duration = .seconds(60)

    public var onSnapshot: (([RunSummary]) -> Void)?
    public var onFinished: ((DesktopAlert) -> Void)?

    private let pollInterval: Duration
    private let idlePollInterval: Duration
    private var client: APIClient?
    private var refreshing = false
    private var pending = false
    private var state = seRunMonitorStateNew()
    private var pollTask: Task<Void, Never>?
    public private(set) var latest: [RunSummary] = []

    /// Active poll interval while runs are live or resolving, backed off while idle.
    public var currentPollInterval: Duration {
        let activeMs = Self.durationToMillis(pollInterval)
        let idleMs = Self.durationToMillis(idlePollInterval)
        let chosen = seRunMonitorPollIntervalMs(
            state: state,
            pollIntervalMs: activeMs,
            idlePollIntervalMs: idleMs
        )
        return chosen == idleMs ? idlePollInterval : pollInterval
    }

    public init(pollInterval: Duration = defaultPollInterval, idlePollInterval: Duration? = nil) {
        self.pollInterval = pollInterval
        if let idlePollInterval {
            self.idlePollInterval = idlePollInterval
        } else {
            self.idlePollInterval = pollInterval == Self.defaultPollInterval ? Self.defaultIdlePollInterval : pollInterval
        }
    }

    public func start(client: APIClient) {
        stop()
        self.client = client
        state = seRunMonitorStateNew()
        latest = []
        Task { await refreshNow() }
        pollTask = Task { [weak self] in
            while !Task.isCancelled {
                let interval = self?.currentPollInterval ?? Self.defaultIdlePollInterval
                try? await Task.sleep(for: interval)
                if Task.isCancelled { return }
                await self?.refreshNow()
            }
        }
    }

    public func stop() {
        pollTask?.cancel()
        pollTask = nil
        client = nil
    }

    public func handleServerEvent(_ type: String) {
        if RunLogic.shouldRefreshRuns(forEvent: type) { Task { await refreshNow() } }
    }

    public func refreshNow() async {
        guard let client else { return }
        if refreshing {
            pending = true
            return
        }
        refreshing = true
        defer {
            refreshing = false
            if pending, self.client != nil {
                pending = false
                Task { await refreshNow() }
            }
        }
        do {
            guard let live = try await list("live", client: client) else { return }
            guard self.client != nil else { return }
            let liveSummaries = live.map(seRunSummary(from:))
            let gone = seRunMonitorNeedsRecentFetch(state: state, currentLive: liveSummaries)
            let recent = gone ? ((try await list("all", client: client)) ?? []) : []
            let result = seRunMonitorReconcile(
                state: state,
                currentLive: liveSummaries,
                recent: recent.map(seRunSummary(from:))
            )
            state = result.state
            latest = live
            onSnapshot?(live)
            for alert in result.alerts { onFinished?(alert.desktopAlert) }
        } catch {
            // Unreachable server: keep the last snapshot.
        }
    }

    private func list(_ state: String, client: APIClient) async throws -> [RunSummary]? {
        do {
            let query = state == "live" ? "state=live&include_chat=true" : "state=\(state)"
            let response: RunsResponse = try await client.get("/api/v1/runs?\(query)", timeout: 5)
            return response.runs ?? []
        } catch let error as APIError {
            if case .decoding = error { return [] }
            return nil
        }
    }

    private static func durationToMillis(_ duration: Duration) -> UInt64 {
        let (seconds, attoseconds) = duration.components
        let total = seconds * 1_000 + attoseconds / 1_000_000_000_000_000
        return total > 0 ? UInt64(total) : 0
    }
}
