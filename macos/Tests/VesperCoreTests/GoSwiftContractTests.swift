import Foundation
import XCTest
@testable import VesperCore

/// Decodes real Go HTTP responses and /events SSE frames captured by
/// `server/internal/httpapi/swift_contracts_test.go` into VesperCore's
/// hand-written Codable models and SSE parser.
final class GoSwiftContractTests: XCTestCase {
    private struct ContractBundle: Decodable {
        let endpoints: [String: JSONValue]
        let sseLines: [String]
        enum CodingKeys: String, CodingKey { case endpoints; case sseLines = "sse_lines" }
    }

    private func loadBundle() throws -> ContractBundle {
        let root = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
        let data = try Data(contentsOf: root.appendingPathComponent("testdata/contracts/swift-handrolled-api.json"))
        return try JSONDecoder().decode(ContractBundle.self, from: data)
    }

    private func decode<T: Decodable>(_ type: T.Type, _ key: String, from b: ContractBundle) throws -> T {
        let raw = try JSONEncoder().encode(try XCTUnwrap(b.endpoints[key], "missing \(key)"))
        return try JSONDecoder().decode(T.self, from: raw)
    }

    func testHandRolledEndpointsDecodeRealGoPayloads() throws {
        let b = try loadBundle()
        _ = try decode(WorkflowTriggersResponse.self, "automations_triggers", from: b)
        _ = try decode(CalendarSourceListResponse.self, "calendar_sources", from: b)
        XCTAssertFalse(try decode(CapabilityProfilesResponse.self, "capability_profiles", from: b).profiles.isEmpty)
        _ = try decode(CodeGraphReposResponse.self, "codegraph_repos", from: b)
        _ = try decode(DBConnectionsResponse.self, "db_studio_connections", from: b)
        XCTAssertFalse(try decode(DoctorReport.self, "doctor", from: b).checks.isEmpty)
        XCTAssertEqual(try decode(EvalSuitesResponse.self, "evals_suites", from: b).suites.first?.name, "Contract Suite")
        _ = try decode(KnowledgeFolderSyncsResponse.self, "folder_syncs", from: b)
        _ = try decode(HeartbeatDigestsResponse.self, "heartbeat_digests", from: b)
        XCTAssertEqual(try decode(KnowledgeBaseListResponse.self, "knowledge_bases", from: b).bases.first?.name, "Contract Base")
        _ = try decode(LocalModelsStatusResponse.self, "local_models_status", from: b)
        _ = try decode(MessagingBridgeConfigResponse.self, "messaging_bridge_config", from: b)
        _ = try decode(WorkbenchPRFeed.self, "pr_workbench_feed", from: b)
        XCTAssertEqual(try decode(RecordingListResponse.self, "recordings", from: b).recordings.first?.title, "Contract Standup")
        XCTAssertEqual(try decode(RetentionCardListResponse.self, "retention_cards", from: b).cards.count, 1)
        _ = try decode(SemanticSearchStatus.self, "search_status", from: b)
        XCTAssertEqual(try decode(SheetWorkbookListResponse.self, "sheets", from: b).workbooks.first?.title, "Contract Sheet")
        XCTAssertEqual(try decode(WarRoomSessionListResponse.self, "war_room_sessions", from: b).sessions.first?.title, "Contract Review")
    }

    func testSSEFramesDecodeRealGoEvents() throws {
        let b = try loadBundle()
        let events = b.sseLines.compactMap { SSE.event(fromLine: $0) }
        XCTAssertEqual(events.count, 3)
        let delta = try XCTUnwrap(events.first(where: { $0.type == "chat.delta" })?.chatDelta)
        XCTAssertEqual(delta.delta, "Hello ")
        XCTAssertEqual(delta.seq, 1)
        let runEvent = try XCTUnwrap(events.first(where: { $0.type == "run.event" })?.runEvent)
        XCTAssertEqual(runEvent.eventType, "tool_call")
        XCTAssertEqual(runEvent.payload["tool"], .string("read_file"))
        XCTAssertEqual(events.first(where: { $0.type == "chat.updated" })?.ids, ["00000000-0000-4000-8000-000000000001"])
    }
}
