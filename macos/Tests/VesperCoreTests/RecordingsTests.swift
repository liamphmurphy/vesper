import XCTest
@testable import VesperCore

final class RecordingsTests: XCTestCase {
    // MARK: - RecordingsLogic

    func testFormatDuration() {
        XCTAssertEqual(RecordingsLogic.formatDuration(ms: -5_000), "00:00")
        XCTAssertEqual(RecordingsLogic.formatDuration(ms: 0), "00:00")
        XCTAssertEqual(RecordingsLogic.formatDuration(ms: 9_999), "00:09")
        XCTAssertEqual(RecordingsLogic.formatDuration(ms: 65_000), "01:05")
        XCTAssertEqual(RecordingsLogic.formatDuration(ms: 3_600_000), "1:00:00")
        XCTAssertEqual(RecordingsLogic.formatDuration(ms: 3_725_000), "1:02:05")
    }

    func testFormatTimestamp() {
        XCTAssertEqual(RecordingsLogic.formatTimestamp(ms: -100), "[00:00]")
        XCTAssertEqual(RecordingsLogic.formatTimestamp(ms: 0), "[00:00]")
        XCTAssertEqual(RecordingsLogic.formatTimestamp(ms: 65_000), "[01:05]")
        XCTAssertEqual(RecordingsLogic.formatTimestamp(ms: 3_665_000), "[61:05]")
    }

    func testUniqueSpeakersPreservesOrderAndDeduplicates() {
        let segments = [
            RecordingTranscriptSegment(id: "1", startMs: 0, endMs: 1_000, speaker: "Me", text: "Hi"),
            RecordingTranscriptSegment(id: "2", startMs: 1_000, endMs: 2_000, speaker: "  Remote  ", text: "Hello"),
            RecordingTranscriptSegment(id: "3", startMs: 2_000, endMs: 3_000, speaker: "Me", text: "Ready?"),
            RecordingTranscriptSegment(id: "4", startMs: 3_000, endMs: 4_000, speaker: "   ", text: "Pause"),
            RecordingTranscriptSegment(id: "5", startMs: 4_000, endMs: 5_000, speaker: "Julia", text: "Yes"),
        ]
        XCTAssertEqual(RecordingsLogic.uniqueSpeakers(in: segments), ["Me", "Remote", "Julia"])
        XCTAssertEqual(RecordingsLogic.uniqueSpeakers(in: []), [])
    }

    func testMergeTranscriptTextSortsAndFormats() {
        let segments = [
            RecordingTranscriptSegment(id: "b", startMs: 65_000, endMs: 70_000, speaker: "Remote", text: "Ship it tomorrow."),
            RecordingTranscriptSegment(id: "a", startMs: 5_000, endMs: 10_000, speaker: "Me", text: "Let's review the release."),
            RecordingTranscriptSegment(id: "empty", startMs: 12_000, endMs: 13_000, speaker: "Me", text: "   "),
            RecordingTranscriptSegment(id: "c", startMs: 125_000, endMs: 130_000, speaker: "", text: "Sounds good."),
        ]
        let merged = RecordingsLogic.mergeTranscriptText(segments: segments)
        XCTAssertEqual(
            merged,
            """
            [00:05] Me: Let's review the release.
            [01:05] Remote: Ship it tomorrow.
            [02:05] Speaker: Sounds good.
            """
        )
        XCTAssertEqual(RecordingsLogic.mergeTranscriptText(segments: []), "")
    }

    func testSummarizePromptIncludesMetadataAndTranscript() {
        let rec = MeetingRecording(
            id: "rec-123",
            title: "Architecture Sync",
            sourceKind: RecordingSourceKind.meeting.rawValue,
            durationMs: 185_000,
            segments: [
                RecordingTranscriptSegment(id: "s1", startMs: 0, endMs: 4_000, speaker: "Me", text: "Let's finalize the recorder API."),
                RecordingTranscriptSegment(id: "s2", startMs: 5_000, endMs: 9_000, speaker: "Julia", text: "I'll wire the sidebar route."),
            ]
        )
        let prompt = RecordingsLogic.summarizePrompt(for: rec)
        XCTAssertTrue(prompt.contains("Architecture Sync"))
        XCTAssertTrue(prompt.contains("rec-123"))
        XCTAssertTrue(prompt.contains("03:05"))
        XCTAssertTrue(prompt.contains("Me, Julia"))
        XCTAssertTrue(prompt.contains("[00:00] Me: Let's finalize the recorder API."))
        XCTAssertTrue(prompt.contains("[00:05] Julia: I'll wire the sidebar route."))
    }

    // MARK: - Codable Round-Trip (1:1 with Go JSON)

