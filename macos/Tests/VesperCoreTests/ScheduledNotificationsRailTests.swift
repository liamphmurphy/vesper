import Foundation
import XCTest
@testable import VesperCore

final class ScheduledNotificationsRailTests: XCTestCase {
    func testScheduledInboxItemsGenerateDesktopAlertAndHonorRunFinishedToggle() {
        var seen = Set<String>()
        _ = NotificationLogic.collectNewNotifications(seen: &seen, items: [], baselineInitialized: false)

        let item = InboxItem(
            id: "scheduled:run-1",
            kind: "scheduled",
            title: "Morning Brief",
            summary: "2 PRs merged overnight.",
            href: "/chat/chat-1?message=msg-1",
            createdAt: "2026-12-01T16:00:00Z",
            resolved: false,
            read: false,
            needsYou: false
        )
        let collected = NotificationLogic.collectNewNotifications(seen: &seen, items: [item], baselineInitialized: true)
        XCTAssertEqual(collected.badgeCount, 0)
        XCTAssertEqual(collected.alerts.count, 1)
        let alert = collected.alerts[0]
        XCTAssertEqual(alert.kind, "scheduled")
        XCTAssertEqual(alert.title, "Scheduled task: Morning Brief")
        XCTAssertEqual(alert.href, "/chat/chat-1?message=msg-1")

        let now = Date()
        let enabled = NotificationPolicy(enabled: true, runFinished: true)
        XCTAssertTrue(NotificationLogic.shouldShowAlert(alert, enabled, now: now))

        let runFinishedOff = NotificationPolicy(enabled: true, runFinished: false)
        XCTAssertFalse(NotificationLogic.shouldShowAlert(alert, runFinishedOff, now: now))

        var kindOff = NotificationPolicy(enabled: true, runFinished: true)
        kindOff.kinds["scheduled"] = false
        XCTAssertFalse(NotificationLogic.shouldShowAlert(alert, kindOff, now: now))
    }

    func testFailedScheduledRunCountsTowardNeedsYouAndMapsOpenChatAction() {
        var seen = Set<String>()
        _ = NotificationLogic.collectNewNotifications(seen: &seen, items: [], baselineInitialized: false)

        let failed = InboxItem(
            id: "scheduled:run-2",
            kind: "scheduled",
            title: "Nightly Backup",
            summary: "Failed: Auth expired",
            href: "/chat/chat-2?message=msg-2",
            createdAt: "2026-12-01T10:00:00Z",
            resolved: false,
            read: false,
            needsYou: true
        )
        let collected = NotificationLogic.collectNewNotifications(seen: &seen, items: [failed], baselineInitialized: true)
        XCTAssertEqual(collected.badgeCount, 1)
        XCTAssertEqual(collected.alerts.count, 1)
        XCTAssertEqual(InboxTray.action(kind: "scheduled"), .open(label: "Open chat"))
    }

    func testScheduledSSETriggersInboxAndQueryInvalidation() {
        XCTAssertTrue(NotificationLogic.shouldRefreshInbox(forEvent: "scheduled.updated"))

        let inv = LiveUpdates.invalidation(for: ServerEvent(type: "scheduled.updated", ids: ["task-1"]))
        XCTAssertTrue(inv.resources.contains("scheduled-tasks"))
        XCTAssertTrue(inv.resources.contains("chats"))
        XCTAssertTrue(inv.resources.contains("inbox"))
        XCTAssertTrue(inv.resources.contains("bootstrap"))
    }

    func testRailShowsAmbientDotForUnreadUpdatesAndPopoverDefaultsToUpdatesTab() {
        let withNeeds = RailLogic.buildModel(
            dock: [],
            pathname: "/chat",
            review: RailLogic.ReviewInput(),
            needsYou: 2,
            unreadUpdates: 3,
            settingsNeedYou: false
        )
        let needsItem1 = withNeeds.middle.first { $0.id == RailLogic.needsYouItemId }
        XCTAssertEqual(needsItem1?.badge, AreaBadge(text: "2", tone: .human))

        let updatesOnly = RailLogic.buildModel(
            dock: [],
            pathname: "/chat",
            review: RailLogic.ReviewInput(),
            needsYou: 0,
            unreadUpdates: 2,
            settingsNeedYou: false
        )
        let needsItem2 = updatesOnly.middle.first { $0.id == RailLogic.needsYouItemId }
        XCTAssertEqual(needsItem2?.badge, AreaBadge(tone: .accent))
        XCTAssertEqual(needsItem2?.label, "Updates, 2 unread")

        let quiet = RailLogic.buildModel(
            dock: [],
            pathname: "/chat",
            review: RailLogic.ReviewInput(),
            needsYou: 0,
            unreadUpdates: 0,
            settingsNeedYou: false
        )
        XCTAssertNil(quiet.middle.first { $0.id == RailLogic.needsYouItemId }?.badge)

        let updateItem = InboxItem(
            id: "scheduled:u1", kind: "scheduled", title: "Morning Brief",
            summary: "All clear", href: "/chat/c1", createdAt: "2026-12-01T16:00:00Z",
            resolved: false, read: false, needsYou: false
        )
        let trayUpdatesOnly = InboxTray.items([updateItem])
        XCTAssertEqual(InboxTray.defaultTab(for: trayUpdatesOnly), .updates)

        let emptyTray = InboxTray.items([])
        XCTAssertEqual(InboxTray.defaultTab(for: emptyTray), .needs)
    }
}
