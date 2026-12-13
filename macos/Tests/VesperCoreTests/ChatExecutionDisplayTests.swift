import XCTest
import VesperClient
@testable import VesperCore

final class ChatExecutionDisplayTests: XCTestCase {
    func testMarkerPrefixes() {
        XCTAssertEqual(ChatExecutionDisplay.marker(forSystemBody: "Switched to host · This Mac"), .host)
        XCTAssertEqual(ChatExecutionDisplay.marker(forSystemBody: "Switched to microVM"), .microvm)
        XCTAssertEqual(ChatExecutionDisplay.marker(forSystemBody: "Following the Space default (microVM)"), .microvm)
        XCTAssertEqual(ChatExecutionDisplay.marker(forSystemBody: "Host request refused · Space is locked"), .refused)
        XCTAssertEqual(ChatExecutionDisplay.marker(forSystemBody: "Ran in microVM instead · Mac offline"), .microvm)
        XCTAssertNil(ChatExecutionDisplay.marker(forSystemBody: "Run cancelled"))
        XCTAssertNil(ChatExecutionDisplay.marker(forSystemBody: "Handoff: Switched to host"))
    }

    func testNames() {
        let mac = API.HostNode(hostname: "m", id: "1", name: "This Mac", online: true, os: "darwin")
        let studio = API.HostNode(hostname: "s", id: "2", name: "Studio", online: false, os: "darwin")
        XCTAssertEqual(ChatExecutionDisplay.nodeName(nil), "This Mac")
        XCTAssertEqual(ChatExecutionDisplay.proposalTitle(mac), "Switch this chat to run on your Mac?")
        XCTAssertEqual(ChatExecutionDisplay.proposalTitle(studio), "Switch this chat to run on Studio?")
        XCTAssertEqual(ChatExecutionDisplay.runButtonLabel(studio), "Run on Studio")
        XCTAssertEqual(ChatExecutionDisplay.runButtonLabel(mac), "Run on this Mac")
        XCTAssertEqual(ChatExecutionDisplay.liveApprovalTitle(persona: "Ada", node: mac), "Allow Ada to run this on your Mac?")
    }

    func testPillAndMenu() {
        var exec = API.ChatExecution(
            approvalMode: .prompt, backend: .microvm, hostNodes: [], hostRunIds: [],
            locked: false, spaceDefault: .microvm, waitingForHost: false)
        XCTAssertEqual(ChatExecutionDisplay.pill(for: exec), .init(label: "microVM", isHost: false, locked: false))
        var menu = ChatExecutionDisplay.menuState(for: exec, spaceName: "Work")
        XCTAssertEqual(menu.microvmSubtitle, "Isolated VM · Space default")
        XCTAssertTrue(menu.hostEnabled)
        XCTAssertFalse(menu.showsUseSpaceDefault)
        XCTAssertFalse(menu.hostChecked)

        exec.locked = true
        XCTAssertTrue(ChatExecutionDisplay.pill(for: exec).locked)
        menu = ChatExecutionDisplay.menuState(for: exec, spaceName: "Work")
        XCTAssertFalse(menu.hostEnabled)
        XCTAssertEqual(menu.hostDisabledCaption, "Work never allows host")
        XCTAssertEqual(menu.microvmSubtitle, "Isolated VM · required here")
        XCTAssertTrue(menu.showsWhyLocked)

        exec.locked = false
        exec.backend = .host
        exec.override = .host
        exec.hostNode = API.HostNode(hostname: "m", id: "1", name: "This Mac", online: true, os: "darwin")
        XCTAssertEqual(ChatExecutionDisplay.pill(for: exec).label, "Host · This Mac")
        menu = ChatExecutionDisplay.menuState(for: exec, spaceName: "Work")
        XCTAssertTrue(menu.hostChecked)
        XCTAssertTrue(menu.showsUseSpaceDefault)
        XCTAssertEqual(menu.useSpaceDefaultTitle, "Use Space default (microVM)")
    }

    func testHostRun() {
        XCTAssertTrue(ChatExecutionDisplay.isHostRun(runId: "ABC", hostRunIds: ["abc"]))
        XCTAssertFalse(ChatExecutionDisplay.isHostRun(runId: nil, hostRunIds: ["abc"]))
    }
}
