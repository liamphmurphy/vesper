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

public struct RecordingCopilotHint: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var sourceKind: String
    public var sourceId: String
    public var title: String
    public var snippet: String
    public var citation: String
    public var score: Double
    public var query: String
    public var capturedAt: String
    public var untrusted: Bool

    enum CodingKeys: String, CodingKey {
        case id, title, snippet, citation, score, query, untrusted
        case sourceKind = "source_kind"
        case sourceId = "source_id"
        case capturedAt = "captured_at"
    }

    public init(
        id: String = UUID().uuidString,
        sourceKind: String = "",
        sourceId: String = "",
        title: String = "",
        snippet: String = "",
        citation: String = "",
        score: Double = 0,
        query: String = "",
        capturedAt: String = "",
        untrusted: Bool = false
    ) {
        self.id = id
        self.sourceKind = sourceKind
        self.sourceId = sourceId
        self.title = title
        self.snippet = snippet
        self.citation = citation
        self.score = score
        self.query = query
        self.capturedAt = capturedAt
        self.untrusted = untrusted
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? UUID().uuidString
        sourceKind = try c.decodeIfPresent(String.self, forKey: .sourceKind) ?? ""
        sourceId = try c.decodeIfPresent(String.self, forKey: .sourceId) ?? ""
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        snippet = try c.decodeIfPresent(String.self, forKey: .snippet) ?? ""
        citation = try c.decodeIfPresent(String.self, forKey: .citation) ?? ""
        score = try c.decodeIfPresent(Double.self, forKey: .score) ?? 0
        query = try c.decodeIfPresent(String.self, forKey: .query) ?? ""
        capturedAt = try c.decodeIfPresent(String.self, forKey: .capturedAt) ?? ""
        untrusted = try c.decodeIfPresent(Bool.self, forKey: .untrusted) ?? false
    }
}

public struct RecordingAttendee: Codable, Sendable, Equatable, Hashable {
    public var name: String
    public var email: String
    public var status: String

    enum CodingKeys: String, CodingKey {
        case name, email, status
    }

    public init(name: String = "", email: String = "", status: String = "") {
        self.name = name
        self.email = email
        self.status = status
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        email = try c.decodeIfPresent(String.self, forKey: .email) ?? ""
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? ""
    }
}

public struct SpeakerVoiceprint: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var speakerName: String
    public var email: String
    public var embedding: [Double]
    public var sampleCount: Int
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, email, embedding
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case speakerName = "speaker_name"
        case sampleCount = "sample_count"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String = UUID().uuidString,
        workspaceId: String = "",
        userId: String = "",
        speakerName: String = "",
        email: String = "",
        embedding: [Double] = [],
        sampleCount: Int = 1,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.speakerName = speakerName
        self.email = email
        self.embedding = embedding
        self.sampleCount = sampleCount
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        speakerName = try c.decodeIfPresent(String.self, forKey: .speakerName) ?? ""
        email = try c.decodeIfPresent(String.self, forKey: .email) ?? ""
        embedding = try c.decodeIfPresent([Double].self, forKey: .embedding) ?? []
        sampleCount = try c.decodeIfPresent(Int.self, forKey: .sampleCount) ?? 1
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct SpeakerVoiceprintListResponse: Codable, Sendable, Equatable, Hashable {
    public var voiceprints: [SpeakerVoiceprint]

    enum CodingKeys: String, CodingKey {
        case voiceprints
    }

    public init(voiceprints: [SpeakerVoiceprint] = []) {
        self.voiceprints = voiceprints
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        voiceprints = try c.decodeIfPresent([SpeakerVoiceprint].self, forKey: .voiceprints) ?? []
    }
}

public struct SpeakerClusterInput: Codable, Sendable, Equatable, Hashable {
    public var clusterLabel: String
    public var embedding: [Double]
    public var explicitName: String?
    public var email: String?
    public var saveVoiceprint: Bool

    enum CodingKeys: String, CodingKey {
        case embedding, email
        case clusterLabel = "cluster_label"
        case explicitName = "explicit_name"
        case saveVoiceprint = "save_voiceprint"
    }

