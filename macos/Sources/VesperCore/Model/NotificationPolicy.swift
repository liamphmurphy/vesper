import Foundation
import VesperClient

// Port of the policy half of desktop/src/notifications.ts and the pure part of its monitor.

public enum NotificationLogic {
    public static func itemSignature(_ item: InboxItem) -> String {
        shSetNotifItemSignature(id: item.id, createdAt: item.createdAt)
    }

    // MARK: Quiet hours, grouping, actions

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

    public typealias AlertAction = ShSetAlertAction

    /// Which inline controls a notification gets.
    public static func alertActionFor(_ alert: DesktopAlert, actionsEnabled: Bool) -> AlertAction {
        shSetNotifAlertActionFor(kind: alert.kind, itemId: alert.itemId, actionsEnabled: actionsEnabled)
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

