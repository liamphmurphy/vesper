import Foundation

// MARK: - Source Kind & Status

public enum RecordingSourceKind: String, CaseIterable, Codable, Sendable, Hashable {
    case meeting
    case voiceMemo = "voice_memo"
    case session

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

public enum RecordingStatus: String, CaseIterable, Codable, Sendable, Hashable {
    case recording
    case transcribing
    case ready
    case failed

    public var label: String {
        switch self {
        case .recording: return "Recording"
        case .transcribing: return "Transcribing"
        case .ready: return "Ready"
        case .failed: return "Failed"
        }
    }
}

// MARK: - Models (1:1 with server/internal/recordings/service.go)

public struct RecordingTranscriptSegment: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var startMs: Int64
    public var endMs: Int64
    public var speaker: String
    public var text: String

    enum CodingKeys: String, CodingKey {
        case id, speaker, text
        case startMs = "start_ms"
        case endMs = "end_ms"
    }

    public init(
        id: String = UUID().uuidString,
        startMs: Int64 = 0,
        endMs: Int64 = 0,
        speaker: String = "Speaker",
        text: String = ""
    ) {
        self.id = id
        self.startMs = startMs
        self.endMs = endMs
        self.speaker = speaker
        self.text = text
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? UUID().uuidString
        startMs = try c.decodeIfPresent(Int64.self, forKey: .startMs) ?? 0
        endMs = try c.decodeIfPresent(Int64.self, forKey: .endMs) ?? startMs
        speaker = try c.decodeIfPresent(String.self, forKey: .speaker) ?? "Speaker"
        text = try c.decodeIfPresent(String.self, forKey: .text) ?? ""
    }
}

public struct RecordingActionItem: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var text: String
    public var owner: String
    public var done: Bool

    enum CodingKeys: String, CodingKey {
        case id, text, owner, done
    }

    public init(
        id: String = UUID().uuidString,
        text: String = "",
        owner: String = "",
        done: Bool = false
    ) {
        self.id = id
        self.text = text
        self.owner = owner
        self.done = done
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? UUID().uuidString
        text = try c.decodeIfPresent(String.self, forKey: .text) ?? ""
        owner = try c.decodeIfPresent(String.self, forKey: .owner) ?? ""
        done = try c.decodeIfPresent(Bool.self, forKey: .done) ?? false
    }
}