    public init(
        clusterLabel: String,
        embedding: [Double] = [],
        explicitName: String? = nil,
        email: String? = nil,
        saveVoiceprint: Bool = false
    ) {
        self.clusterLabel = clusterLabel
        self.embedding = embedding
        self.explicitName = explicitName
        self.email = email
        self.saveVoiceprint = saveVoiceprint
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        clusterLabel = try c.decodeIfPresent(String.self, forKey: .clusterLabel) ?? ""
        embedding = try c.decodeIfPresent([Double].self, forKey: .embedding) ?? []
        explicitName = try c.decodeIfPresent(String.self, forKey: .explicitName)
        email = try c.decodeIfPresent(String.self, forKey: .email)
        saveVoiceprint = try c.decodeIfPresent(Bool.self, forKey: .saveVoiceprint) ?? false
    }
}

public struct SpeakerMatchEntry: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { clusterLabel }

    public var clusterLabel: String
    public var speakerName: String
    public var source: String
    public var similarity: Double
    public var voiceprintId: String
    public var enrolled: Bool

    enum CodingKeys: String, CodingKey {
        case source, similarity, enrolled
        case clusterLabel = "cluster_label"
        case speakerName = "speaker_name"
        case voiceprintId = "voiceprint_id"
    }

    public init(
        clusterLabel: String,
        speakerName: String = "",
        source: String = "unmatched",
        similarity: Double = 0,
        voiceprintId: String = "",
        enrolled: Bool = false
    ) {
        self.clusterLabel = clusterLabel
        self.speakerName = speakerName
        self.source = source
        self.similarity = similarity
        self.voiceprintId = voiceprintId
        self.enrolled = enrolled
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        clusterLabel = try c.decodeIfPresent(String.self, forKey: .clusterLabel) ?? ""
        speakerName = try c.decodeIfPresent(String.self, forKey: .speakerName) ?? ""
        source = try c.decodeIfPresent(String.self, forKey: .source) ?? "unmatched"
        similarity = try c.decodeIfPresent(Double.self, forKey: .similarity) ?? 0
        voiceprintId = try c.decodeIfPresent(String.self, forKey: .voiceprintId) ?? ""
        enrolled = try c.decodeIfPresent(Bool.self, forKey: .enrolled) ?? false
    }
}

public struct LiveCopilotResult: Codable, Sendable, Equatable, Hashable {
    public var recordingId: String
    public var query: String
    public var freshHints: [RecordingCopilotHint]
    public var hints: [RecordingCopilotHint]
    public var capturedAt: String

    enum CodingKeys: String, CodingKey {
        case query, hints
        case recordingId = "recording_id"
        case freshHints = "fresh_hints"
        case capturedAt = "captured_at"
    }

    public init(
        recordingId: String = "",
        query: String = "",
        freshHints: [RecordingCopilotHint] = [],
        hints: [RecordingCopilotHint] = [],
        capturedAt: String = ""
    ) {
        self.recordingId = recordingId
        self.query = query
        self.freshHints = freshHints
        self.hints = hints
        self.capturedAt = capturedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        recordingId = try c.decodeIfPresent(String.self, forKey: .recordingId) ?? ""
        query = try c.decodeIfPresent(String.self, forKey: .query) ?? ""
        freshHints = try c.decodeIfPresent([RecordingCopilotHint].self, forKey: .freshHints) ?? []
        hints = try c.decodeIfPresent([RecordingCopilotHint].self, forKey: .hints) ?? []
        capturedAt = try c.decodeIfPresent(String.self, forKey: .capturedAt) ?? ""
    }
}

public struct MatchSpeakersResult: Codable, Sendable, Equatable, Hashable {
    public var recording: MeetingRecording
    public var matches: [SpeakerMatchEntry]
    public var speakerMap: [String: String]

    enum CodingKeys: String, CodingKey {
        case recording, matches
        case speakerMap = "speaker_map"
    }

    public init(
        recording: MeetingRecording,
        matches: [SpeakerMatchEntry] = [],
        speakerMap: [String: String] = [:]
    ) {
        self.recording = recording
        self.matches = matches
        self.speakerMap = speakerMap
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        recording = try c.decode(MeetingRecording.self, forKey: .recording)
        matches = try c.decodeIfPresent([SpeakerMatchEntry].self, forKey: .matches) ?? []
        speakerMap = try c.decodeIfPresent([String: String].self, forKey: .speakerMap) ?? [:]
    }
}

