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
        XCTAssertEqual(WispAPI.list.path, "/api/v1/wisps")
        XCTAssertEqual(WispAPI.list.query, [.init(name: "include_finished", value: "true")])
        let rows = try WispAPI.list.decoding.decode(try fixture("feed.json")).wisps
        XCTAssertEqual(rows.count, 2)

        XCTAssertEqual(rows[0].statusLabel, "Watching")
        XCTAssertEqual(rows[0].lifetimeLabel, "Standing")
        XCTAssertEqual(rows[0].lastSummary?.value, "Passed")
        XCTAssertEqual(rows[0].nextWakeAt?.value, "2026-12-20T13:00:00Z")
        XCTAssertEqual(rows[0].chatID, UUID(uuidString: "5d2e8f10-3a4b-4c6d-8e9f-0a1b2c3d4e5f"))
        XCTAssertFalse(rows[0].isFinished)

        XCTAssertTrue(rows[1].isFinished)
        XCTAssertEqual(rows[1].lifetimeLabel, "One-shot")
        XCTAssertNil(rows[1].lastSummary?.value)
    }

    /// The labels are the Rust core's, so a status only the Mac used to name now reads the same
    /// on the phone rather than "Status unavailable" or a raw word.
    func testStatusesTheOldPhoneCopyMissed() throws {
        var wisp = try WispAPI.list.decoding.decode(try fixture("feed.json")).wisps[0]
        wisp.status = "failed"
        XCTAssertEqual(wisp.statusLabel, "Failed")
        XCTAssertTrue(wisp.isFinished)
        wisp.status = "paused_needs_you"
        wisp.lastVerdict = .value("blocked")
        XCTAssertEqual(wisp.statusLabel, "Blocked")
        wisp.status = "running_worker"
        XCTAssertTrue(wisp.isChecking)
        XCTAssertEqual(WispVerdict.label("notify"), "Update")
        XCTAssertEqual(WispVerdict.label("brand_new"), "Brand New")
    }

    func testDraftRequestReusesItsKeyOnlyForTheSameErrand() throws {
        let original = try API.DraftWispBody.make(prompt: " Check CI\n", personaID: personaID,
                                                  timezone: "Europe/Dublin", retry: nil)
        let retry = try API.DraftWispBody.make(prompt: "Check CI", personaID: personaID,
                                               timezone: "America/New_York", retry: original)
        XCTAssertEqual(original, retry)
        let once = try API.DraftWispBody.make(prompt: "Check CI", personaID: personaID,
                                              timezone: "UTC", retry: original, oneShot: true)
        XCTAssertNotEqual(once.requestKey, original.requestKey)
        let edited = try API.DraftWispBody.make(prompt: "Check tests", personaID: personaID,
                                                timezone: "Europe/Dublin", retry: original)
        let otherPersona = try API.DraftWispBody.make(prompt: "Check CI", personaID: nil,
                                                      timezone: "Europe/Dublin", retry: original)
        XCTAssertNotEqual(edited.requestKey, original.requestKey)
        XCTAssertNotEqual(otherPersona.requestKey, original.requestKey)

        let request = WispAPI.draft(original)
        XCTAssertEqual(request.method, "POST")
        XCTAssertEqual(request.path, "/api/v1/wisps/draft")
        let (data, _) = try XCTUnwrap(request.body).encode()
        let body = try JSONDecoder().decode([String: JSONValue].self, from: data)
        XCTAssertEqual(Set(body.keys), ["prompt", "persona_id", "request_key", "timezone", "one_shot"])
        XCTAssertEqual(body["one_shot"], .bool(false))
        XCTAssertEqual(body["persona_id"], .string(personaID.uuidString))
        XCTAssertEqual(body["prompt"], .string("Check CI"))

        XCTAssertThrowsError(try API.DraftWispBody.make(prompt: "\n", personaID: nil, timezone: "UTC", retry: nil))
        XCTAssertThrowsError(try API.DraftWispBody.make(prompt: String(repeating: "x", count: 4001),
                                                        personaID: nil, timezone: "UTC", retry: nil))
        XCTAssertEqual(WispAPI.draftStatus(original.requestKey).method, "GET")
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
