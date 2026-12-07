import Foundation
import VesperClient

private struct InboxResponse: Decodable { var items: [InboxItem]? }

private func seInboxItem(from item: InboxItem) -> SeInboxItem {
    SeInboxItem(
        id: item.id,
        kind: item.kind,
        title: item.title,
        summary: item.summary,
        href: item.href,
        createdAt: item.createdAt,
        resolved: item.resolved,
        read: item.read,
        needsYou: item.needsYou,
        agentName: item.agent?.name,
        agentHandle: item.agent?.handle,
        runId: item.runId
    )
}

private func desktopAlert(from alert: SeDesktopAlert) -> DesktopAlert {
    DesktopAlert(
        title: alert.title,
        body: alert.body,
        href: alert.href,
        signature: alert.signature,
        kind: alert.kind,
        itemId: alert.itemId,
        runId: alert.runId,
        agentHandle: alert.agentHandle
    )
}

/// Watches GET /api/v1/inbox so the Dock badge, the menu bar and notifications stay accurate even
/// when no window is showing (desktop/src/notifications.ts `InboxMonitor`). It fetches now, then
/// every 120 s as a fallback, and immediately when `handleServerEvent` is given an inbox-relevant
/// SSE event type. The first read is a baseline: items already there raise no alert.
@MainActor
public final class InboxMonitor {
    public static let defaultPollInterval: Duration = .seconds(120)

    /// (badge text such as "3" or "99+", count). Empty text and 0 on 401/403.
    public var onBadgeChange: ((String, Int) -> Void)?
    public var onAlert: ((DesktopAlert) -> Void)?
    /// Every successful read, for the menu bar's and Dock's Needs-you lists.
    public var onItems: (([InboxItem]) -> Void)?
    /// Asked with the alert's href before `onAlert` (e.g. to skip an item the person is looking at).
    public var shouldNotify: ((String) -> Bool)?

    private let pollInterval: Duration
    private var client: APIClient?
    private var state = seInboxMonitorStateNew()
    private var refreshing = false
    private var refreshPending = false
    private var pollTask: Task<Void, Never>?

    public init(pollInterval: Duration = defaultPollInterval) {
        self.pollInterval = pollInterval
    }

    public func start(client: APIClient) {
        stop()
        self.client = client
        state = seInboxMonitorStateNew()
        Task { await refreshNow() }
        let interval = pollInterval
        pollTask = Task { [weak self] in
            while !Task.isCancelled {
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

    /// Feed every SSE event type here.
    public func handleServerEvent(_ type: String) {
        if seInboxMonitorShouldRefresh(eventType: type) { Task { await refreshNow() } }
    }

    public func refreshNow() async {
        guard let client else { return }
        if refreshing {
            refreshPending = true
            return
        }
        refreshing = true
        defer {
            refreshing = false
            if refreshPending, self.client != nil {
                refreshPending = false
                Task { await refreshNow() }
            }
        }
        do {
            let response: InboxResponse = try await client.get("/api/v1/inbox", timeout: 5)
            guard self.client != nil else { return }
            let items = response.items ?? []
            let result = seInboxMonitorReconcile(
                state: state,
                items: items.map(seInboxItem(from:))
            )
            state = result.state
            onBadgeChange?(result.badgeText, Int(result.badgeCount))
            onItems?(items)
            for rawAlert in result.alerts {
                let alert = desktopAlert(from: rawAlert)
                if shouldNotify?(alert.href) ?? true { onAlert?(alert) }
            }
        } catch APIError.unauthorized {
            onBadgeChange?("", 0)
        } catch {
            // Server unreachable or offline: degrade silently.
        }
    }
}
