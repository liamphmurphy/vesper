import XCTest
@testable import VesperCore

final class HomeLogicTests: XCTestCase {
    func testEngineeringHeroIsActivityAdaptiveInAllLens() {
        let idle = HomeSummary(lens: "all", activeRuns: [], pendingPushes: [])
        XCTAssertFalse(HomeLogic.showsEngineeringHero(summary: idle, lens: .all))
        XCTAssertFalse(HomeLogic.showsEngineeringHero(summary: idle, lens: .personal))
        XCTAssertTrue(HomeLogic.showsEngineeringHero(summary: idle, lens: .engineering))

        let busy = HomeSummary(
            lens: "all",
            activeRuns: [HomeActiveRun(chatId: "c1", title: "Fix race", stepIntoRunAvailable: true)],
            pendingPushes: []
        )
        XCTAssertTrue(HomeLogic.showsEngineeringHero(summary: busy, lens: .all))
        XCTAssertFalse(HomeLogic.showsEngineeringHero(summary: busy, lens: .personal))
        XCTAssertTrue(HomeLogic.showsEngineeringHero(summary: busy, lens: .engineering))
    }

    func testWaitingPillsFilterByLens() {
        let counts = HomeCounts(
            approvals: 3,
            mailFollowups: 2,
            overdueReminders: 1,
            todayReminders: 2,
            knowledgeReviews: 1,
            calendarProposals: 1,
            activeRuns: 2,
            pendingPushes: 1,
            totalWaiting: 7
        )

        let allPills = HomeLogic.waitingPills(counts: counts, lens: .all)
        XCTAssertEqual(allPills.map(\.id), ["approvals", "mail", "reminders"])
        XCTAssertEqual(allPills[2].label, "1 overdue, 2 today ›")

        let personalPills = HomeLogic.waitingPills(counts: counts, lens: .personal)
        XCTAssertEqual(personalPills.map(\.id), ["reminders", "mail", "proposals"])

        let engPills = HomeLogic.waitingPills(counts: counts, lens: .engineering)
        XCTAssertEqual(engPills.map(\.id), ["pushes", "approvals", "reviews"])
        XCTAssertEqual(engPills[1].label, "2 approvals ›")
    }

    func testNavModelIncludesMissionAppsToolsAndRouting() {
        let summary = HomeSummary(
            lens: "all",
            counts: HomeCounts(totalWaiting: 4),
            homeApps: [HomeAppSummary(slug: "finance", name: "Finance", category: "personal", href: "/apps/finance")]
        )
        let nav = HomeLogic.navModel(summary: summary, spaces: [], lens: .all)
        XCTAssertEqual(nav.id, HomeLogic.navId)
        XCTAssertEqual(nav.sections.map(\.id), ["primary", "apps", "tools"])
        XCTAssertEqual(nav.sections[0].items[1].trailing, "4")
        XCTAssertTrue(nav.sections[0].items.contains(where: { $0.id == "nav:/apps" && $0.title == "Custom Apps" }))
        XCTAssertEqual(nav.sections[1].items.first?.title, "Finance")

        let toolsSection = nav.sections[2]
        XCTAssertEqual(toolsSection.title, "Tools")
        XCTAssertEqual(toolsSection.collapsible, true)
        XCTAssertEqual(toolsSection.collapsed, true)
        // Primary Home items are not duplicated in the collapsible Tools section.
        let toolHrefs = Set(toolsSection.items.compactMap(\.href))
        XCTAssertFalse(toolHrefs.contains("/mission"))
        XCTAssertFalse(toolHrefs.contains("/calendar"))
        XCTAssertFalse(toolHrefs.contains("/mail"))
        XCTAssertFalse(toolHrefs.contains("/workflows"))
        XCTAssertTrue(toolHrefs.contains("/prs"))
        XCTAssertTrue(toolHrefs.contains("/http"))
        XCTAssertFalse(toolHrefs.contains("/dev"))

        let devNav = HomeLogic.navModel(summary: summary, spaces: [], lens: .all, devWorkspaceEnabled: true)
        let devToolHrefs = Set(devNav.sections[2].items.compactMap(\.href))
        XCTAssertTrue(devToolHrefs.contains("/dev"))

        XCTAssertEqual(HomeLogic.destination(for: .navAction(navigatorId: HomeLogic.navId, actionId: "quick-capture")), "/chat?new")
        XCTAssertEqual(HomeLogic.destination(for: .navActivate(navigatorId: HomeLogic.navId, itemId: "nav:/mission")), "/mission")
        XCTAssertEqual(HomeLogic.destination(for: .navActivate(navigatorId: HomeLogic.navId, itemId: "nav:/maps")), "/maps")
        XCTAssertEqual(HomeLogic.destination(for: .navActivate(navigatorId: HomeLogic.navId, itemId: "nav:/apps")), "/apps")
        XCTAssertEqual(HomeLogic.destination(for: .navActivate(navigatorId: HomeLogic.navId, itemId: "nav:/apps/finance")), "/apps/finance")
        XCTAssertEqual(HomeLogic.destination(for: .navActivate(navigatorId: HomeLogic.navId, itemId: "nav:/prs")), "/prs")
    }
}