public struct ExtractCommitmentsResult: Codable, Sendable, Equatable, Hashable {
    public var recording: MeetingRecording
    public var extracted: [RecordingActionItem]
    public var addedCount: Int
    public var remindersCreated: [CalendarReminder]

    enum CodingKeys: String, CodingKey {
        case recording, extracted
        case addedCount = "added_count"
        case remindersCreated = "reminders_created"
    }

    public init(
        recording: MeetingRecording,
        extracted: [RecordingActionItem] = [],
        addedCount: Int = 0,
        remindersCreated: [CalendarReminder] = []
    ) {
        self.recording = recording
        self.extracted = extracted
        self.addedCount = addedCount
        self.remindersCreated = remindersCreated
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        recording = try c.decode(MeetingRecording.self, forKey: .recording)
        extracted = try c.decodeIfPresent([RecordingActionItem].self, forKey: .extracted) ?? []
        addedCount = try c.decodeIfPresent(Int.self, forKey: .addedCount) ?? 0
        remindersCreated = try c.decodeIfPresent([CalendarReminder].self, forKey: .remindersCreated) ?? []
    }
}

public struct FuseExportResult: Codable, Sendable, Equatable, Hashable {
    public var recording: MeetingRecording
    public var pageId: String
    public var path: String
    public var created: Bool
    public var remindersCreated: [CalendarReminder]

    enum CodingKeys: String, CodingKey {
        case recording, path, created
        case pageId = "page_id"
        case remindersCreated = "reminders_created"
    }

