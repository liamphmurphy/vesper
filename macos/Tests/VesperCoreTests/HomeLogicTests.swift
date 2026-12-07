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

    func testQueueGlanceCountsWhatMissionControlHolds() {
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
        // Reminders and calendar proposals live in Calendar, not Mission Control.
        XCTAssertEqual(
            HomeLogic.queueGlance(counts: counts),
            HomeLogic.QueueGlance(title: "6 need you", detail: "3 approvals · 1 review · 2 follow-ups", isClear: false)
        )
        XCTAssertEqual(
            HomeLogic.queueGlance(counts: HomeCounts(approvals: 1)),
            HomeLogic.QueueGlance(title: "1 needs you", detail: "1 approval", isClear: false)
        )
    }

    func testQueueGlanceIsAllClearWhenNothingWaits() {
        let glance = HomeLogic.queueGlance(counts: HomeCounts(overdueReminders: 2, calendarProposals: 1, activeRuns: 3, totalWaiting: 3))
        XCTAssertTrue(glance.isClear)
        XCTAssertEqual(glance.title, "All clear")
        XCTAssertEqual(glance.detail, "Nothing in Mission Control needs you.")
    }

    private func customApp(slug: String, name: String, description: String = "", icon: String = "dashboard") -> API.CustomAppSummary {
        API.CustomAppSummary(
            capabilities: [:],
            createdAt: "2026-11-20T00:00:00Z",
            currentSeq: 1,
            dbSizeBytes: 4096,
            description: description,
            hasMcpServer: false,
            icon: icon,
            id: "id-\(slug)",
            manifest: API.CustomAppManifest(entry: "index.tsx", toolScope: .appOnly),
            mcpTools: nil,
            mounts: nil,
            name: name,
            slug: slug,
            spaceId: nil,
            updatedAt: "2026-11-20T00:00:00Z"
        )
    }

    func testNavModelListsEveryCustomAppAndReplacesTheAppsHub() throws {
        let summary = HomeSummary(
            lens: "all",
            counts: HomeCounts(totalWaiting: 4),
            homeApps: [HomeAppSummary(slug: "finance", name: "Finance", category: "personal", href: "/apps/finance")]
        )
        let apps = [
            customApp(slug: "finance", name: "Finance", description: "Track expenses", icon: "dollar"),
            customApp(slug: "reading", name: "Reading List"),
        ]

        let nav = HomeLogic.navModel(summary: summary, spaces: [], lens: .all, apps: apps)
        XCTAssertEqual(nav.id, HomeLogic.navId)
        XCTAssertEqual(nav.actions?.map(\.id), [HomeLogic.quickCaptureAction, HomeLogic.newAppAction])
        XCTAssertEqual(nav.search?.id, HomeLogic.searchId)
        XCTAssertEqual(nav.sections[0].items[1].trailing, "4")

        // The old hub's entry points are gone; nothing in Home's sidebar points at /apps itself.
        let allHrefs = nav.sections.flatMap(\.items).compactMap(\.href)
        XCTAssertFalse(allHrefs.contains("/apps"))
        XCTAssertFalse(nav.sections[0].items.contains(where: { $0.title == "Custom Apps" || $0.id == "nav:more-tools" }))

        // Every app is listed, not only the ones that post to the Home feed; feed apps are marked.
        let appsSection = try XCTUnwrap(nav.sections.first(where: { $0.id == "apps" }))
        XCTAssertEqual(appsSection.items.map(\.href), ["/apps/finance", "/apps/reading"])
        XCTAssertEqual(appsSection.items.map(\.trailing), [HomeLogic.homeFeedMarker, nil])
        XCTAssertEqual(appsSection.items[0].icon, "dollar")
        XCTAssertEqual(appsSection.badge?.text, "2")
        XCTAssertEqual(
            appsSection.items[0].contextMenu?.compactMap(\.label),
            ["Open in Standalone Window", "Open in New Tab", "Delete App\u{2026}"]
        )

        let empty = HomeLogic.navModel(summary: summary, spaces: [], lens: .all)
        XCTAssertEqual(empty.sections.first(where: { $0.id == "apps" })?.items, [])
        XCTAssertNotNil(empty.sections.first(where: { $0.id == "apps" })?.emptyText)
        let loading = HomeLogic.navModel(summary: nil, spaces: [], lens: .all, appsLoading: true)
        XCTAssertEqual(loading.sections.first(where: { $0.id == "apps" })?.emptyText, "Loading\u{2026}")
    }

    func testNavModelToolsDisclosure() {
        // Calm default: no Tools section; every secondary tool waits, collapsed, under More tools.
        let calm = HomeLogic.navModel(summary: nil, spaces: [], lens: .all)
        XCTAssertEqual(calm.sections.map(\.id), ["primary", "apps", "more-tools"])
        let more = calm.sections[2]
        XCTAssertEqual(more.collapsible, true)
        XCTAssertEqual(more.collapsed, true)
        XCTAssertEqual(more.badge?.text, "\(more.items.count)")
        let moreHrefs = Set(more.items.compactMap(\.href))
        XCTAssertTrue(moreHrefs.contains("/prs"))
        XCTAssertTrue(moreHrefs.contains("/http"))
        XCTAssertFalse(moreHrefs.contains("/dev"))
        // Primary Home items are never duplicated as tools.
        for core in ["/mission", "/calendar", "/mail", "/workflows"] {
            XCTAssertFalse(moreHrefs.contains(core), core)
        }

        // Show-all setting: everything is in Tools and nothing is tucked away.
        let all = HomeLogic.navModel(summary: nil, spaces: [], lens: .all, devWorkspaceEnabled: true, showSecondaryTools: true)
        XCTAssertEqual(all.sections.map(\.id), ["primary", "apps", "tools"])
        XCTAssertTrue(all.sections[2].items.contains(where: { $0.href == "/dev" }))

        // Pinned tools show in Tools; the rest stay in More tools.
        let pinned = HomeLogic.navModel(
            summary: nil,
            spaces: [],
            lens: .all,
            optedInToolHrefs: ["/prs", "/war-room", "/mission", "/dev"]
        )
        XCTAssertEqual(pinned.sections.map(\.id), ["primary", "apps", "tools", "more-tools"])
        XCTAssertEqual(pinned.sections[2].items.compactMap(\.href), ["/war-room", "/prs"])
        XCTAssertFalse(pinned.sections[3].items.contains(where: { $0.href == "/prs" }))
    }

    func testNavSearchFiltersAppsAndFindsTuckedAwayTools() {
        let apps = [
            customApp(slug: "budget", name: "Budget", description: "Track expenses"),
            customApp(slug: "reading", name: "Reading List"),
        ]
        let spaces = [API.ChatSpace(
            chatCount: 2,
            color: .blue,
            connectorIds: [],
            createdAt: "2026-12-01T00:00:00Z",
            description: "",
            id: "sp-1",
            inlineTokens: 0,
            instructions: "",
            memoryCount: 0,
            name: "Vesper",
            sourceCount: 0,
            spaceMemory: true,
            updatedAt: "2026-12-05T00:00:00Z"
        )]

        let byDescription = HomeLogic.navModel(summary: nil, spaces: spaces, lens: .all, apps: apps, search: "expenses")
        XCTAssertEqual(byDescription.sections.map(\.id), ["apps"])
        XCTAssertEqual(byDescription.sections[0].items.map(\.href), ["/apps/budget"])
        XCTAssertEqual(byDescription.search?.value, "expenses")

        // Search reaches secondary tools even when none are opted in, without the collapsed section.
        let tool = HomeLogic.navModel(summary: nil, spaces: spaces, lens: .all, apps: apps, search: "HTTP")
        XCTAssertEqual(tool.sections.map(\.id), ["apps", "tools"])
        XCTAssertEqual(tool.sections[1].items.compactMap(\.href), ["/http"])
        XCTAssertEqual(tool.sections[0].emptyText, "No apps match.")

        let primary = HomeLogic.navModel(summary: nil, spaces: spaces, lens: .all, apps: apps, search: "mail")
        XCTAssertEqual(primary.sections.first?.items.map(\.href), ["/mail"])
    }

    func testSidebarIntents() {
        func intent(_ command: NativeCommand) -> HomeLogic.SidebarIntent? {
            HomeLogic.sidebarIntent(for: command)
        }
        let id = HomeLogic.navId

        XCTAssertEqual(intent(.navAction(navigatorId: id, actionId: HomeLogic.quickCaptureAction)), .navigate("/chat?new", newTab: false))
        XCTAssertEqual(intent(.navAction(navigatorId: id, actionId: HomeLogic.newAppAction)), .newApp)
        XCTAssertEqual(intent(.navActivate(navigatorId: id, itemId: "nav:/mission")), .navigate("/mission", newTab: false))
        XCTAssertEqual(intent(.navActivate(navigatorId: id, itemId: "nav:/reminders")), .navigate("/calendar", newTab: false))
        XCTAssertEqual(intent(.navActivate(navigatorId: id, itemId: "nav:/apps/budget", newTab: true)), .navigate("/apps/budget", newTab: true))
        XCTAssertEqual(intent(.navActivate(navigatorId: id, itemId: "nav:/prs")), .navigate("/prs", newTab: false))
        XCTAssertEqual(
            intent(.navAction(navigatorId: id, actionId: HomeLogic.openStandaloneMenu, itemId: "nav:/apps/budget")),
            .openStandalone(slug: "budget")
        )
        XCTAssertEqual(
            intent(.navAction(navigatorId: id, actionId: HomeLogic.deleteAppMenu, itemId: "nav:/apps/budget")),
            .deleteApp(slug: "budget")
        )
        XCTAssertEqual(
            intent(.navAction(navigatorId: id, actionId: HomeLogic.openNewTabMenu, itemId: "nav:/http")),
            .navigate("/http", newTab: true)
        )
        XCTAssertEqual(intent(.navSearch(navigatorId: id, searchId: HomeLogic.searchId, value: "bud")), .search("bud"))

        // App-only menu actions on a tool row, and commands for other navigators, are ignored.
        XCTAssertNil(intent(.navAction(navigatorId: id, actionId: HomeLogic.deleteAppMenu, itemId: "nav:/http")))
        XCTAssertNil(intent(.navActivate(navigatorId: "chat", itemId: "nav:/mission")))
    }
}