    func testMeetingRecordingCodableRoundTripAndDefaults() throws {
        let json = """
        {
          "recordings": [
            {
              "id": "11111111-1111-1111-1111-111111111111",
              "workspace_id": "22222222-2222-2222-2222-222222222222",
              "user_id": "33333333-3333-3333-3333-333333333333",
              "space_id": "44444444-4444-4444-4444-444444444444",
              "title": "Design Review",
              "source_kind": "meeting",
              "status": "ready",
              "duration_ms": 92000,
              "audio_blob_key": "recordings/ws/rec.m4a",
              "audio_mime": "audio/mp4",
              "audio_size": 1048576,
              "has_system_audio": true,
              "transcript_text": "[00:02] Me: Hello",
              "segments": [
                {
                  "id": "seg-1",
                  "start_ms": 2000,
                  "end_ms": 4500,
                  "speaker": "Me",
                  "text": "Hello"
                }
              ],
              "summary_md": "Discussed launch plan.",
              "action_items": [
                {
                  "id": "ai-1",
                  "text": "Send follow-up notes",
                  "owner": "Julia",
                  "done": false
                }
              ],
              "knowledge_page_path": "Meetings/2026-11-29 Design Review",
              "started_at": "2026-11-29T10:00:00Z",
              "ended_at": "2026-11-29T10:01:32Z",
              "created_at": "2026-11-29T10:00:00Z",
              "updated_at": "2026-11-29T10:02:00Z"
            },
            {
              "id": "minimal-rec"
            }
          ]
        }
        """.data(using: .utf8)!

        let list = try JSONDecoder().decode(RecordingListResponse.self, from: json)
        XCTAssertEqual(list.recordings.count, 2)

        let full = list.recordings[0]
        XCTAssertEqual(full.id, "11111111-1111-1111-1111-111111111111")
        XCTAssertEqual(full.spaceId, "44444444-4444-4444-4444-444444444444")
        XCTAssertEqual(full.parsedSourceKind, .meeting)
        XCTAssertEqual(full.parsedStatus, .ready)
        XCTAssertEqual(full.durationMs, 92_000)
        XCTAssertTrue(full.hasAudio)
        XCTAssertTrue(full.hasSystemAudio)
        XCTAssertEqual(full.segments.count, 1)
        XCTAssertEqual(full.segments[0].startMs, 2_000)
        XCTAssertEqual(full.actionItems.count, 1)
        XCTAssertEqual(full.actionItems[0].owner, "Julia")
        XCTAssertFalse(full.actionItems[0].done)
        XCTAssertEqual(full.knowledgePagePath, "Meetings/2026-11-29 Design Review")

        let encoded = try JSONEncoder().encode(full)
        let roundTripped = try JSONDecoder().decode(MeetingRecording.self, from: encoded)
        XCTAssertEqual(roundTripped, full)

        // Minimal payload uses defensive defaults
        let minimal = list.recordings[1]
        XCTAssertEqual(minimal.id, "minimal-rec")
        XCTAssertEqual(minimal.title, "Untitled Recording")
        XCTAssertEqual(minimal.segments, [])
        XCTAssertEqual(minimal.actionItems, [])
        XCTAssertFalse(minimal.hasAudio)
    }

    func testSearchHitAndExportKnowledgeResponseDecoding() throws {
        let searchJSON = """
        {
          "hits": [
            {
              "recording_id": "rec-1",
              "title": "D&D Session 14",
              "started_at": "2026-11-28T20:00:00Z",
              "snippet": "[14:20] DM: Roll for initiative.",
              "segment": {
                "id": "seg-99",
                "start_ms": 860000,
                "end_ms": 864000,
                "speaker": "DM",
                "text": "Roll for initiative."
              }
            }
          ]
        }
        """.data(using: .utf8)!

        let searchRes = try JSONDecoder().decode(RecordingSearchResponse.self, from: searchJSON)
        XCTAssertEqual(searchRes.hits.count, 1)
        let hit = searchRes.hits[0]
        XCTAssertEqual(hit.recordingId, "rec-1")
        XCTAssertEqual(hit.segment?.speaker, "DM")
        XCTAssertEqual(hit.segment?.startMs, 860_000)

        let reencodedHit = try JSONEncoder().encode(hit)
        XCTAssertEqual(try JSONDecoder().decode(RecordingSearchHit.self, from: reencodedHit), hit)

        let exportJSON = """
        {
          "recording": {
            "id": "rec-1",
            "title": "D&D Session 14",
            "knowledge_page_path": "Meetings/2026-11-28 D&D Session 14"
          },
          "page_id": "page-abc",
          "path": "Meetings/2026-11-28 D&D Session 14",
          "created": true
        }
        """.data(using: .utf8)!

        let exportRes = try JSONDecoder().decode(RecordingExportKnowledgeResponse.self, from: exportJSON)
        XCTAssertEqual(exportRes.pageId, "page-abc")
        XCTAssertEqual(exportRes.path, "Meetings/2026-11-28 D&D Session 14")
        XCTAssertTrue(exportRes.created)
        XCTAssertEqual(exportRes.recording.id, "rec-1")
    }

