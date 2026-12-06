import XCTest
@testable import VesperCore

final class CompanionPolishLogicTests: XCTestCase {
    func testConnectionBannerHidesWhenHealthyOrUnpairedAndShowsConnectingOrUnreachable() {
        let endpoint = URL(string: "https://mac.local:8443")!

        XCTAssertEqual(
            CompanionConnectionBannerLogic.banner(for: .unpaired, hostName: "Liam's Mac"),
            .hidden
        )
        XCTAssertEqual(
            CompanionConnectionBannerLogic.banner(for: .connected(.lan, endpoint), hostName: "Liam's Mac"),
            .hidden
        )
        XCTAssertEqual(
            CompanionConnectionBannerLogic.banner(for: .connected(.tailscale, endpoint), hostName: "Liam's Mac"),
            .hidden
        )
        XCTAssertEqual(
            CompanionConnectionBannerLogic.banner(for: .connecting, hostName: "Liam's Mac"),
            .connecting(hostName: "Liam's Mac")
        )
        XCTAssertEqual(
            CompanionConnectionBannerLogic.banner(for: .connecting, hostName: "   "),
            .connecting(hostName: "Mac")
        )
        XCTAssertEqual(
            CompanionConnectionBannerLogic.banner(for: .unreachable("Mac is asleep"), hostName: "Liam's Mac"),
            .unreachable(message: "Mac is asleep")
        )
    }

    func testConnectionSummaryReflectsTransportAndHost() {
        let endpoint = URL(string: "https://mac.tailnet.ts.net:8443")!

        let lan = CompanionConnectionBannerLogic.summary(for: .connected(.lan, endpoint), hostName: "Studio")
        XCTAssertEqual(lan.label, "Studio · Local Wi-Fi")
        XCTAssertEqual(lan.tone, .connectedLAN)

        let ts = CompanionConnectionBannerLogic.summary(for: .connected(.tailscale, endpoint), hostName: "Studio")
        XCTAssertEqual(ts.label, "Studio · Tailscale")
        XCTAssertEqual(ts.tone, .connectedTailscale)

        let connecting = CompanionConnectionBannerLogic.summary(for: .connecting, hostName: "Studio")
        XCTAssertEqual(connecting.tone, .connecting)

        let offline = CompanionConnectionBannerLogic.summary(for: .unreachable("No route"), hostName: "Studio")
        XCTAssertEqual(offline.label, "Offline")
        XCTAssertEqual(offline.tone, .offline)
    }

    func testCompanionRouteLogicRoutesSpacesAndExistingTargets() {
        let id = "0f9a3c1e-2b4d-4e6f-8a1b-3c5d7e9f1a2b"

        XCTAssertEqual(CompanionRouteLogic.destination(forPath: "/spaces"), .spaces)
        XCTAssertEqual(CompanionRouteLogic.destination(forPath: "/spaces/\(id)"), .space(id: id))
        XCTAssertEqual(CompanionRouteLogic.destination(forPath: "/calendar"), .calendar)
        XCTAssertEqual(CompanionRouteLogic.destination(forPath: "/maps"), .maps)
        XCTAssertEqual(CompanionRouteLogic.destination(forPath: "/inbox"), .inbox)
        XCTAssertEqual(CompanionRouteLogic.destination(forPath: "/voice-triage"), .voiceTriage)
        XCTAssertEqual(CompanionRouteLogic.destination(forPath: "/mission"), .mission)
        XCTAssertEqual(CompanionRouteLogic.destination(forPath: "/chat/\(id)"), .chat(id: id))
        XCTAssertEqual(CompanionRouteLogic.destination(forPath: "/knowledge/\(id)"), .knowledge(id: id))
        XCTAssertEqual(CompanionRouteLogic.destination(forPath: "/runs/\(id)"), .run(id: id))
        XCTAssertEqual(CompanionRouteLogic.destination(forPath: "/tickets/PAY-42"), .activityWork)
        XCTAssertEqual(CompanionRouteLogic.destination(forPath: "/epics/\(id)"), .activityWork)
        XCTAssertNil(CompanionRouteLogic.destination(forPath: "/settings"))
        XCTAssertNil(CompanionRouteLogic.destination(forPath: "/spaces/\(id)/extra"))
    }
}
