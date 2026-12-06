import XCTest
@testable import VesperCore

final class AppsAndSetupLogicTests: XCTestCase {
    func testSlugifyAndValidateSlug() {
        XCTAssertEqual(AppsHomeLogic.slugify("  My Finance App! "), "my-finance-app")
        XCTAssertNil(AppsHomeLogic.validateSlug("finance-2026"))
        XCTAssertNotNil(AppsHomeLogic.validateSlug(""))
        XCTAssertNotNil(AppsHomeLogic.validateSlug("-bad"))
        XCTAssertNotNil(AppsHomeLogic.validateSlug("UpperCase"))
        XCTAssertEqual(AppsHomeLogic.validateSlug("slides"), "\"slides\" is a reserved Vesper route.")
        XCTAssertEqual(AppsHomeLogic.validateSlug("docs"), "\"docs\" is a reserved Vesper route.")
        XCTAssertEqual(AppsHomeLogic.validateSlug("sheets"), "\"sheets\" is a reserved Vesper route.")
        XCTAssertEqual(AppsHomeLogic.resolveIcon("bolt"), "bolt")
        XCTAssertEqual(AppsHomeLogic.resolveIcon("unknown"), "dashboard")
    }

    func testAppsRedirects() {
        XCTAssertEqual(AppsHomeLogic.knowledgeRedirectPath(for: "/apps/docs"), "/knowledge?kind=document")
        XCTAssertEqual(AppsHomeLogic.knowledgeRedirectPath(for: "/apps/slides"), "/knowledge?kind=deck")
        XCTAssertEqual(AppsHomeLogic.knowledgeRedirectPath(for: "/apps/designs"), "/knowledge?kind=design")
        XCTAssertEqual(AppsHomeLogic.knowledgeRedirectPath(for: "/sheets"), "/knowledge?kind=sheet")
        XCTAssertEqual(AppsHomeLogic.knowledgeRedirectPath(for: "/apps/sheets"), "/knowledge?kind=sheet")
        XCTAssertNil(AppsHomeLogic.knowledgeRedirectPath(for: "/apps/finance"))
    }

    func testLandingAndProfileSetupHelpers() {
        XCTAssertTrue(LandingLogic.needsProfileSetup(name: "Local user", email: "me@example.com"))
        XCTAssertTrue(LandingLogic.needsProfileSetup(name: "Liam", email: "me@localhost"))
        XCTAssertFalse(LandingLogic.needsProfileSetup(name: "Liam", email: "liam@example.com"))

        let onboarded = API.User(
            email: "liam@example.com",
            harnessConnected: true,
            id: "u1",
            initials: "LM",
            name: "Liam",
            onboardedAt: "2026-11-01T00:00:00Z",
            roleTitle: "Engineer"
        )
        XCTAssertFalse(LandingLogic.needsWizard(me: onboarded))
        XCTAssertEqual(
            LandingLogic.landingPath(me: onboarded, personas: [], defaultPersonaId: "p-default"),
            "/home"
        )
        XCTAssertEqual(
            LandingLogic.landingPath(me: onboarded, personas: [], defaultPersonaId: "p-default", preferChat: true),
            "/chat?new&persona=p-default"
        )

        let fresh = API.User(
            email: "me@localhost",
            harnessConnected: false,
            id: "u1",
            initials: "LU",
            name: "Local user",
            onboardedAt: nil,
            roleTitle: ""
        )
        XCTAssertTrue(LandingLogic.needsWizard(me: fresh))
        XCTAssertEqual(
            LandingLogic.landingPath(me: fresh, personas: [], defaultPersonaId: "p-default"),
            "/chat?new"
        )
    }

