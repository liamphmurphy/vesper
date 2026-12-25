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

// MARK: - Model Helpers

extension SpeakerMatchEntry: Identifiable {
    public var id: String { clusterLabel }
}

extension MeetingRecording {
    public var parsedSourceKind: RecordingSourceKind {
        RecordingSourceKind(rawValue: sourceKind) ?? .meeting
    }
}

extension RecordingSearchHit: Identifiable {
    public var id: String {
        "\(recordingId)-\(segment?.id ?? "rec")"
    }
}

// MARK: - API Request Builders (Rust `apiRecordings*` services live in `vesper-client-api`)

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

    /// GET /api/v1/recordings/search
    public static func search(query: String, limit: Int? = nil) -> APIRequest<RecordingSearchResponse> {
        APIRequest.get("/recordings/search", query: APIQuery.items(("q", query), ("limit", limit)))
    }
}

// MARK: - Pure Logic Helpers

