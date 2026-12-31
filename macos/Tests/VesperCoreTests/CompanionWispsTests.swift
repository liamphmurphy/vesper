import XCTest
@testable import VesperCore

/// The iPhone companion's Wisps against `protocol/wisps`, the fixtures the server's own types
/// round-trip (`wisp_protocol_fixtures_are_the_server_shape` in vesper-runner-runs).
final class CompanionWispsTests: XCTestCase {
    private static let fixtures = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent()
        .appendingPathComponent("protocol/wisps")

    private func fixture(_ name: String) throws -> Data {
        try Data(contentsOf: Self.fixtures.appendingPathComponent(name))
    }

    private let personaID = UUID(uuidString: "1E2D3C4B-5A69-4788-9A6B-5C4D3E2F1A0B")!

    func testFeedDecodesAndReadsLikeTheMac() throws {
        XCTAssertEqual(WispAPI.list.path, "/api/v1/persona-tasks")
        XCTAssertEqual(WispAPI.list.query, [.init(name: "include_finished", value: "true")])
        let rows = try WispAPI.list.decoding.decode(try fixture("feed.json")).tasks
        XCTAssertEqual(rows.count, 2)

        XCTAssertEqual(rows[0].statusLabel, "Watching")
        XCTAssertEqual(rows[0].lifetimeLabel, "Standing")
        XCTAssertEqual(rows[0].lastSummary?.value, "Passed")
        XCTAssertEqual(rows[0].nextWakeAt?.value, "2026-12-20T13:00:00Z")
        let chatID = UUID(uuidString: "5d2e8f10-3a4b-4c6d-8e9f-0a1b2c3d4e5f")
        XCTAssertEqual(rows[0].chatID, chatID)
        XCTAssertEqual(rows[0].streamOrChatID, chatID)
        XCTAssertFalse(rows[0].isFinished)

        var linked = rows[0]
        let streamID = UUID(uuidString: "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee")!
        linked.parentStreamChatId = .value(streamID.uuidString)
        XCTAssertEqual(linked.streamOrChatID, streamID)

        XCTAssertTrue(rows[1].isFinished)
        XCTAssertEqual(rows[1].lifetimeLabel, "One-shot")
        XCTAssertEqual(wpLifetimeLabel(lifetime: "unknown"), "Task")
        XCTAssertNil(rows[1].lastSummary?.value)
    }

    /// The labels are the Rust core's, so a status only the Mac used to name now reads the same
    /// on the phone rather than "Status unavailable" or a raw word.
    func testStatusesTheOldPhoneCopyMissed() throws {
        var task: PersonaTask = try WispAPI.list.decoding.decode(try fixture("feed.json")).tasks[0]
        task.status = "failed"
        XCTAssertEqual(task.statusLabel, "Failed")
        XCTAssertTrue(task.isFinished)
        task.status = "paused_needs_you"
        task.lastVerdict = .value("blocked")
        XCTAssertEqual(task.statusLabel, "Blocked")
        task.status = "running_worker"
        XCTAssertTrue(task.isChecking)
        XCTAssertEqual(WispVerdict.label("notify"), "Update")
        XCTAssertEqual(WispVerdict.label("brand_new"), "Brand New")
    }