public struct MeetingRecording: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var spaceId: String?
    public var title: String
    public var sourceKind: String
    public var status: String
    public var durationMs: Int64
    public var audioBlobKey: String
    public var audioMime: String
    public var audioSize: Int64
    public var hasSystemAudio: Bool
    public var transcriptText: String
    public var segments: [RecordingTranscriptSegment]
    public var summaryMd: String
    public var actionItems: [RecordingActionItem]
    public var knowledgePagePath: String
    public var calendarEventId: String?
    public var startedAt: String
    public var endedAt: String?
    public var createdAt: String
    public var updatedAt: String

    public var hasAudio: Bool {
        !audioBlobKey.isEmpty || audioSize > 0
    }

    public var parsedSourceKind: RecordingSourceKind {
        RecordingSourceKind(rawValue: sourceKind) ?? .meeting
    }

    public var parsedStatus: RecordingStatus {
        RecordingStatus(rawValue: status) ?? .ready
    }

    enum CodingKeys: String, CodingKey {
        case id, title, status, segments
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case spaceId = "space_id"
        case sourceKind = "source_kind"
        case durationMs = "duration_ms"
        case audioBlobKey = "audio_blob_key"
        case audioMime = "audio_mime"
        case audioSize = "audio_size"
        case hasSystemAudio = "has_system_audio"
        case transcriptText = "transcript_text"
        case summaryMd = "summary_md"
        case actionItems = "action_items"
        case knowledgePagePath = "knowledge_page_path"
        case calendarEventId = "calendar_event_id"
        case startedAt = "started_at"
        case endedAt = "ended_at"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        workspaceId: String = "",
        userId: String = "",
        spaceId: String? = nil,
        title: String = "Untitled Recording",
        sourceKind: String = RecordingSourceKind.meeting.rawValue,
        status: String = RecordingStatus.ready.rawValue,
        durationMs: Int64 = 0,
        audioBlobKey: String = "",
        audioMime: String = "",
        audioSize: Int64 = 0,
        hasSystemAudio: Bool = false,
        transcriptText: String = "",
        segments: [RecordingTranscriptSegment] = [],
        summaryMd: String = "",
        actionItems: [RecordingActionItem] = [],
        knowledgePagePath: String = "",
        calendarEventId: String? = nil,
        startedAt: String = "",
        endedAt: String? = nil,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.spaceId = spaceId
        self.title = title
        self.sourceKind = sourceKind
        self.status = status
        self.durationMs = durationMs
        self.audioBlobKey = audioBlobKey
        self.audioMime = audioMime
        self.audioSize = audioSize
        self.hasSystemAudio = hasSystemAudio
        self.transcriptText = transcriptText
        self.segments = segments
        self.summaryMd = summaryMd
        self.actionItems = actionItems
        self.knowledgePagePath = knowledgePagePath
        self.calendarEventId = calendarEventId
        self.startedAt = startedAt
        self.endedAt = endedAt
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        spaceId = try c.decodeIfPresent(String.self, forKey: .spaceId)
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? "Untitled Recording"
        sourceKind = try c.decodeIfPresent(String.self, forKey: .sourceKind) ?? RecordingSourceKind.meeting.rawValue
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? RecordingStatus.ready.rawValue
        durationMs = try c.decodeIfPresent(Int64.self, forKey: .durationMs) ?? 0
        audioBlobKey = try c.decodeIfPresent(String.self, forKey: .audioBlobKey) ?? ""
        audioMime = try c.decodeIfPresent(String.self, forKey: .audioMime) ?? ""
        audioSize = try c.decodeIfPresent(Int64.self, forKey: .audioSize) ?? 0
        hasSystemAudio = try c.decodeIfPresent(Bool.self, forKey: .hasSystemAudio) ?? false
        transcriptText = try c.decodeIfPresent(String.self, forKey: .transcriptText) ?? ""
        segments = try c.decodeIfPresent([RecordingTranscriptSegment].self, forKey: .segments) ?? []
        summaryMd = try c.decodeIfPresent(String.self, forKey: .summaryMd) ?? ""
        actionItems = try c.decodeIfPresent([RecordingActionItem].self, forKey: .actionItems) ?? []
        knowledgePagePath = try c.decodeIfPresent(String.self, forKey: .knowledgePagePath) ?? ""
        calendarEventId = try c.decodeIfPresent(String.self, forKey: .calendarEventId)
        startedAt = try c.decodeIfPresent(String.self, forKey: .startedAt) ?? ""
        endedAt = try c.decodeIfPresent(String.self, forKey: .endedAt)
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct RecordingListResponse: Codable, Sendable, Equatable, Hashable {
    public var recordings: [MeetingRecording]

    enum CodingKeys: String, CodingKey {
        case recordings
    }

    public init(recordings: [MeetingRecording] = []) {
        self.recordings = recordings
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        recordings = try c.decodeIfPresent([MeetingRecording].self, forKey: .recordings) ?? []
    }
}

public struct RecordingSearchHit: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String {
        "\(recordingId)-\(segment?.id ?? "rec")"
    }

    public var recordingId: String
    public var title: String
    public var startedAt: String
    public var snippet: String
    public var segment: RecordingTranscriptSegment?

    enum CodingKeys: String, CodingKey {
        case title, snippet, segment
        case recordingId = "recording_id"
        case startedAt = "started_at"
    }

    public init(
        recordingId: String,
        title: String = "",
        startedAt: String = "",
        snippet: String = "",
        segment: RecordingTranscriptSegment? = nil
    ) {
        self.recordingId = recordingId
        self.title = title
        self.startedAt = startedAt
        self.snippet = snippet
        self.segment = segment
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        recordingId = try c.decode(String.self, forKey: .recordingId)
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        startedAt = try c.decodeIfPresent(String.self, forKey: .startedAt) ?? ""
        snippet = try c.decodeIfPresent(String.self, forKey: .snippet) ?? ""
        segment = try c.decodeIfPresent(RecordingTranscriptSegment.self, forKey: .segment)
    }
}

