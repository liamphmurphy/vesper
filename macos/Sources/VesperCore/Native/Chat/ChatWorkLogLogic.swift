import Foundation
import VesperClient

extension TaWorkLogChapter: Identifiable {}

extension TaWorkLogNote: Identifiable {}

extension TaWorkLogEntry: Identifiable {
    public var id: String {
        switch self {
        case .thought(let block): "thought-\(block.seq)"
        case .note(let note): "note-\(note.id)"
        case .step(let step, _): "step-\(step.key)"
        }
    }
}

extension TaWorkLogCounts {
    public var isEmpty: Bool { thoughts == 0 && notes == 0 && steps == 0 }
}

/// Folds a turn's reasoning blocks, work notes and tool steps into the one chronological
/// timeline the chat shows in place of a thinking box, rail-marked notes and a steps card.
/// The merge lives in the Rust client core (`turn_activity/work_log.rs`).
public enum ChatWorkLogLogic {
}
