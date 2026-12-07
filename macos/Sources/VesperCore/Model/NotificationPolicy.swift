import Foundation
import VesperClient

// Port of the policy half of desktop/src/notifications.ts and the pure part of its monitor.

public enum NotificationLogic {
    public static let kindLabels: [String: String] = shSetNotifKindLabels()

    static let notifiableKinds = Set(NotificationKind.all)

    public static func countNeedsYou(_ items: [InboxItem]) -> Int {
        Int(shSetNotifCountNeedsYou(items: items.map(\.shSetFFI)))
    }

    /// "" for none, the count, or "99+".
    public static func formatDockBadge(_ count: Int) -> String {
        shSetNotifFormatDockBadge(count: Int64(count))
    }

    public static func itemSignature(_ item: InboxItem) -> String {
        shSetNotifItemSignature(id: item.id, createdAt: item.createdAt)
    }

    /// The current Needs-you badge count and any new notifications. When `baselineInitialized` is
    /// false, open items are recorded without alerts so startup doesn't flood Notification Center.
    public static func collectNewNotifications(
        seen: inout Set<String>, items: [InboxItem], baselineInitialized: Bool
    ) -> (badgeCount: Int, alerts: [DesktopAlert]) {
        let res = shSetNotifCollectNew(
            seen: Array(seen),
            items: items.map(\.shSetFFI),
            baselineInitialized: baselineInitialized
        )
        seen = Set(res.seen)
        let alerts = res.alerts.map {
            DesktopAlert(
                title: $0.title,
                body: $0.body,
                href: $0.href,
                signature: $0.signature,
                kind: $0.kind,
                itemId: $0.itemId,
                runId: $0.runId,
                agentHandle: $0.agentHandle
            )
        }
        return (Int(res.badgeCount), alerts)
    }

    public static func shouldRefreshInbox(forEvent type: String) -> Bool {
        shSetNotifShouldRefreshInbox(eventType: type)
    }

    // MARK: Quiet hours, grouping, actions

    /// Whether `now` (local time) falls in the quiet window. The window may cross midnight. Equal
    /// start and end means no quiet time at all.
    public static func isWithinQuietHours(_ now: Date, _ quiet: QuietHours, calendar: Calendar = .current) -> Bool {
        let c = calendar.dateComponents([.hour, .minute], from: now)
        return shSetNotifIsWithinQuietHours(
            hour: Int64(c.hour ?? 0),
            minute: Int64(c.minute ?? 0),
            quiet: ShSetQuietHours(enabled: quiet.enabled, start: quiet.start, end: quiet.end)
        )
    }

    /// Whether an alert should be shown at all. Suppressed alerts are still marked seen.
    public static func shouldShowAlert(_ alert: DesktopAlert, _ policy: NotificationPolicy, now: Date, calendar: Calendar = .current) -> Bool {
        let c = calendar.dateComponents([.hour, .minute], from: now)
        let ffiPolicy = ShSetNotificationPolicy(
            enabled: policy.enabled,
            kinds: policy.kinds,
            actions: policy.actions,
            groupByWork: policy.groupByWork,
            runFinished: policy.runFinished,
            sound: policy.sound,
            quietHours: ShSetQuietHours(enabled: policy.quietHours.enabled, start: policy.quietHours.start, end: policy.quietHours.end)
        )
        return shSetNotifShouldShowAlert(
            kind: alert.kind,
            policy: ffiPolicy,
            hour: Int64(c.hour ?? 0),
            minute: Int64(c.minute ?? 0)
        )
    }

    /// Notification Center thread: one run. Nil when grouping is off or nothing to group by.
    public static func alertGroupId(_ alert: DesktopAlert, groupByWork: Bool) -> String? {
        shSetNotifAlertGroupId(runId: alert.runId, groupByWork: groupByWork)
    }

    public enum AlertAction: Equatable, Sendable {
        case decide(approve: String, decline: String)
        case none
    }

    /// Which inline controls a notification gets.
    public static func alertActionFor(_ alert: DesktopAlert, actionsEnabled: Bool) -> AlertAction {
        switch shSetNotifAlertActionFor(kind: alert.kind, itemId: alert.itemId, actionsEnabled: actionsEnabled) {
        case .decide(let approve, let decline):
            return .decide(approve: approve, decline: decline)
        case .none:
            return .none
        }
    }

    public enum Decision: Sendable { case approve, deny }

    /// The existing API call that approves or declines an inbox item, or nil.
    public static func decisionRequest(_ alert: DesktopAlert, _ decision: Decision) -> APICall? {
        guard let call = shSetNotifDecisionRequest(
            kind: alert.kind,
            itemId: alert.itemId,
            approve: decision == .approve
        ) else { return nil }
        let body: APIBody = call.decisionValue.map { ["decision": .string($0)] } ?? [:]
        return APICall(path: call.path, body: body)
    }

    /// The Touch ID scope an inbox approval kind falls under.
    public static func touchIdScopeForKind(_ kind: String) -> TouchIdScope? {
        shSetNotifTouchIdScopeForKind(kind: kind).flatMap(TouchIdScope.init(rawValue:))
    }
}

let uuidPattern = #"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\z"#
