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

        // Default calm state: secondary tools stay tucked away, with a compact "More tools…" item.
        let calmNav = HomeLogic.navModel(summary: summary, spaces: [], lens: .all)
        XCTAssertEqual(calmNav.id, HomeLogic.navId)
        XCTAssertEqual(calmNav.sections.map(\.id), ["primary", "apps"])
        XCTAssertEqual(calmNav.sections[0].items[1].trailing, "4")
        XCTAssertTrue(calmNav.sections[0].items.contains(where: { $0.id == "nav:/apps" && $0.title == "Custom Apps" }))
        XCTAssertTrue(calmNav.sections[0].items.contains(where: { $0.id == "nav:more-tools" && $0.href == "/apps" }))
        XCTAssertEqual(calmNav.sections[1].items.first?.title, "Finance")

        let calmDevNav = HomeLogic.navModel(summary: summary, spaces: [], lens: .all, devWorkspaceEnabled: true)
        XCTAssertEqual(calmDevNav.sections.map(\.id), ["primary", "apps"])

        // Full opt-in: reveals all secondary tools in a collapsible Tools section.
        let optInNav = HomeLogic.navModel(summary: summary, spaces: [], lens: .all, showSecondaryTools: true)
        XCTAssertEqual(optInNav.sections.map(\.id), ["primary", "apps", "tools"])
        XCTAssertFalse(optInNav.sections[0].items.contains(where: { $0.id == "nav:more-tools" }))

        let toolsSection = optInNav.sections[2]
        XCTAssertEqual(toolsSection.title, "Tools")
        XCTAssertEqual(toolsSection.collapsible, true)
        XCTAssertEqual(toolsSection.collapsed, false)
        // Primary Home items are not duplicated in the collapsible Tools section.
        let toolHrefs = Set(toolsSection.items.compactMap(\.href))
        XCTAssertFalse(toolHrefs.contains("/mission"))
        XCTAssertFalse(toolHrefs.contains("/calendar"))
        XCTAssertFalse(toolHrefs.contains("/mail"))
        XCTAssertFalse(toolHrefs.contains("/workflows"))
        XCTAssertTrue(toolHrefs.contains("/prs"))
        XCTAssertTrue(toolHrefs.contains("/http"))
        XCTAssertFalse(toolHrefs.contains("/dev"))

        let devNav = HomeLogic.navModel(
            summary: summary,
            spaces: [],
            lens: .all,
            devWorkspaceEnabled: true,
            showSecondaryTools: true
        )
        let devToolHrefs = Set(devNav.sections[2].items.compactMap(\.href))
        XCTAssertTrue(devToolHrefs.contains("/dev"))

        // Per-tool opt-in: reveals only pinned secondary tools without dumping all 11.
        let pinnedNav = HomeLogic.navModel(
            summary: summary,
            spaces: [],
            lens: .all,
            devWorkspaceEnabled: false,
            showSecondaryTools: false,
            optedInToolHrefs: ["/prs", "/war-room", "/mission", "/dev"]
        )
        XCTAssertEqual(pinnedNav.sections.map(\.id), ["primary", "apps", "tools"])
        XCTAssertEqual(pinnedNav.sections[2].items.compactMap(\.href), ["/war-room", "/prs"])

        // Opting into /dev when devWorkspaceEnabled is false does not emit an empty Tools section.
        let devDisabledPinnedNav = HomeLogic.navModel(
            summary: summary,
            spaces: [],
            lens: .all,
            devWorkspaceEnabled: false,
            showSecondaryTools: false,
            optedInToolHrefs: ["/dev"]
        )
        XCTAssertEqual(devDisabledPinnedNav.sections.map(\.id), ["primary", "apps"])

        let devEnabledPinnedNav = HomeLogic.navModel(
            summary: summary,
            spaces: [],
            lens: .all,
            devWorkspaceEnabled: true,
            showSecondaryTools: false,
            optedInToolHrefs: ["/dev"]
        )
        XCTAssertEqual(devEnabledPinnedNav.sections.map(\.id), ["primary", "apps", "tools"])
        XCTAssertEqual(devEnabledPinnedNav.sections[2].items.compactMap(\.href), ["/dev"])

        XCTAssertEqual(HomeLogic.destination(for: .navAction(navigatorId: HomeLogic.navId, actionId: "quick-capture")), "/chat?new")
        XCTAssertEqual(HomeLogic.destination(for: .navActivate(navigatorId: HomeLogic.navId, itemId: "nav:/mission")), "/mission")
        XCTAssertEqual(HomeLogic.destination(for: .navActivate(navigatorId: HomeLogic.navId, itemId: "nav:/maps")), "/maps")
        XCTAssertEqual(HomeLogic.destination(for: .navActivate(navigatorId: HomeLogic.navId, itemId: "nav:/apps")), "/apps")
        XCTAssertEqual(HomeLogic.destination(for: .navActivate(navigatorId: HomeLogic.navId, itemId: "nav:more-tools")), "/apps")
        XCTAssertEqual(HomeLogic.destination(for: .navActivate(navigatorId: HomeLogic.navId, itemId: "nav:/apps/finance")), "/apps/finance")
        XCTAssertEqual(HomeLogic.destination(for: .navActivate(navigatorId: HomeLogic.navId, itemId: "nav:/prs")), "/prs")
    }
}