public struct RecordingSearchResponse: Codable, Sendable, Equatable, Hashable {
    public var hits: [RecordingSearchHit]

    enum CodingKeys: String, CodingKey {
        case hits
    }

    public init(hits: [RecordingSearchHit] = []) {
        self.hits = hits
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        hits = try c.decodeIfPresent([RecordingSearchHit].self, forKey: .hits) ?? []
    }
}

public struct RecordingExportKnowledgeResponse: Codable, Sendable, Equatable, Hashable {
    public var recording: MeetingRecording
    public var pageId: String
    public var path: String
    public var created: Bool

    enum CodingKeys: String, CodingKey {
        case recording, path, created
        case pageId = "page_id"
    }

    public init(
        recording: MeetingRecording,
        pageId: String = "",
        path: String = "",
        created: Bool = false
    ) {
        self.recording = recording
        self.pageId = pageId
        self.path = path
        self.created = created
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        recording = try c.decode(MeetingRecording.self, forKey: .recording)
        pageId = try c.decodeIfPresent(String.self, forKey: .pageId) ?? ""
        path = try c.decodeIfPresent(String.self, forKey: .path) ?? ""
        created = try c.decodeIfPresent(Bool.self, forKey: .created) ?? false
    }
}

// MARK: - Request Bodies

public struct CreateRecordingBody: Codable, Sendable, Equatable {
    public var title: String
    public var sourceKind: String
    public var spaceId: String?
    public var hasSystemAudio: Bool

    enum CodingKeys: String, CodingKey {
        case title
        case sourceKind = "source_kind"
        case spaceId = "space_id"
        case hasSystemAudio = "has_system_audio"
    }

    public init(
        title: String,
        sourceKind: String = RecordingSourceKind.meeting.rawValue,
        spaceId: String? = nil,
        hasSystemAudio: Bool = false
    ) {
        self.title = title
        self.sourceKind = sourceKind
        self.spaceId = spaceId
        self.hasSystemAudio = hasSystemAudio
    }
}

public struct UpdateRecordingBody: Codable, Sendable, Equatable {
    public var title: String?
    public var status: String?
    public var durationMs: Int64?
    public var summaryMd: String?
    public var actionItems: [RecordingActionItem]?
    public var speakerMap: [String: String]?

    enum CodingKeys: String, CodingKey {
        case title, status
        case durationMs = "duration_ms"
        case summaryMd = "summary_md"
        case actionItems = "action_items"
        case speakerMap = "speaker_map"
    }

    public init(
        title: String? = nil,
        status: String? = nil,
        durationMs: Int64? = nil,
        summaryMd: String? = nil,
        actionItems: [RecordingActionItem]? = nil,
        speakerMap: [String: String]? = nil
    ) {
        self.title = title
        self.status = status
        self.durationMs = durationMs
        self.summaryMd = summaryMd
        self.actionItems = actionItems
        self.speakerMap = speakerMap
    }
}

public struct AppendRecordingSegmentsBody: Codable, Sendable, Equatable {
    public var segments: [RecordingTranscriptSegment]
    public var replace: Bool

    public init(segments: [RecordingTranscriptSegment], replace: Bool = false) {
        self.segments = segments
        self.replace = replace
    }
}

public struct ExportRecordingKnowledgeBody: Codable, Sendable, Equatable {
    public var folder: String?

