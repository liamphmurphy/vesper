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
            approvalMode: .prompt, backend: .microvm, containedRunIds: [], hostNodes: [], hostRunIds: [], hostToolAllows: [],
            locked: false, spaceDefault: .microvm, waitingForHost: false)
        XCTAssertEqual(ChatExecutionDisplay.pill(for: exec), .init(label: "microVM", isHost: false, isContained: false, locked: false))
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

        exec.approvalMode = .yolo
        XCTAssertEqual(ChatExecutionDisplay.pill(for: exec).label, "Host · This Mac · Allow all")
    }

    func testContained() {
        XCTAssertEqual(ChatExecutionDisplay.marker(forSystemBody: "Switched to sandboxed host · This Mac"), .contained)
        let mac = API.HostNode(hostname: "m", id: "1", name: "This Mac", online: true, os: "darwin")
        XCTAssertEqual(ChatExecutionDisplay.containedProposalTitle(mac), "Switch this chat to run sandboxed on your Mac?")
        XCTAssertEqual(ChatExecutionDisplay.runContainedButtonLabel(mac), "Run sandboxed on this Mac")
        var exec = API.ChatExecution(
            approvalMode: .prompt, backend: .contained, containedRunIds: [], hostNodes: [], hostRunIds: [], hostToolAllows: [],
            locked: false, spaceDefault: .microvm, waitingForHost: false)
        exec.hostNode = mac
        let pill = ChatExecutionDisplay.pill(for: exec)
        XCTAssertEqual(pill.label, "Sandboxed · This Mac")
        XCTAssertTrue(pill.isHost && pill.isContained)
        let menu = ChatExecutionDisplay.menuState(for: exec, spaceName: "Work")
        XCTAssertTrue(menu.containedChecked)
        XCTAssertFalse(menu.hostChecked)
        XCTAssertTrue(menu.showsAllows)
        XCTAssertTrue(ChatExecutionDisplay.isContainedRun(runId: "ABC", containedRunIds: ["abc"]))
        XCTAssertFalse(ChatExecutionDisplay.isContainedRun(runId: nil, containedRunIds: ["abc"]))
    }

    func testHostRun() {
        XCTAssertTrue(ChatExecutionDisplay.isHostRun(runId: "ABC", hostRunIds: ["abc"]))
        XCTAssertFalse(ChatExecutionDisplay.isHostRun(runId: nil, hostRunIds: ["abc"]))
    }

    func testHostApprovalCardsAndRows() {
        XCTAssertEqual(ccHostCommandKind(raw: "sudo"), .sudo)
        let card = ccHostApprovalCard(kind: .install, persona: "Ada", allowLabel: "brew")
        XCTAssertEqual(card.badge, "INSTALLS SOFTWARE")
        XCTAssertNil(card.allowInChatTitle)
        let ord = ccHostApprovalCard(kind: .ordinary, persona: "Ada", allowLabel: "npm test")
        XCTAssertEqual(ord.allowInChatTitle, "Allow \u{201c}npm test\u{201d} in this chat")
        let row = ccHostApprovalResolvedRow(kind: .sudo, state: "denied", persona: "Ada", command: "sudo x")
        XCTAssertEqual(row?.trailing, "Ada was told to work without it")
        XCTAssertNil(ccHostApprovalResolvedRow(kind: .install, state: "denied", persona: "Ada", command: "x"))
    }

    func testAllowAllAndExplanation() throws {
        XCTAssertEqual(ccHostApprovalCard(kind: .ordinary, persona: "Ada", allowLabel: nil).allowAllTitle,
                       "Allow all in this chat")
        XCTAssertNil(ccHostApprovalCard(kind: .sudo, persona: "Ada", allowLabel: nil).allowAllTitle)

        func approval(_ extra: String) throws -> API.Approval {
            let json = """
            {"id":"00000000-0000-0000-0000-000000000001","run_id":"00000000-0000-0000-0000-000000000002",
             "agent":{"id":"00000000-0000-0000-0000-000000000003","name":"Judy","handle":"judy","color_index":0},
             "scope":"tests:run","action_summary":"Run on your Mac: rm -rf ~/Library/Caches/Homebrew",
             "action_detail":{"tool_name":"Bash","tool_input":{"command":"rm -rf ~/Library/Caches/Homebrew"}},
             "risk_summary":"Harness tool requested this exact input","state":"pending","brokered":false,
             "created_at":"2026-12-14T10:00:00Z"\(extra)}
            """
            return try JSONDecoder().decode(API.Approval.self, from: Data(json.utf8))
        }
        func explanation(_ a: API.Approval) -> CcHostExplanation? {
            ccHostApprovalExplanation(state: a.explanationState?.rawValue, explanation: a.explanation, model: a.explanationModel,
                                      persona: a.agent.name, agentNote: a.agentNote, riskFlags: (a.riskFlags ?? []).map(\.rawValue))
        }
        XCTAssertNil(explanation(try approval("")))
        let loading = try XCTUnwrap(explanation(try approval(
            #","risk_flags":["deletes_files","outside_project","irreversible"],"explanation_state":"pending","agent_note":"Free up space""#)))
        XCTAssertTrue(loading.loading)
        XCTAssertEqual(loading.flags.map(\.label), ["Deletes files", "Outside the project", "Can\u{2019}t be undone"])
        XCTAssertEqual(loading.flags.map(\.tone), [.danger, .caution, .danger])
        XCTAssertEqual(loading.agentNote, "Judy\u{2019}s own note: Free up space")
        let ready = try XCTUnwrap(explanation(try approval(
            #","explanation_state":"ready","explanation":"Deletes Homebrew's download cache.","explanation_model":"llama3.2""#)))
        XCTAssertEqual(ready.body, "Deletes Homebrew's download cache.")
        XCTAssertEqual(ready.source, "AI summary \u{00b7} llama3.2")
    }

    func testMenuAllowances() {
        let exec = API.ChatExecution(
            approvalMode: .prompt, backend: .host, containedRunIds: [], hostNodes: [], hostRunIds: [],
            hostToolAllows: [API.HostToolAllow(label: "npm test", program: "npm", subcommand: "test", tool: "Bash")],
            locked: false, spaceDefault: .microvm, waitingForHost: false)
        let menu = ChatExecutionDisplay.menuState(for: exec, spaceName: "Work")
        XCTAssertTrue(menu.showsAllows)
        XCTAssertEqual(menu.allows.map(\.label), ["npm test"])
        XCTAssertTrue(menu.showsRemoveAll)
    }
}
