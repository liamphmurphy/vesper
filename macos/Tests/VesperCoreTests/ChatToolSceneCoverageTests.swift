import Foundation
import XCTest
@testable import VesperCore

/// Every tool a chat can call is pictured by a scene of its own rather than the generic
/// "working on it" one. `protocol/activity-scenes/chat-tools.json` is the server's chat and
/// Space Coordinator MCP surface, kept current by `TestChatToolsFixture` in
/// `server/internal/agentapi`, so a new server tool fails here until `statusOf` maps it.
final class ChatToolSceneCoverageTests: XCTestCase {
    private static let fixtureURL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()
        .deletingLastPathComponent()
        .deletingLastPathComponent()
        .deletingLastPathComponent()
        .appendingPathComponent("protocol/activity-scenes/chat-tools.json")

    /// Bookkeeping that isn't work the person would want pictured.
    private static let unpictured: Set<String> = ["whoami", "set_chat_title"]

    private func chatTools() throws -> [String] {
        struct Fixture: Decodable { var tools: [String] }
        return try JSONDecoder().decode(Fixture.self, from: Data(contentsOf: Self.fixtureURL)).tools
    }

    func testEveryChatToolHasASceneOfItsOwn() throws {
        let tools = try chatTools()
        XCTAssertGreaterThan(tools.count, 100, "parsed only \(tools.count) chat tools")
        XCTAssertTrue(Self.unpictured.isSubset(of: tools), "unpictured lists a tool chats no longer have")

        var generic: [String] = []
        for tool in tools where !Self.unpictured.contains(tool) {
            // Claude Code prefixes Vesper's tools; the server hands Codex and Antigravity calls over bare.
            let claude = ChatTurnActivity.statusOf(tool: "mcp__vesper__\(tool)", input: .object([:]))
            let bare = ChatTurnActivity.statusOf(tool: tool, input: .object([:]))
            XCTAssertEqual(claude, bare, "\(tool) reads differently across harnesses")
            XCTAssertFalse(claude.phrase.isEmpty, "\(tool) has no phrase")
            if claude.kind == .thinking { generic.append(tool) }
        }
        XCTAssertEqual(generic, [], "give these tools a scene in ChatTurnActivity.statusOf")
    }

    func testToolsTheNativePortDroppedGetTheirScenesBack() {
        let cases: [(String, ActivitySceneKind)] = [
            ("code_grep", .searchingCode),
            ("code_symbols", .searchingCode),
            ("list_pages", .wiki),
            ("query_base", .wiki),
            ("list_saved_links", .savedLinks),
            ("search_library", .library),
            ("list_inbox", .inbox),
            ("create_scheduled_task", .schedule),
            ("create_space", .space),
            ("list_custom_apps", .customApp),
            ("db_run_readonly_query", .database),
            ("http_run_request", .http),
            ("search_repositories", .repoSearch),
            ("use_repository", .repoAttach),
            ("propose_persona", .persona),
            ("sheet_import_file", .financeSort),
            ("set_plan", .nextStep),
        ]
        for (tool, kind) in cases {
            XCTAssertEqual(ChatTurnActivity.statusOf(tool: "mcp__vesper__\(tool)", input: .object([:])).kind, kind, tool)
        }
    }

    func testFeatureToolsPlayTheirOwnScenes() {
        let cases: [(String, ActivitySceneKind)] = [
            ("mail_read_thread", .mail),
            ("mail_propose_draft", .mail),
            ("sheet_read", .sheets),
            ("sheet_propose_edits", .sheets),
            ("list_calendar_events", .calendar),
            ("create_reminder", .calendar),
            ("save_place", .calendar),
            ("read_recording", .meeting),
            ("extract_meeting_commitments", .meeting),
            ("browser_observe", .copilot),
            ("browser_act", .copilot),
            ("recall_context", .recall),
            ("search_workspace", .recall),
            ("start_war_room", .warRoom),
            ("record_decision_outcome", .warRoom),
            ("run_eval", .eval),
            ("compare_eval_runs", .eval),
            ("create_reader_annotation", .reader),
            ("propose_skill", .skills),
            ("trigger_skill_mining", .skills),
            // Neighbours that keep the scenes that already fit them.
            ("sheet_add_chart", .chart),
            ("sheet_import_file", .financeSort),
            ("create_retention_cards", .learning),
            ("browser_snapshot", .webPage),
        ]
        for (tool, kind) in cases {
            XCTAssertEqual(ChatTurnActivity.statusOf(tool: "mcp__vesper__\(tool)", input: .object([:])).kind, kind, tool)
        }
    }

    func testGitHubConnectorToolsGetTheGitHubScenes() {
        func kind(_ tool: String) -> ActivitySceneKind {
            ChatTurnActivity.statusOf(tool: tool, input: .object([:])).kind
        }
        XCTAssertEqual(kind("mcp__github__create_pull_request"), .pullRequest)
        XCTAssertEqual(kind("mcp__github__merge_pull_request"), .pullRequest)
        XCTAssertEqual(kind("mcp__github__list_issues"), .github)
        XCTAssertEqual(kind("mcp__github__pull_request_read"), .github)
        XCTAssertEqual(kind("mcp__linear__list_issues"), .connector)
        XCTAssertEqual(kind("mcp__vesper_secrets__http_request"), .secret)
    }
}