    public init(
        recording: MeetingRecording,
        pageId: String = "",
        path: String = "",
        created: Bool = false,
        remindersCreated: [CalendarReminder] = []
    ) {
        self.recording = recording
        self.pageId = pageId
        self.path = path
        self.created = created
        self.remindersCreated = remindersCreated
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        recording = try c.decode(MeetingRecording.self, forKey: .recording)
        pageId = try c.decodeIfPresent(String.self, forKey: .pageId) ?? ""
        path = try c.decodeIfPresent(String.self, forKey: .path) ?? ""
        created = try c.decodeIfPresent(Bool.self, forKey: .created) ?? false
        remindersCreated = try c.decodeIfPresent([CalendarReminder].self, forKey: .remindersCreated) ?? []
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
    public var notesMd: String
    public var copilotContext: [RecordingCopilotHint]
    public var attendees: [RecordingAttendee]
    public var diarizationStatus: String
    public var speakerMap: [String: String]
    public var autoDetected: Bool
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
        case id, title, status, segments, attendees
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
        case notesMd = "notes_md"
        case copilotContext = "copilot_context"
        case diarizationStatus = "diarization_status"
        case speakerMap = "speaker_map"
        case autoDetected = "auto_detected"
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
        notesMd: String = "",
        copilotContext: [RecordingCopilotHint] = [],
        attendees: [RecordingAttendee] = [],
        diarizationStatus: String = "none",
        speakerMap: [String: String] = [:],
        autoDetected: Bool = false,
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
        self.notesMd = notesMd
        self.copilotContext = copilotContext
        self.attendees = attendees
        self.diarizationStatus = diarizationStatus
        self.speakerMap = speakerMap
        self.autoDetected = autoDetected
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
        notesMd = try c.decodeIfPresent(String.self, forKey: .notesMd) ?? ""
        copilotContext = try c.decodeIfPresent([RecordingCopilotHint].self, forKey: .copilotContext) ?? []
        attendees = try c.decodeIfPresent([RecordingAttendee].self, forKey: .attendees) ?? []
        diarizationStatus = try c.decodeIfPresent(String.self, forKey: .diarizationStatus) ?? "none"
        speakerMap = try c.decodeIfPresent([String: String].self, forKey: .speakerMap) ?? [:]
        autoDetected = try c.decodeIfPresent(Bool.self, forKey: .autoDetected) ?? false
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
    public var calendarEventId: String?
    public var notesMd: String?
    public var attendees: [RecordingAttendee]?
    public var autoDetected: Bool?
    public var diarizationStatus: String?

    enum CodingKeys: String, CodingKey {
        case title, attendees
        case sourceKind = "source_kind"
        case spaceId = "space_id"
        case hasSystemAudio = "has_system_audio"
        case calendarEventId = "calendar_event_id"
        case notesMd = "notes_md"
        case autoDetected = "auto_detected"
        case diarizationStatus = "diarization_status"
    }

    public init(
        title: String,
        sourceKind: String = RecordingSourceKind.meeting.rawValue,
        spaceId: String? = nil,
        hasSystemAudio: Bool = false,
        calendarEventId: String? = nil,
        notesMd: String? = nil,
        attendees: [RecordingAttendee]? = nil,
        autoDetected: Bool? = nil,
        diarizationStatus: String? = nil
    ) {
        self.title = title
        self.sourceKind = sourceKind
        self.spaceId = spaceId
        self.hasSystemAudio = hasSystemAudio
        self.calendarEventId = calendarEventId
        self.notesMd = notesMd
        self.attendees = attendees
        self.autoDetected = autoDetected
        self.diarizationStatus = diarizationStatus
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

public struct UpsertRecordingNotesBody: Codable, Sendable, Equatable {
    public var notesMd: String
    public var append: Bool

    enum CodingKeys: String, CodingKey {
        case append
        case notesMd = "notes_md"
    }

    public init(notesMd: String, append: Bool = false) {
        self.notesMd = notesMd
        self.append = append
    }
}

public struct FetchCopilotContextBody: Codable, Sendable, Equatable {
    public var query: String?
    public var recentTranscript: String?
    public var limit: Int?

    enum CodingKeys: String, CodingKey {
        case query, limit
        case recentTranscript = "recent_transcript"
    }

    public init(query: String? = nil, recentTranscript: String? = nil, limit: Int? = nil) {
        self.query = query
        self.recentTranscript = recentTranscript
        self.limit = limit
    }
}

public struct MatchSpeakersBody: Codable, Sendable, Equatable {
    public var clusters: [SpeakerClusterInput]
    public var attendeeHints: [RecordingAttendee]?
    public var threshold: Double?

    enum CodingKeys: String, CodingKey {
        case clusters, threshold
        case attendeeHints = "attendee_hints"
    }

    public init(
        clusters: [SpeakerClusterInput],
        attendeeHints: [RecordingAttendee]? = nil,
        threshold: Double? = nil
    ) {
        self.clusters = clusters
        self.attendeeHints = attendeeHints
        self.threshold = threshold
    }
}

public struct ExtractCommitmentsBody: Codable, Sendable, Equatable {
    public var createReminders: Bool

    enum CodingKeys: String, CodingKey {
        case createReminders = "create_reminders"
    }

    public init(createReminders: Bool = true) {
        self.createReminders = createReminders
    }
}

public struct FuseExportBody: Codable, Sendable, Equatable {
    public var targetPath: String?
    public var folder: String?
    public var syncReminders: Bool

    enum CodingKeys: String, CodingKey {
        case folder
        case targetPath = "target_path"
        case syncReminders = "sync_reminders"
    }

    public init(targetPath: String? = nil, folder: String? = nil, syncReminders: Bool = true) {
        self.targetPath = targetPath
        self.folder = folder
        self.syncReminders = syncReminders
    }
}

public struct UpsertVoiceprintBody: Codable, Sendable, Equatable {
    public var speakerName: String
    public var email: String?
    public var embedding: [Double]

    enum CodingKeys: String, CodingKey {
        case email, embedding
        case speakerName = "speaker_name"
    }

    public init(speakerName: String, email: String? = nil, embedding: [Double]) {
        self.speakerName = speakerName
        self.email = email
        self.embedding = embedding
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
        hasSystemAudio: Bool = false,
        calendarEventId: String? = nil,
        notesMd: String? = nil,
        attendees: [RecordingAttendee]? = nil,
        autoDetected: Bool? = nil,
        diarizationStatus: String? = nil
    ) -> APIRequest<MeetingRecording> {
        APIRequest(
            method: "POST",
            template: "/recordings",
            path: "/api/v1/recordings",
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

    /// PATCH /api/v1/recordings/{id}/notes
    public static func upsertNotes(
        id: String,
        notesMd: String,
        append: Bool = false
    ) -> APIRequest<MeetingRecording> {
        APIRequest(
            method: "PATCH",
            template: "/recordings/{id}/notes",
            path: "/api/v1/recordings/\(APIPath.escape(id))/notes",
            body: .json(UpsertRecordingNotesBody(notesMd: notesMd, append: append)),
            decode: .json
        )
    }

    /// POST /api/v1/recordings/{id}/copilot-context
    public static func fetchCopilotContext(
        id: String,
        query: String? = nil,
        recentTranscript: String? = nil,
        limit: Int? = nil
    ) -> APIRequest<LiveCopilotResult> {
        APIRequest(
            method: "POST",
            template: "/recordings/{id}/copilot-context",
            path: "/api/v1/recordings/\(APIPath.escape(id))/copilot-context",
            body: .json(FetchCopilotContextBody(
                query: query,
                recentTranscript: recentTranscript,
                limit: limit
            )),
            decode: .json
        )
    }

    /// POST /api/v1/recordings/{id}/match-speakers
    public static func matchSpeakers(
        id: String,
        clusters: [SpeakerClusterInput],
        attendeeHints: [RecordingAttendee]? = nil,
        threshold: Double? = nil
    ) -> APIRequest<MatchSpeakersResult> {
        APIRequest(
            method: "POST",
            template: "/recordings/{id}/match-speakers",
            path: "/api/v1/recordings/\(APIPath.escape(id))/match-speakers",
            body: .json(MatchSpeakersBody(
                clusters: clusters,
                attendeeHints: attendeeHints,
                threshold: threshold
            )),
            decode: .json
        )
    }

    /// POST /api/v1/recordings/{id}/extract-commitments
    public static func extractCommitments(
        id: String,
        createReminders: Bool = true
    ) -> APIRequest<ExtractCommitmentsResult> {
        APIRequest(
            method: "POST",
            template: "/recordings/{id}/extract-commitments",
            path: "/api/v1/recordings/\(APIPath.escape(id))/extract-commitments",
            body: .json(ExtractCommitmentsBody(createReminders: createReminders)),
            decode: .json
        )
    }

    /// POST /api/v1/recordings/{id}/fuse-export
    public static func fuseExport(
        id: String,
        targetPath: String? = nil,
        folder: String? = nil,
        syncReminders: Bool = true
    ) -> APIRequest<FuseExportResult> {
        APIRequest(
            method: "POST",
            template: "/recordings/{id}/fuse-export",
            path: "/api/v1/recordings/\(APIPath.escape(id))/fuse-export",
            body: .json(FuseExportBody(
                targetPath: targetPath,
                folder: folder,
                syncReminders: syncReminders
            )),
            decode: .json
        )
    }

    /// GET /api/v1/recordings/voiceprints
    public static func listVoiceprints() -> APIRequest<SpeakerVoiceprintListResponse> {
        APIRequest(
            method: "GET",
            template: "/recordings/voiceprints",
            path: "/api/v1/recordings/voiceprints",
            decode: .json
        )
    }

    /// POST /api/v1/recordings/voiceprints
    public static func upsertVoiceprint(
        speakerName: String,
        email: String? = nil,
        embedding: [Double]
    ) -> APIRequest<SpeakerVoiceprint> {
        APIRequest(
            method: "POST",
            template: "/recordings/voiceprints",
            path: "/api/v1/recordings/voiceprints",
            body: .json(UpsertVoiceprintBody(
                speakerName: speakerName,
                email: email,
                embedding: embedding
            )),
            decode: .json
        )
    }

    /// DELETE /api/v1/recordings/voiceprints/{id} (204 No Content)
    public static func deleteVoiceprint(id: String) -> APIRequest<APIEmpty> {
        APIRequest(
            method: "DELETE",
            template: "/recordings/voiceprints/{id}",
            path: "/api/v1/recordings/voiceprints/\(APIPath.escape(id))",
            decode: .empty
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
