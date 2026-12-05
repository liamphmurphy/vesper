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

    func testNavModelIncludesMissionAppsAndRouting() {
        let summary = HomeSummary(
            lens: "all",
            counts: HomeCounts(totalWaiting: 4),
            homeApps: [HomeAppSummary(slug: "finance", name: "Finance", category: "personal", href: "/apps/finance")]
        )
        let nav = HomeLogic.navModel(summary: summary, spaces: [], lens: .all)
        XCTAssertEqual(nav.id, HomeLogic.navId)
        XCTAssertEqual(nav.sections.map(\.id), ["primary", "apps"])
        XCTAssertEqual(nav.sections[0].items[1].trailing, "4")
        XCTAssertEqual(nav.sections[1].items.first?.title, "Finance")

        XCTAssertEqual(HomeLogic.destination(for: .navAction(navigatorId: HomeLogic.navId, actionId: "quick-capture")), "/chat?new")
        XCTAssertEqual(HomeLogic.destination(for: .navActivate(navigatorId: HomeLogic.navId, itemId: "nav:/mission")), "/mission")
        XCTAssertEqual(HomeLogic.destination(for: .navActivate(navigatorId: HomeLogic.navId, itemId: "nav:/apps/finance")), "/apps/finance")
    }

    func testResolveCardSwitchesViewsAndFallsBackCleanly() {
        let card = HomeCard(
            id: "app:finances",
            source: "custom_app",
            sourceLabel: "Finances",
            category: "personal",
            kind: "metric",
            title: "Finances",
            accent: "green",
            href: "/apps/finances",
            actions: [HomeCardAction(label: "Open Finances", href: "/apps/finances")],
            views: [
                HomeCardViewOption(
                    id: "net-worth",
                    label: "Net Worth",
                    kind: "metric",
                    title: "Finances — Net Worth",
                    subtitle: "Assets $300k · Liabilities $3.8k",
                    metricValue: "$296,157",
                    metricDelta: "Nov: -$747 net",
                    sparkline: [1085, 1151, -747],
                    accent: "green"
                ),
                HomeCardViewOption(
                    id: "budget-health",
                    label: "Budget Health",
                    kind: "list",
                    title: "Finances — Budget Health",
                    subtitle: "Nov 2026 · $3,540 left to budget",
                    metricValue: "$8,448 / $7,050",
                    items: [
                        HomeCardItem(label: "Fixed", detail: "$2,125 / $2,590", tone: "positive"),
                        HomeCardItem(label: "Flexible", detail: "$6,250 / $3,720", tone: "danger")
                    ],
                    accent: "amber"
                )
            ]
        )

        // Nil or unknown selection defaults to first view (Net Worth)
        let defaultView = HomeLogic.resolveCard(card, selectedViewId: nil)
        XCTAssertEqual(defaultView.activeViewId, "net-worth")
        XCTAssertEqual(defaultView.title, "Finances — Net Worth")
        XCTAssertEqual(defaultView.metricValue, "$296,157")
        XCTAssertEqual(defaultView.sparkline, [1085, 1151, -747])
        XCTAssertTrue(defaultView.items.isEmpty)
        XCTAssertEqual(defaultView.href, "/apps/finances")
        XCTAssertEqual(defaultView.actions.count, 1)

        // Switching to Budget Health uses its list items and does not leak Net Worth sparkline
        let budgetView = HomeLogic.resolveCard(card, selectedViewId: "budget-health")
        XCTAssertEqual(budgetView.activeViewId, "budget-health")
        XCTAssertEqual(budgetView.kind, "list")
        XCTAssertEqual(budgetView.accent, "amber")
        XCTAssertTrue(budgetView.sparkline.isEmpty)
        XCTAssertEqual(budgetView.items.count, 2)
        XCTAssertEqual(budgetView.items[1].tone, "danger")

        // Unknown view ID falls back safely to first view
        let fallbackView = HomeLogic.resolveCard(card, selectedViewId: "missing")
        XCTAssertEqual(fallbackView.activeViewId, "net-worth")
    }
}
