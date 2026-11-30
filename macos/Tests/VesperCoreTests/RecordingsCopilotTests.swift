import XCTest
@testable import VesperCore

final class RecordingsCopilotTests: XCTestCase {
    // MARK: - MeetingRecording Co-Pilot Fields & Defaults

    func testMeetingRecordingCopilotFieldsDecodingAndDefaults() throws {
        let fullJSON = """
        {
          "id": "rec-copilot-1",
          "title": "Q4 Architecture Review",
          "source_kind": "meeting",
          "status": "ready",
          "duration_ms": 1800000,
          "has_system_audio": true,
          "notes_md": "- Confirm migration window\\n- [ ] Share rollout doc",
          "copilot_context": [
            {
              "id": "hint-1",
              "source_kind": "page",
              "source_id": "page-99",
              "title": "Postgres Migration Runbook",
              "snippet": "Zero-downtime cutover checklist.",
              "citation": "[[Ops/Postgres Migration Runbook]]",
              "score": 0.91,
              "query": "migration window",
              "captured_at": "2026-11-30T10:05:00Z",
              "untrusted": false
            },
            {
              "id": "hint-2",
              "source_kind": "mail",
              "source_id": "mail-42",
              "title": "Re: Vendor SLA",
              "snippet": "External vendor proposed Friday cutover.",
              "citation": "Mail: Re: Vendor SLA",
              "score": 0.84,
              "captured_at": "2026-11-30T10:06:00Z",
              "untrusted": true
            }
          ],
          "attendees": [
            { "name": "Julia Chen", "email": "julia@example.com", "status": "accepted" },
            { "name": "Alex Park", "email": "alex@example.com", "status": "tentative" }
          ],
          "diarization_status": "matched",
          "speaker_map": {
            "Speaker 1": "Julia Chen",
            "Speaker 2": "Alex Park"
          },
          "auto_detected": true,
          "calendar_event_id": "cal-evt-7"
        }
        """.data(using: .utf8)!

        let rec = try JSONDecoder().decode(MeetingRecording.self, from: fullJSON)
        XCTAssertEqual(rec.id, "rec-copilot-1")
        XCTAssertEqual(rec.notesMd, "- Confirm migration window\n- [ ] Share rollout doc")
        XCTAssertEqual(rec.copilotContext.count, 2)
        XCTAssertEqual(rec.copilotContext[0].sourceKind, "page")
        XCTAssertEqual(rec.copilotContext[0].citation, "[[Ops/Postgres Migration Runbook]]")
        XCTAssertFalse(rec.copilotContext[0].untrusted)
        XCTAssertEqual(rec.copilotContext[1].sourceKind, "mail")
        XCTAssertTrue(rec.copilotContext[1].untrusted)
        XCTAssertEqual(rec.attendees.count, 2)
        XCTAssertEqual(rec.attendees[0].name, "Julia Chen")
        XCTAssertEqual(rec.attendees[0].email, "julia@example.com")
        XCTAssertEqual(rec.diarizationStatus, "matched")
        XCTAssertEqual(rec.speakerMap["Speaker 1"], "Julia Chen")
        XCTAssertEqual(rec.speakerMap["Speaker 2"], "Alex Park")
        XCTAssertTrue(rec.autoDetected)
        XCTAssertEqual(rec.calendarEventId, "cal-evt-7")

        let roundTripped = try JSONDecoder().decode(MeetingRecording.self, from: JSONEncoder().encode(rec))
        XCTAssertEqual(roundTripped, rec)

        // Minimal payload uses safe defaults for all new fields
        let minimalJSON = #"{"id": "rec-min"}"#.data(using: .utf8)!
        let minimal = try JSONDecoder().decode(MeetingRecording.self, from: minimalJSON)
        XCTAssertEqual(minimal.notesMd, "")
        XCTAssertEqual(minimal.copilotContext, [])
        XCTAssertEqual(minimal.attendees, [])
        XCTAssertEqual(minimal.diarizationStatus, "none")
        XCTAssertEqual(minimal.speakerMap, [:])
        XCTAssertFalse(minimal.autoDetected)
    }

    // MARK: - LiveCopilotResult & RecordingCopilotHint