    // MARK: - API Request Builders

    func testRecordingsAPIRequestPathsAndMethods() throws {
        let listReq = RecordingsAPI.list(spaceId: "sp-1", sourceKind: "voice_memo", query: "roadmap", limit: 25)
        XCTAssertEqual(listReq.method, "GET")
        XCTAssertEqual(listReq.path, "/api/v1/recordings")
        XCTAssertEqual(listReq.query.first(where: { $0.name == "space_id" })?.value, "sp-1")
        XCTAssertEqual(listReq.query.first(where: { $0.name == "source_kind" })?.value, "voice_memo")
        XCTAssertEqual(listReq.query.first(where: { $0.name == "q" })?.value, "roadmap")
        XCTAssertEqual(listReq.query.first(where: { $0.name == "limit" })?.value, "25")

        let createReq = RecordingsAPI.create(title: "Standup", sourceKind: "meeting", spaceId: "sp-1", hasSystemAudio: true)
        XCTAssertEqual(createReq.method, "POST")
        XCTAssertEqual(createReq.path, "/api/v1/recordings")
        let (createBytes, createCT) = try XCTUnwrap(createReq.body).encode()
        XCTAssertEqual(createCT, "application/json")
        let createObj = try XCTUnwrap(JSONSerialization.jsonObject(with: createBytes) as? [String: Any])
        XCTAssertEqual(createObj["title"] as? String, "Standup")
        XCTAssertEqual(createObj["source_kind"] as? String, "meeting")
        XCTAssertEqual(createObj["has_system_audio"] as? Bool, true)

        let getReq = RecordingsAPI.get(id: "rec-42")
        XCTAssertEqual(getReq.method, "GET")
        XCTAssertEqual(getReq.path, "/api/v1/recordings/rec-42")

        let updateReq = RecordingsAPI.update(
            id: "rec-42",
            title: "Updated",
            status: "ready",
            durationMs: 12_000,
            summaryMd: "Summary",
            actionItems: [RecordingActionItem(id: "a1", text: "Follow up", owner: "Me", done: true)],
            speakerMap: ["Remote": "Julia"]
        )
        XCTAssertEqual(updateReq.method, "PATCH")
        XCTAssertEqual(updateReq.path, "/api/v1/recordings/rec-42")
        let (updateBytes, _) = try XCTUnwrap(updateReq.body).encode()
        let updateObj = try XCTUnwrap(JSONSerialization.jsonObject(with: updateBytes) as? [String: Any])
        XCTAssertEqual(updateObj["duration_ms"] as? Int, 12_000)
        XCTAssertEqual((updateObj["speaker_map"] as? [String: String])?["Remote"], "Julia")

        let deleteReq = RecordingsAPI.delete(id: "rec-42")
        XCTAssertEqual(deleteReq.method, "DELETE")
        XCTAssertEqual(deleteReq.path, "/api/v1/recordings/rec-42")
        XCTAssertEqual(try deleteReq.decoding.decode(Data()), APIEmpty())

        let appendReq = RecordingsAPI.appendSegments(
            id: "rec-42",
            segments: [RecordingTranscriptSegment(id: "s1", startMs: 0, endMs: 1_000, speaker: "Me", text: "Hi")],
            replace: true
        )
        XCTAssertEqual(appendReq.method, "POST")
        XCTAssertEqual(appendReq.path, "/api/v1/recordings/rec-42/segments")

        let searchReq = RecordingsAPI.search(query: "initiative", limit: 10)
        XCTAssertEqual(searchReq.method, "GET")
        XCTAssertEqual(searchReq.path, "/api/v1/recordings/search")
        XCTAssertEqual(searchReq.query.first(where: { $0.name == "q" })?.value, "initiative")
        XCTAssertEqual(searchReq.query.first(where: { $0.name == "limit" })?.value, "10")

        let exportReq = RecordingsAPI.exportToKnowledge(id: "rec-42", folder: "Meetings")
        XCTAssertEqual(exportReq.method, "POST")
        XCTAssertEqual(exportReq.path, "/api/v1/recordings/rec-42/export-knowledge")

        let base = URL(string: "http://127.0.0.1:8080")!
        XCTAssertEqual(
            RecordingsAPI.audioURL(baseURL: base, id: "rec-42").absoluteString,
            "http://127.0.0.1:8080/api/v1/recordings/rec-42/audio"
        )
    }
}
