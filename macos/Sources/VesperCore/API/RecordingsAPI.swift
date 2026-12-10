import Foundation
import VesperClient

// MARK: - Source Kind & Status

extension RecordingSourceKind {
    public var label: String {
        switch self {
        case .meeting: return "Meeting"
        case .voiceMemo: return "Voice Memo"
        case .session: return "D&D Session"
        }
    }
    public var symbolName: String {
        switch self {
        case .meeting: return "person.2.wave.2"
        case .voiceMemo: return "mic"
        case .session: return "sparkles"
        }
    }
}

extension RecordingStatus {
    public var label: String {
        switch self {
        case .recording: return "Recording"
        case .transcribing: return "Transcribing"
        case .ready: return "Ready"
        case .failed: return "Failed"
        }
    }
}

// MARK: - Models (1:1 with rust/crates/vesper-comms/src/recordings/service.rs)


extension SpeakerMatchEntry: Identifiable {
    public var id: String { clusterLabel }
}


extension MeetingRecording {
    public var hasAudio: Bool {
        !audioBlobKey.isEmpty || audioSize > 0
    }
    public var parsedSourceKind: RecordingSourceKind {
        RecordingSourceKind(rawValue: sourceKind) ?? .meeting
    }
    public var parsedStatus: RecordingStatus {
        RecordingStatus(rawValue: status) ?? .ready
    }
}


extension RecordingSearchHit: Identifiable {
    public var id: String {
        "\(recordingId)-\(segment?.id ?? "rec")"
    }
}


// MARK: - Request Bodies


// MARK: - API Request Builders

public enum RecordingsAPI {
    public static let invalidation = QueryInvalidation(prefixes: [["recordings"]])

    /// GET /api/v1/recordings
    public static func list(
        spaceId: String? = nil,
        sourceKind: String? = nil,
        query: String? = nil,
        limit: Int? = nil
    ) -> APIRequest<RecordingListResponse> {
        APIRequest.get(
            "/recordings",
            query: APIQuery.items(
                ("space_id", spaceId),
                ("source_kind", sourceKind),
                ("q", query),
                ("limit", limit)
            )
        )
    }

    /// POST /api/v1/recordings
    public static func create(
        title: String,
        sourceKind: String = RecordingSourceKind.meeting.rawValue,
        spaceId: String? = nil,
        hasSystemAudio: Bool = false,
        calendarEventId: String? = nil,
        notesMd: String? = nil,
        attendees: [RecordingAttendee]? = nil,
        autoDetected: Bool? = nil,
        diarizationStatus: String? = nil
    ) -> APIRequest<MeetingRecording> {
        APIRequest.post(
            "/recordings",
            body: .json(CreateRecordingBody(
                title: title,
                sourceKind: sourceKind,
                spaceId: spaceId,
                hasSystemAudio: hasSystemAudio,
                calendarEventId: calendarEventId,
                notesMd: notesMd,
                attendees: attendees,
                autoDetected: autoDetected,
                diarizationStatus: diarizationStatus
            ))
        )
    }

    /// GET /api/v1/recordings/{id}
    public static func get(id: String) -> APIRequest<MeetingRecording> {
        APIRequest.get("/recordings/\(APIPath.escape(id))", template: "/recordings/{id}")
    }

    /// PATCH /api/v1/recordings/{id}
    public static func update(
        id: String,
        title: String? = nil,
        status: String? = nil,
        durationMs: Int64? = nil,
        summaryMd: String? = nil,
        actionItems: [RecordingActionItem]? = nil,
        speakerMap: [String: String]? = nil
    ) -> APIRequest<MeetingRecording> {
        APIRequest.patch(
            "/recordings/\(APIPath.escape(id))",
            template: "/recordings/{id}",
            body: .json(UpdateRecordingBody(
                title: title,
                status: status,
                durationMs: durationMs,
                summaryMd: summaryMd,
                actionItems: actionItems,
                speakerMap: speakerMap
            ))
        )
    }

    /// DELETE /api/v1/recordings/{id} (204 No Content)
    public static func delete(id: String) -> APIRequest<APIEmpty> {
        APIRequest.delete("/recordings/\(APIPath.escape(id))", template: "/recordings/{id}", decode: .empty)
    }

    /// POST /api/v1/recordings/{id}/segments
    public static func appendSegments(
        id: String,
        segments: [RecordingTranscriptSegment],
        replace: Bool = false
    ) -> APIRequest<MeetingRecording> {
        APIRequest.post(
            "/recordings/\(APIPath.escape(id))/segments",
            template: "/recordings/{id}/segments",
            body: .json(AppendRecordingSegmentsBody(segments: segments, replace: replace))
        )
    }

    /// GET /api/v1/recordings/search
    public static func search(query: String, limit: Int? = nil) -> APIRequest<RecordingSearchResponse> {
        APIRequest.get("/recordings/search", query: APIQuery.items(("q", query), ("limit", limit)))
    }

    /// POST /api/v1/recordings/{id}/export-knowledge
    public static func exportToKnowledge(
        id: String,
        folder: String? = nil
    ) -> APIRequest<RecordingExportKnowledgeResponse> {
        APIRequest.post(
            "/recordings/\(APIPath.escape(id))/export-knowledge",
            template: "/recordings/{id}/export-knowledge",
            body: .json(ExportRecordingKnowledgeBody(folder: folder))
        )
    }