    func testAppsHomeNavModelAndCommands() {
        let app = API.CustomAppSummary(
            capabilities: [:],
            createdAt: "2026-11-20T00:00:00Z",
            currentSeq: 1,
            dbSizeBytes: 4096,
            description: "Track expenses",
            hasMcpServer: false,
            icon: "dollar",
            id: "a1",
            manifest: API.CustomAppManifest(entry: "index.tsx", toolScope: .appOnly),
            mcpTools: nil,
            mounts: nil,
            name: "Budget",
            slug: "budget",
            spaceId: nil,
            updatedAt: "2026-11-20T00:00:00Z"
        )
        let nav = AppsHomeLogic.navModel(apps: [app], devWorkspaceEnabled: true)
        XCTAssertEqual(nav.id, AppsHomeLogic.navId)
        XCTAssertEqual(nav.sections.map(\.id), ["your-apps", "tools", "starters"])
        XCTAssertEqual(nav.sections[0].items.map(\.id), ["app:budget"])
        XCTAssertEqual(nav.sections[0].items[0].contextMenu?.first?.id, AppsHomeLogic.openStandaloneMenu)
        XCTAssertEqual(nav.sections[1].items.last?.href, "/dev")

        let filtered = AppsHomeLogic.navModel(apps: [app], search: "http", devWorkspaceEnabled: false)
        XCTAssertEqual(filtered.sections.first(where: { $0.id == "tools" })?.items.map(\.href), ["/http"])

        let allToolHrefs = Set(AppsHomeLogic.toolEntries(devWorkspaceEnabled: false).map(\.href))
        XCTAssertFalse(allToolHrefs.contains("/sheets"), "Sheets lives in Knowledge, not Apps")
        for expected in ["/calendar", "/recorder", "/mail", "/evals"] {
            XCTAssertTrue(allToolHrefs.contains(expected), "missing tool entry \(expected)")
        }
        let registry = NativeRouteRegistry.standard(debug: false)
        XCTAssertEqual(registry.resolve("/sheets")?.screen, .appsRedirect)
        XCTAssertEqual(registry.resolve("/apps/sheets")?.screen, .appsRedirect)
        XCTAssertEqual(registry.resolve("/sheets/abc-123")?.screen, .sheetDetail)
        XCTAssertEqual(registry.resolve("/sheets/abc-123")?.screen.area, .knowledge)
        XCTAssertEqual(registry.resolve("/calendar")?.screen, .calendar)
        XCTAssertEqual(registry.resolve("/recorder")?.screen, .recorder)
        XCTAssertEqual(registry.resolve("/mail")?.screen, .mail)
        XCTAssertEqual(registry.resolve("/evals")?.screen, .evals)

        XCTAssertEqual(
            AppsHomeLogic.navAction(for: .navAction(navigatorId: AppsHomeLogic.navId, actionId: AppsHomeLogic.newAppAction)),
            .newApp(.blank)
        )
        XCTAssertEqual(
            AppsHomeLogic.navAction(for: .navActivate(navigatorId: AppsHomeLogic.navId, itemId: "app:budget", newTab: true)),
            .openPath("/apps/budget", newTab: true)
        )
        XCTAssertEqual(
            AppsHomeLogic.navAction(for: .navActivate(navigatorId: AppsHomeLogic.navId, itemId: "tool:/http", newTab: false)),
            .openPath("/http", newTab: false)
        )
        XCTAssertEqual(
            AppsHomeLogic.navAction(for: .navActivate(navigatorId: AppsHomeLogic.navId, itemId: "starter:ledger")),
            .newApp(.ledger)
        )
        XCTAssertEqual(
            AppsHomeLogic.navAction(for: .navAction(navigatorId: AppsHomeLogic.navId, actionId: AppsHomeLogic.openStandaloneMenu, itemId: "app:budget")),
            .openStandalone(slug: "budget")
        )
        XCTAssertEqual(
            AppsHomeLogic.navAction(for: .navAction(navigatorId: AppsHomeLogic.navId, actionId: AppsHomeLogic.deleteAppMenu, itemId: "app:budget")),
            .deleteApp(slug: "budget")
        )
        XCTAssertEqual(
            AppsHomeLogic.navAction(for: .navSearch(navigatorId: AppsHomeLogic.navId, searchId: AppsHomeLogic.searchId, value: "bud")),
            .search("bud")
        )
    }

