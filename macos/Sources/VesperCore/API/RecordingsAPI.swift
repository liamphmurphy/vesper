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