    func testDraftRequestReusesItsKeyOnlyForTheSameErrand() throws {
        let original = try API.DraftPersonaTaskBody.make(prompt: " Check CI\n", personaID: personaID,
                                                         timezone: "Europe/Dublin", retry: nil)
        let retry = try API.DraftPersonaTaskBody.make(prompt: "Check CI", personaID: personaID,
                                                      timezone: "America/New_York", retry: original)
        XCTAssertEqual(original, retry)
        let once = try API.DraftPersonaTaskBody.make(prompt: "Check CI", personaID: personaID,
                                                     timezone: "UTC", retry: original, oneShot: true)
        XCTAssertNotEqual(once.requestKey, original.requestKey)
        let edited = try API.DraftPersonaTaskBody.make(prompt: "Check tests", personaID: personaID,
                                                       timezone: "Europe/Dublin", retry: original)
        let otherPersona = try API.DraftPersonaTaskBody.make(prompt: "Check CI", personaID: nil,
                                                             timezone: "Europe/Dublin", retry: original)
        XCTAssertNotEqual(edited.requestKey, original.requestKey)
        XCTAssertNotEqual(otherPersona.requestKey, original.requestKey)

        let request = WispAPI.draft(original)
        XCTAssertEqual(request.method, "POST")
        XCTAssertEqual(request.path, "/api/v1/persona-tasks/draft")
        let (data, _) = try XCTUnwrap(request.body).encode()
        let body = try JSONDecoder().decode([String: JSONValue].self, from: data)
        XCTAssertEqual(Set(body.keys), ["prompt", "persona_id", "request_key", "timezone", "one_shot"])
        XCTAssertEqual(body["one_shot"], .bool(false))
        XCTAssertEqual(body["persona_id"], .string(personaID.uuidString))
        XCTAssertEqual(body["prompt"], .string("Check CI"))

        XCTAssertThrowsError(try API.DraftPersonaTaskBody.make(prompt: "\n", personaID: nil, timezone: "UTC", retry: nil))
        XCTAssertThrowsError(try API.DraftPersonaTaskBody.make(prompt: String(repeating: "x", count: 4001),
                                                               personaID: nil, timezone: "UTC", retry: nil))
        let statusReq = WispAPI.draftStatus(original.requestKey)
        XCTAssertEqual(statusReq.method, "GET")
        XCTAssertEqual(statusReq.path, "/api/v1/persona-tasks/drafts/\(original.requestKey)")
    }

    func testReviewAndRelease() throws {
        let chatID = "5d2e8f10-3a4b-4c6d-8e9f-0a1b2c3d4e5f"
        let lookup = WispAPI.chatGoal(chatID)
        XCTAssertEqual(lookup.path, "/api/v1/chats/\(chatID)/goal")
        let bundle = try lookup.decoding.decode(try fixture("chat-goal.json"))
        let reviewed = try XCTUnwrap(bundle.proposals.first)
        XCTAssertEqual(reviewed.policy, "On failure")
        XCTAssertFalse(bundle.hasAccepted(reviewed))

        let release = try WispAPI.release(reviewed)
        XCTAssertEqual(release.method, "POST")
        XCTAssertEqual(release.path, "/api/v1/chats/\(chatID)/goals")
        let (encoded, _) = try XCTUnwrap(release.body).encode()
        let body = try JSONDecoder().decode([String: JSONValue].self, from: encoded)
        XCTAssertEqual(body["proposal_id"], .string(reviewed.id))
        XCTAssertEqual(body["verifier_persona_id"], .string("1e2d3c4b-5a69-4788-9a6b-5c4d3e2f1a0b"))
        XCTAssertEqual(body["notify_policy"], reviewed.draftContract["notify_policy"])
        XCTAssertEqual(body["wake_sources"], reviewed.draftContract["wake_sources"])
        XCTAssertNil(body["verifier"])
        XCTAssertEqual(body["original_prompt"], .string("Inspect builds"))

        var accepted = reviewed
        accepted.status = "accepted"
        XCTAssertThrowsError(try WispAPI.release(accepted))
        var after = bundle
        after.proposals = [accepted]
        XCTAssertTrue(after.hasAccepted(reviewed))

        var oneShotPersonaTask = reviewed
        oneShotPersonaTask.draftContract["lifetime"] = .string("bounded")
        oneShotPersonaTask.draftContract["surface"] = .string("persona_task")
        oneShotPersonaTask.draftContract["wake_sources"] = .array([])
        oneShotPersonaTask.draftContract["budget_period"] = .string("total")
        XCTAssertNoThrow(try WispAPI.release(oneShotPersonaTask))

        var incomplete = reviewed
        incomplete.draftContract["notify_policy"] = .string("")
        XCTAssertThrowsError(try WispAPI.release(incomplete))
    }

    func testDetailSkipsRewoundChecks() throws {
        let detail = try WispAPI.chatGoal("chat").decoding.decode(try fixture("chat-goal.json"))
        XCTAssertEqual(detail.latestCheck?.verdict.summary, "Check passed")
        XCTAssertEqual(detail.latestCheck?.wakeVerdict.rawValue, "quiet")
        XCTAssertEqual(detail.wakeSources?.first?.nextWakeAt?.value, "2026-12-20T10:00:00Z")
    }
}