    public init(folder: String? = nil) {
        self.folder = folder
    }
}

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
        var params: [URLQueryItem] = []
        APIQuery.append(&params, "space_id", spaceId)
        APIQuery.append(&params, "source_kind", sourceKind)
        APIQuery.append(&params, "q", query)
        APIQuery.append(&params, "limit", limit)
        return APIRequest(
            method: "GET",
            template: "/recordings",
            path: "/api/v1/recordings",
            query: params,
            decode: .json
        )
    }

    /// POST /api/v1/recordings
    public static func create(
        title: String,
        sourceKind: String = RecordingSourceKind.meeting.rawValue,
        spaceId: String? = nil,
        hasSystemAudio: Bool = false
    ) -> APIRequest<MeetingRecording> {
        APIRequest(
            method: "POST",
            template: "/recordings",
            path: "/api/v1/recordings",
            body: .json(CreateRecordingBody(
                title: title,
                sourceKind: sourceKind,
                spaceId: spaceId,
                hasSystemAudio: hasSystemAudio
            )),
            decode: .json
        )
    }

    /// GET /api/v1/recordings/{id}
    public static func get(id: String) -> APIRequest<MeetingRecording> {
        APIRequest(
            method: "GET",
            template: "/recordings/{id}",
            path: "/api/v1/recordings/\(APIPath.escape(id))",
            decode: .json
        )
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
        APIRequest(
            method: "PATCH",
            template: "/recordings/{id}",
            path: "/api/v1/recordings/\(APIPath.escape(id))",
            body: .json(UpdateRecordingBody(
                title: title,
                status: status,
                durationMs: durationMs,
                summaryMd: summaryMd,
                actionItems: actionItems,
                speakerMap: speakerMap
            )),
            decode: .json
        )
    }

    /// DELETE /api/v1/recordings/{id} (204 No Content)
    public static func delete(id: String) -> APIRequest<APIEmpty> {
        APIRequest(
            method: "DELETE",
            template: "/recordings/{id}",
            path: "/api/v1/recordings/\(APIPath.escape(id))",
            decode: .empty
        )
    }

    /// POST /api/v1/recordings/{id}/segments
    public static func appendSegments(
        id: String,
        segments: [RecordingTranscriptSegment],
        replace: Bool = false
    ) -> APIRequest<MeetingRecording> {
        APIRequest(
            method: "POST",
            template: "/recordings/{id}/segments",
            path: "/api/v1/recordings/\(APIPath.escape(id))/segments",
            body: .json(AppendRecordingSegmentsBody(segments: segments, replace: replace)),
            decode: .json
        )
    }

    /// GET /api/v1/recordings/search
    public static func search(query: String, limit: Int? = nil) -> APIRequest<RecordingSearchResponse> {
        var params: [URLQueryItem] = []
        APIQuery.append(&params, "q", query)
        APIQuery.append(&params, "limit", limit)
        return APIRequest(
            method: "GET",
            template: "/recordings/search",
            path: "/api/v1/recordings/search",
            query: params,
            decode: .json
        )
    }

    /// POST /api/v1/recordings/{id}/export-knowledge
    public static func exportToKnowledge(
        id: String,
        folder: String? = nil
    ) -> APIRequest<RecordingExportKnowledgeResponse> {
        APIRequest(
            method: "POST",
            template: "/recordings/{id}/export-knowledge",
            path: "/api/v1/recordings/\(APIPath.escape(id))/export-knowledge",
            body: .json(ExportRecordingKnowledgeBody(folder: folder)),
            decode: .json
        )
    }

    /// Builds the audio streaming URL `/api/v1/recordings/{id}/audio` against `baseURL`.
    public static func audioURL(baseURL: URL, id: String) -> URL {
        let escaped = APIPath.escape(id)
        let path = "/api/v1/recordings/\(escaped)/audio"
        if var comps = URLComponents(url: baseURL, resolvingAgainstBaseURL: false) {
            comps.percentEncodedPath = path
            comps.percentEncodedQuery = nil
            if let url = comps.url {
                return url
            }
        }
        return baseURL.appendingPathComponent("api/v1/recordings/\(escaped)/audio")
    }
}

