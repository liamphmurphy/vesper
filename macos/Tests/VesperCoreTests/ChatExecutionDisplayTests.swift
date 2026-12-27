import XCTest
import VesperClient
@testable import VesperCore

final class ChatExecutionDisplayTests: XCTestCase {
    func testNames() {
        let mac = API.HostNode(hostname: "m", id: "1", name: "This Mac", online: true, os: "darwin")
        let studio = API.HostNode(hostname: "s", id: "2", name: "Studio", online: false, os: "darwin")
        XCTAssertEqual(ChatExecutionDisplay.nodeName(nil), "This Mac")
        XCTAssertEqual(ChatExecutionDisplay.proposalTitle(mac), "Switch this chat to run on your Mac?")
        XCTAssertEqual(ChatExecutionDisplay.proposalTitle(studio), "Switch this chat to run on Studio?")
        XCTAssertEqual(ChatExecutionDisplay.liveApprovalTitle(persona: "Ada", node: mac), "Allow Ada to run this on your Mac?")
    }

    func testPill() {
        var exec = API.ChatExecution(
            approvalMode: .prompt, backend: .microvm, containedRunIds: [], hostNodes: [], hostRunIds: [], hostToolAllows: [],
            locked: false, spaceDefault: .microvm, waitingForHost: false)
        XCTAssertEqual(ChatExecutionDisplay.pill(for: exec), .init(label: "microVM", isHost: false, isContained: false, locked: false))

        exec.locked = true
        XCTAssertTrue(ChatExecutionDisplay.pill(for: exec).locked)

        exec.locked = false
        exec.backend = .host
        exec.override = .host
        exec.hostNode = API.HostNode(hostname: "m", id: "1", name: "This Mac", online: true, os: "darwin")
        XCTAssertEqual(ChatExecutionDisplay.pill(for: exec).label, "Host · This Mac")

        exec.approvalMode = .auto
        XCTAssertEqual(ChatExecutionDisplay.pill(for: exec).label, "Host · This Mac · Auto")

        exec.approvalMode = .yolo
        XCTAssertEqual(ChatExecutionDisplay.pill(for: exec).label, "Host · This Mac · Allow all")
    }

    func testContained() {
        let mac = API.HostNode(hostname: "m", id: "1", name: "This Mac", online: true, os: "darwin")
        XCTAssertEqual(ChatExecutionDisplay.labels(mac).containedProposalTitle, "Switch this chat to run sandboxed on your Mac?")
        XCTAssertEqual(ChatExecutionDisplay.labels(mac).runContainedButton, "Run sandboxed on this Mac")
        var exec = API.ChatExecution(
            approvalMode: .prompt, backend: .contained, containedRunIds: [], hostNodes: [], hostRunIds: [], hostToolAllows: [],
            locked: false, spaceDefault: .microvm, waitingForHost: false)
        exec.hostNode = mac
        let pill = ChatExecutionDisplay.pill(for: exec)
        XCTAssertEqual(pill.label, "Sandboxed · This Mac")
        XCTAssertTrue(pill.isHost && pill.isContained)
    }

    func testHostRun() {
        XCTAssertTrue(ccChatExecIsHostRun(runId: "ABC", hostRunIds: ["abc"]))
        XCTAssertFalse(ccChatExecIsHostRun(runId: nil, hostRunIds: ["abc"]))
    }

    func testHostCommandKind() {
        XCTAssertEqual(ccHostCommandKind(raw: "sudo"), .sudo)
    }
}
