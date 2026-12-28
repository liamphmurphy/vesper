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