// MARK: - Pure Logic Helpers

public enum RecordingsLogic: Sendable {
    /// Formats a millisecond duration as `MM:SS` or `H:MM:SS` when at least one hour.
    public static func formatDuration(ms: Int64) -> String {
        let clamped = max(0, ms)
        let totalSec = clamped / 1000
        let hours = totalSec / 3600
        let minutes = (totalSec % 3600) / 60
        let secs = totalSec % 60
        if hours > 0 {
            return String(format: "%d:%02d:%02d", hours, minutes, secs)
        }
        return String(format: "%02d:%02d", minutes, secs)
    }

    /// Formats a millisecond offset as `[MM:SS]`.
    public static func formatTimestamp(ms: Int64) -> String {
        let clamped = max(0, ms)
        let totalSec = clamped / 1000
        let mins = totalSec / 60
        let secs = totalSec % 60
        return String(format: "[%02d:%02d]", mins, secs)
    }

    /// Returns unique non-empty speaker labels in first-seen order.
    public static func uniqueSpeakers(in segments: [RecordingTranscriptSegment]) -> [String] {
        var seen = Set<String>()
        var result: [String] = []
        for seg in segments {
            let trimmed = seg.speaker.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else { continue }
            if seen.insert(trimmed).inserted {
                result.append(trimmed)
            }
        }
        return result
    }

    /// Sorts transcript segments deterministically by `startMs` and renders `[MM:SS] Speaker: text` lines.
    public static func mergeTranscriptText(segments: [RecordingTranscriptSegment]) -> String {
        let nonEmpty = segments.filter { !$0.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        guard !nonEmpty.isEmpty else { return "" }
        let sorted = nonEmpty.sorted { a, b in
            if a.startMs != b.startMs { return a.startMs < b.startMs }
            if a.endMs != b.endMs { return a.endMs < b.endMs }
            return a.id < b.id
        }
        return sorted.map { seg in
            let speaker = seg.speaker.trimmingCharacters(in: .whitespacesAndNewlines)
            let label = speaker.isEmpty ? "Speaker" : speaker
            let text = seg.text.trimmingCharacters(in: .whitespacesAndNewlines)
            return "\(formatTimestamp(ms: seg.startMs)) \(label): \(text)"
        }.joined(separator: "\n")
    }

    /// Builds a structured handoff prompt for asking a Persona in Chat to summarize a recording
    /// and extract structured action items.
    public static func summarizePrompt(for recording: MeetingRecording) -> String {
        let title = recording.title.trimmingCharacters(in: .whitespacesAndNewlines)
        let displayTitle = title.isEmpty ? "Untitled Recording" : title
        let speakers = uniqueSpeakers(in: recording.segments)
        let duration = formatDuration(ms: recording.durationMs)
        let transcript: String = {
            if !recording.segments.isEmpty {
                return mergeTranscriptText(segments: recording.segments)
            }
            return recording.transcriptText.trimmingCharacters(in: .whitespacesAndNewlines)
        }()

        var lines: [String] = [
            "Please summarize the recording \"\(displayTitle)\" (Recording ID: `\(recording.id)`).",
            "- Source: \(recording.parsedSourceKind.label) · Duration: \(duration)"
                + (speakers.isEmpty ? "" : " · Speakers: \(speakers.joined(separator: ", "))"),
            "Provide:",
            "1. A concise executive summary and key decisions.",
            "2. Action items with owners (if clear).",
            "3. Open questions or follow-ups.",
        ]

        if !transcript.isEmpty {
            let maxChars = 12_000
            let body = transcript.count > maxChars
                ? String(transcript.prefix(maxChars)) + "\n… (transcript truncated)"
                : transcript
            lines.append("")
            lines.append("Transcript:")
            lines.append(body)
        }
        return lines.joined(separator: "\n")
    }
}