    func testLiveCopilotResultDecoding() throws {
        let json = """
        {
          "recording_id": "rec-1",
          "query": "release schedule",
          "fresh_hints": [
            {
              "id": "h-fresh",
              "source_kind": "calendar",
              "source_id": "evt-1",
              "title": "Release Freeze",
              "snippet": "Dec 4 17:00 UTC",
              "citation": "Calendar: Release Freeze (Work)",
              "score": 0.98,
              "query": "release schedule",
              "captured_at": "2026-11-30T11:00:00Z"
            }
          ],
          "hints": [
            {
              "id": "h-fresh",
              "source_kind": "calendar",
              "source_id": "evt-1",
              "title": "Release Freeze",
              "snippet": "Dec 4 17:00 UTC",
              "citation": "Calendar: Release Freeze (Work)",
              "score": 0.98,
              "captured_at": "2026-11-30T11:00:00Z"
            }
          ],
          "captured_at": "2026-11-30T11:00:00Z"
        }
        """.data(using: .utf8)!

        let res = try JSONDecoder().decode(LiveCopilotResult.self, from: json)
        XCTAssertEqual(res.recordingId, "rec-1")
        XCTAssertEqual(res.query, "release schedule")
        XCTAssertEqual(res.freshHints.count, 1)
        XCTAssertEqual(res.hints.count, 1)
        XCTAssertEqual(res.freshHints[0].sourceKind, "calendar")
        XCTAssertFalse(res.freshHints[0].untrusted)
    }

    // MARK: - SpeakerVoiceprint & MatchSpeakersResult

    func testSpeakerVoiceprintAndMatchSpeakersResultDecoding() throws {
        let vpJSON = """
        {
          "voiceprints": [
            {
              "id": "vp-1",
              "workspace_id": "ws-1",
              "user_id": "u-1",
              "speaker_name": "Julia Chen",
              "email": "julia@example.com",
              "embedding": [0.1, 0.2, 0.3, 0.4],
              "sample_count": 3,
              "created_at": "2026-11-28T09:00:00Z",
              "updated_at": "2026-11-30T09:00:00Z"
            }
          ]
        }
        """.data(using: .utf8)!

        let vpList = try JSONDecoder().decode(SpeakerVoiceprintListResponse.self, from: vpJSON)
        XCTAssertEqual(vpList.voiceprints.count, 1)
        let vp = vpList.voiceprints[0]
        XCTAssertEqual(vp.speakerName, "Julia Chen")
        XCTAssertEqual(vp.sampleCount, 3)
        XCTAssertEqual(vp.embedding, [0.1, 0.2, 0.3, 0.4])

        let matchJSON = """
        {
          "recording": {
            "id": "rec-1",
            "diarization_status": "matched",
            "speaker_map": { "Speaker 1": "Julia Chen" }
          },
          "matches": [
            {
              "cluster_label": "Speaker 1",
              "speaker_name": "Julia Chen",
              "source": "voiceprint",
              "similarity": 0.91,
              "voiceprint_id": "vp-1",
              "enrolled": true
            }
          ],
          "speaker_map": {
            "Speaker 1": "Julia Chen"
          }
        }
        """.data(using: .utf8)!

        let matchRes = try JSONDecoder().decode(MatchSpeakersResult.self, from: matchJSON)
        XCTAssertEqual(matchRes.recording.diarizationStatus, "matched")
        XCTAssertEqual(matchRes.matches.count, 1)
        XCTAssertEqual(matchRes.matches[0].clusterLabel, "Speaker 1")
        XCTAssertEqual(matchRes.matches[0].speakerName, "Julia Chen")
        XCTAssertEqual(matchRes.matches[0].source, "voiceprint")
        XCTAssertEqual(matchRes.matches[0].similarity, 0.91, accuracy: 0.0001)
        XCTAssertEqual(matchRes.matches[0].voiceprintId, "vp-1")
        XCTAssertTrue(matchRes.matches[0].enrolled)
        XCTAssertEqual(matchRes.speakerMap["Speaker 1"], "Julia Chen")
    }

    // MARK: - ExtractCommitmentsResult & FuseExportResult

    func testExtractCommitmentsAndFuseExportResultDecoding() throws {
        let extractJSON = """
        {
          "recording": { "id": "rec-1", "title": "Sync" },
          "extracted": [
            { "id": "ai-1", "text": "Send API spec by Friday", "owner": "Me", "done": false }
          ],
          "added_count": 1,
          "reminders_created": [
            {
              "id": "rem-1",
              "title": "Send API spec by Friday",
              "list_name": "Meetings",
              "completed": false
            }
          ]
        }
        """.data(using: .utf8)!

        let extractRes = try JSONDecoder().decode(ExtractCommitmentsResult.self, from: extractJSON)
        XCTAssertEqual(extractRes.addedCount, 1)
        XCTAssertEqual(extractRes.extracted.count, 1)
        XCTAssertEqual(extractRes.extracted[0].text, "Send API spec by Friday")
        XCTAssertEqual(extractRes.remindersCreated.count, 1)
        XCTAssertEqual(extractRes.remindersCreated[0].id, "rem-1")

        let fuseJSON = """
        {
          "recording": {
            "id": "rec-1",
            "title": "Sync",
            "knowledge_page_path": "Meetings/2026-11-30 Sync"
          },
          "page_id": "page-55",
          "path": "Meetings/2026-11-30 Sync",
          "created": true,
          "reminders_created": [
            {
              "id": "rem-2",
              "title": "Follow up with vendor",
              "completed": false
            }
          ]
        }
        """.data(using: .utf8)!

        let fuseRes = try JSONDecoder().decode(FuseExportResult.self, from: fuseJSON)
        XCTAssertEqual(fuseRes.pageId, "page-55")
        XCTAssertEqual(fuseRes.path, "Meetings/2026-11-30 Sync")
        XCTAssertTrue(fuseRes.created)
        XCTAssertEqual(fuseRes.remindersCreated.count, 1)
        XCTAssertEqual(fuseRes.remindersCreated[0].title, "Follow up with vendor")
    }