    /// PATCH /api/v1/recordings/{id}/notes
    public static func upsertNotes(
        id: String,
        notesMd: String,
        append: Bool = false
    ) -> APIRequest<MeetingRecording> {
        APIRequest.patch(
            "/recordings/\(APIPath.escape(id))/notes",
            template: "/recordings/{id}/notes",
            body: .json(UpsertRecordingNotesBody(notesMd: notesMd, append: append))
        )
    }

    /// POST /api/v1/recordings/{id}/copilot-context
    public static func fetchCopilotContext(
        id: String,
        query: String? = nil,
        recentTranscript: String? = nil,
        limit: Int? = nil
    ) -> APIRequest<LiveCopilotResult> {
        APIRequest.post(
            "/recordings/\(APIPath.escape(id))/copilot-context",
            template: "/recordings/{id}/copilot-context",
            body: .json(FetchCopilotContextBody(
                query: query,
                recentTranscript: recentTranscript,
                limit: limit
            ))
        )
    }

    /// POST /api/v1/recordings/{id}/match-speakers
    public static func matchSpeakers(
        id: String,
        clusters: [SpeakerClusterInput],
        attendeeHints: [RecordingAttendee]? = nil,
        threshold: Double? = nil
    ) -> APIRequest<MatchSpeakersResult> {
        APIRequest.post(
            "/recordings/\(APIPath.escape(id))/match-speakers",
            template: "/recordings/{id}/match-speakers",
            body: .json(MatchSpeakersBody(
                clusters: clusters,
                attendeeHints: attendeeHints,
                threshold: threshold
            ))
        )
    }

    /// POST /api/v1/recordings/{id}/extract-commitments
    public static func extractCommitments(
        id: String,
        createReminders: Bool = true
    ) -> APIRequest<ExtractCommitmentsResult> {
        APIRequest.post(
            "/recordings/\(APIPath.escape(id))/extract-commitments",
            template: "/recordings/{id}/extract-commitments",
            body: .json(ExtractCommitmentsBody(createReminders: createReminders))
        )
    }

    /// POST /api/v1/recordings/{id}/fuse-export
    public static func fuseExport(
        id: String,
        targetPath: String? = nil,
        folder: String? = nil,
        syncReminders: Bool = true
    ) -> APIRequest<FuseExportResult> {
        APIRequest.post(
            "/recordings/\(APIPath.escape(id))/fuse-export",
            template: "/recordings/{id}/fuse-export",
            body: .json(FuseExportBody(
                targetPath: targetPath,
                folder: folder,
                syncReminders: syncReminders
            ))
        )
    }

    /// GET /api/v1/recordings/voiceprints
    public static func listVoiceprints() -> APIRequest<SpeakerVoiceprintListResponse> {
        APIRequest.get("/recordings/voiceprints")
    }

    /// POST /api/v1/recordings/voiceprints
    public static func upsertVoiceprint(
        speakerName: String,
        email: String? = nil,
        embedding: [Double]
    ) -> APIRequest<SpeakerVoiceprint> {
        APIRequest.post(
            "/recordings/voiceprints",
            body: .json(UpsertVoiceprintBody(
                speakerName: speakerName,
                email: email,
                embedding: embedding
            ))
        )
    }

    /// DELETE /api/v1/recordings/voiceprints/{id} (204 No Content)
    public static func deleteVoiceprint(id: String) -> APIRequest<APIEmpty> {
        APIRequest.delete("/recordings/voiceprints/\(APIPath.escape(id))", template: "/recordings/voiceprints/{id}", decode: .empty)
    }

    /// Builds the audio streaming URL `/api/v1/recordings/{id}/audio` against `baseURL`.
    public static func audioURL(baseURL: URL, id: String) -> URL {
        let urlStr = peRecAudioUrl(baseUrl: baseURL.absoluteString, id: id)
        if let url = URL(string: urlStr) {
            return url
        }
        let escaped = APIPath.escape(id)
        return baseURL.appendingPathComponent("api/v1/recordings/\(escaped)/audio")
    }
}

// MARK: - Pure Logic Helpers

public enum RecordingsLogic: Sendable {
    private static func wireSegments(_ segments: [RecordingTranscriptSegment]) -> [PeRecSegment] {
        segments.map {
            PeRecSegment(id: $0.id, startMs: $0.startMs, endMs: $0.endMs, speaker: $0.speaker, text: $0.text)
        }
    }

    /// Formats a millisecond duration as `MM:SS` or `H:MM:SS` when at least one hour.
    public static func formatDuration(ms: Int64) -> String {
        peRecFormatDuration(ms: ms)
    }

    /// Formats a millisecond offset as `[MM:SS]`.
    public static func formatTimestamp(ms: Int64) -> String {
        peRecFormatTimestamp(ms: ms)
    }

    /// Returns unique non-empty speaker labels in first-seen order.
    public static func uniqueSpeakers(in segments: [RecordingTranscriptSegment]) -> [String] {
        peRecUniqueSpeakers(segments: wireSegments(segments))
    }

    /// Sorts transcript segments deterministically by `startMs` and renders `[MM:SS] Speaker: text` lines.
    public static func mergeTranscriptText(segments: [RecordingTranscriptSegment]) -> String {
        peRecMergeTranscript(segments: wireSegments(segments))
    }

    /// Builds a structured handoff prompt for asking a Persona in Chat to summarize a recording
    /// and extract structured action items.
    public static func summarizePrompt(for recording: MeetingRecording) -> String {
        peRecSummarizePrompt(
            id: recording.id,
            title: recording.title,
            sourceKind: recording.sourceKind,
            durationMs: recording.durationMs,
            transcriptText: recording.transcriptText,
            segments: wireSegments(recording.segments)
        )
    }
}
