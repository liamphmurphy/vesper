import XCTest
@testable import VesperCore

final class ChatTranscriptExportTests: XCTestCase {
    /// A client whose transport answers from `respond(path, query)`.
    private static func stubClient(
        _ respond: @escaping @Sendable (String, [String: String]) -> Any
    ) -> APIClient {
        APIClient(baseURL: URL(string: "http://localhost:8080")!, sessionToken: "tok") { request in
            let comps = URLComponents(url: request.url!, resolvingAgainstBaseURL: false)
            var query: [String: String] = [:]
            for item in comps?.queryItems ?? [] { query[item.name] = item.value ?? "" }
            let data = try JSONSerialization.data(withJSONObject: respond(request.url!.path, query))
            return (data, HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!)
        }
    }

    private static func eventJSON(_ seq: Int) -> [String: Any] {
        ["seq": seq, "type": "lifecycle", "payload": ["state": "activity"], "at": "2026-12-11T10:00:00Z"]
    }

    private static func messageJSON(_ seq: Int) -> [String: Any] {
        [
            "id": "m\(seq)", "seq": seq, "role": seq % 2 == 1 ? "user" : "assistant",
            "body_md": "body \(seq)", "created_at": "2026-12-11T10:00:0\(seq)Z",
        ]
    }

    func testLoadAllRunEventsWalksPastTheServerWindow() async throws {
        let client = Self.stubClient { _, query in
            let after = Int(query["after"] ?? "") ?? -1
            switch after {
            case 0: return ["events": (1...1000).map(Self.eventJSON)]
            case 1000: return ["events": [Self.eventJSON(1001), Self.eventJSON(1002)]]
            default: return ["events": []]
            }
        }
        let events = try await ChatExportLogic.loadAllRunEvents(runId: "run-1", client: client)
        XCTAssertEqual(events.count, 1002)
        XCTAssertEqual(events.first?.seq, 1)
        XCTAssertEqual(events.last?.seq, 1002)
    }

    func testLoadAllMessagesPagesBackThroughHistoryOldestFirst() async throws {
        let client = Self.stubClient { _, query in
            if query["before"] == "3" {
                return ["messages": [Self.messageJSON(1), Self.messageJSON(2)], "has_more": false]
            }
            return ["messages": [Self.messageJSON(3), Self.messageJSON(4)], "has_more": true]
        }
        let messages = try await ChatExportLogic.loadAllMessages(chatId: "chat-1", client: client)
        XCTAssertEqual(messages.map(\.seq), [1, 2, 3, 4])
    }

    func testDebugMarkdownCarriesThoughtsToolCallsAndTiming() {
        let session = API.ChatSession(
            agent: API.AgentRef(colorIndex: 0, handle: "judy", id: "agent-1", name: "Judy"),
            archived: false,
            createdAt: "2026-12-11T10:00:00Z",
            harness: .claudeCode,
            id: "chat-1",
            messageCount: 2,
            model: "opus",
            revision: 1,
            state: .idle,
            title: "Bug hunt",
            unread: 0,
            updatedAt: "2026-12-11T10:01:00Z"
        )
        let messages = [
            API.ChatMessage(bodyMd: "Why?", createdAt: "2026-12-11T10:00:00Z", id: "u1", role: .user, seq: 1),
            API.ChatMessage(bodyMd: "Because.", createdAt: "2026-12-11T10:00:10Z", id: "a1", role: .assistant, runId: "run-1", seq: 2),
        ]
        let events: [(runId: String, event: API.RunEvent)] = [
            ("run-1", API.RunEvent(at: "2026-12-11T10:00:01Z", payload: ["kind": .string("thinking"), "text": .string("Look at logs.")], seq: 1, type: .init(rawValue: "message"))),
            ("run-1", API.RunEvent(at: "2026-12-11T10:00:02Z", payload: ["id": .string("t1"), "tool": .string("Bash"), "input": .object(["command": .string("tail log")])], seq: 2, type: .init(rawValue: "tool_call"))),
            ("run-1", API.RunEvent(at: "2026-12-11T10:00:05Z", payload: ["id": .string("t1"), "output": .string("boom")], seq: 3, type: .init(rawValue: "tool_result"))),
        ]
        let md = ChatExportLogic.debugMarkdown(session: session, messages: messages, events: events, incompleteRunIds: ["run-2"])
        XCTAssertTrue(md.contains("# Bug hunt — debug transcript"))
        XCTAssertTrue(md.contains("> Look at logs."))
        XCTAssertTrue(md.contains("**Tool call** `Bash`"))
        XCTAssertTrue(md.contains("**Tool result** `Bash` ✓ · took 3.0s"))
        XCTAssertTrue(md.contains("replied 10.0s after the prompt"))
        XCTAssertTrue(md.contains("**Incomplete:**"))
    }
}
