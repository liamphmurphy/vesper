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
        XCTAssertEqual(AppsHomeLogic.legacyRedirectPath(for: "/apps/docs"), "/knowledge?kind=document")
        XCTAssertEqual(AppsHomeLogic.legacyRedirectPath(for: "/apps/slides"), "/knowledge?kind=deck")
        XCTAssertEqual(AppsHomeLogic.legacyRedirectPath(for: "/apps/designs"), "/knowledge?kind=design")
        XCTAssertEqual(AppsHomeLogic.legacyRedirectPath(for: "/sheets"), "/knowledge?kind=sheet")
        XCTAssertEqual(AppsHomeLogic.legacyRedirectPath(for: "/apps/sheets"), "/knowledge?kind=sheet")
        XCTAssertNil(AppsHomeLogic.legacyRedirectPath(for: "/apps/finance"))
        // The Custom Apps hub moved into Home's sidebar; old /apps links land on Home.
        XCTAssertEqual(AppsHomeLogic.legacyRedirectPath(for: "/apps"), "/home")
        XCTAssertEqual(NativeRouteRegistry.standard(debug: false).resolve("/apps")?.screen, .appsRedirect)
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

    func testToolEntriesAndToolRoutes() {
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
    }
}