    // MARK: - Co-Pilot API Request Builders

    func testCopilotAPIRequestBuilders() throws {
        let createReq = RecordingsAPI.create(
            title: "Design Sync",
            hasSystemAudio: true,
            calendarEventId: "evt-1",
            notesMd: "Initial agenda",
            attendees: [RecordingAttendee(name: "Julia", email: "julia@example.com")],
            autoDetected: true,
            diarizationStatus: "live"
        )
        XCTAssertEqual(createReq.method, "POST")
        XCTAssertEqual(createReq.path, "/api/v1/recordings")
        let (createBytes, _) = try XCTUnwrap(createReq.body).encode()
        let createObj = try XCTUnwrap(JSONSerialization.jsonObject(with: createBytes) as? [String: Any])
        XCTAssertEqual(createObj["calendar_event_id"] as? String, "evt-1")
        XCTAssertEqual(createObj["notes_md"] as? String, "Initial agenda")
        XCTAssertEqual(createObj["auto_detected"] as? Bool, true)
        XCTAssertEqual(createObj["diarization_status"] as? String, "live")

        let notesReq = RecordingsAPI.upsertNotes(id: "rec-1", notesMd: "Bullets", append: true)
        XCTAssertEqual(notesReq.method, "PATCH")
        XCTAssertEqual(notesReq.path, "/api/v1/recordings/rec-1/notes")
        let (notesBytes, _) = try XCTUnwrap(notesReq.body).encode()
        let notesObj = try XCTUnwrap(JSONSerialization.jsonObject(with: notesBytes) as? [String: Any])
        XCTAssertEqual(notesObj["notes_md"] as? String, "Bullets")
        XCTAssertEqual(notesObj["append"] as? Bool, true)

        let copilotReq = RecordingsAPI.fetchCopilotContext(id: "rec-1", query: "SLA", recentTranscript: "discuss SLA", limit: 6)
        XCTAssertEqual(copilotReq.method, "POST")
        XCTAssertEqual(copilotReq.path, "/api/v1/recordings/rec-1/copilot-context")

        let matchReq = RecordingsAPI.matchSpeakers(
            id: "rec-1",
            clusters: [SpeakerClusterInput(clusterLabel: "Speaker 1", embedding: [0.5, 0.5], explicitName: "Julia", saveVoiceprint: true)]
        )
        XCTAssertEqual(matchReq.method, "POST")
        XCTAssertEqual(matchReq.path, "/api/v1/recordings/rec-1/match-speakers")

        let extractReq = RecordingsAPI.extractCommitments(id: "rec-1", createReminders: true)
        XCTAssertEqual(extractReq.method, "POST")
        XCTAssertEqual(extractReq.path, "/api/v1/recordings/rec-1/extract-commitments")

        let fuseReq = RecordingsAPI.fuseExport(id: "rec-1", targetPath: "Meetings/Sync", syncReminders: true)
        XCTAssertEqual(fuseReq.method, "POST")
        XCTAssertEqual(fuseReq.path, "/api/v1/recordings/rec-1/fuse-export")

        let listVP = RecordingsAPI.listVoiceprints()
        XCTAssertEqual(listVP.method, "GET")
        XCTAssertEqual(listVP.path, "/api/v1/recordings/voiceprints")

        let upsertVP = RecordingsAPI.upsertVoiceprint(speakerName: "Julia", email: "julia@example.com", embedding: [1.0, 0.0])
        XCTAssertEqual(upsertVP.method, "POST")
        XCTAssertEqual(upsertVP.path, "/api/v1/recordings/voiceprints")

        let delVP = RecordingsAPI.deleteVoiceprint(id: "vp-1")
        XCTAssertEqual(delVP.method, "DELETE")
        XCTAssertEqual(delVP.path, "/api/v1/recordings/voiceprints/vp-1")
        XCTAssertEqual(try delVP.decoding.decode(Data()), APIEmpty())
    }
}