    func testToolTiersAndProgressiveDisclosure() {
        let coreTools = AppsHomeLogic.toolEntries(devWorkspaceEnabled: true, includeSecondary: false)
        XCTAssertEqual(coreTools.map(\.href), ["/mission", "/calendar", "/mail", "/workflows"])
        XCTAssertTrue(coreTools.allSatisfy { $0.tier == .core })

        let secondaryWithoutDev = AppsHomeLogic.secondaryToolEntries(devWorkspaceEnabled: false)
        XCTAssertTrue(secondaryWithoutDev.allSatisfy { $0.tier == .secondary })
        XCTAssertFalse(secondaryWithoutDev.contains(where: { $0.href == "/mission" }))
        XCTAssertFalse(secondaryWithoutDev.contains(where: { $0.href == "/dev" }))
        XCTAssertTrue(secondaryWithoutDev.contains(where: { $0.href == "/war-room" }))
        XCTAssertTrue(secondaryWithoutDev.contains(where: { $0.href == "/http" }))

        let secondaryWithDev = AppsHomeLogic.secondaryToolEntries(devWorkspaceEnabled: true)
        XCTAssertTrue(secondaryWithDev.contains(where: { $0.href == "/dev" && $0.tier == .secondary }))

        // Default hidden state returns no secondary tools.
        XCTAssertTrue(
            AppsHomeLogic.visibleSecondaryTools(devWorkspaceEnabled: true, showAllSecondary: false).isEmpty
        )
        // Per-tool opt-in returns only matching secondary tools.
        let optedIn = AppsHomeLogic.visibleSecondaryTools(
            devWorkspaceEnabled: false,
            showAllSecondary: false,
            optedInHrefs: ["/prs", "/http", "/mission", "/dev"]
        )
        XCTAssertEqual(optedIn.map(\.href), ["/prs", "/http"])
        // Full opt-in returns all secondary tools.
        let allVisible = AppsHomeLogic.visibleSecondaryTools(
            devWorkspaceEnabled: true,
            showAllSecondary: true
        )
        XCTAssertEqual(allVisible.count, secondaryWithDev.count)

        // Encode/decode pinned href helpers round-trip cleanly.
        let encoded = AppsHomeLogic.encodePinnedToolHrefs(["/prs", " /war-room ", ""])
        XCTAssertEqual(encoded, "/prs,/war-room")
        XCTAssertEqual(AppsHomeLogic.decodePinnedToolHrefs(encoded), ["/prs", "/war-room"])
        XCTAssertTrue(AppsHomeLogic.decodePinnedToolHrefs(" , ").isEmpty)

        // Apps sidebar progressive disclosure: collapsed secondary section when showSecondaryTools == false.
        let hiddenNav = AppsHomeLogic.navModel(apps: [], devWorkspaceEnabled: true, showSecondaryTools: false)
        XCTAssertEqual(hiddenNav.sections.map(\.id), ["your-apps", "tools", "secondary-tools", "starters"])
        XCTAssertEqual(hiddenNav.sections[1].items.map(\.href), ["/mission", "/calendar", "/mail", "/workflows"])
        XCTAssertEqual(hiddenNav.sections[2].collapsible, true)
        XCTAssertEqual(hiddenNav.sections[2].collapsed, true)
        XCTAssertTrue(hiddenNav.sections[2].items.contains(where: { $0.href == "/dev" }))

        // Search bypasses progressive disclosure and finds secondary tools directly in "tools".
        let searchBypassNav = AppsHomeLogic.navModel(
            apps: [],
            search: "http",
            devWorkspaceEnabled: false,
            showSecondaryTools: false
        )
        XCTAssertEqual(searchBypassNav.sections.first(where: { $0.id == "tools" })?.items.map(\.href), ["/http"])
        XCTAssertNil(searchBypassNav.sections.first(where: { $0.id == "secondary-tools" }))
    }
}
