import Foundation
import VesperClient

/// A work note (what a persona says between tool calls) as one row of a turn's work log.
public typealias ChatWorkLogNote = TaWorkLogNote

/// One row of a turn's work log: everything the turn did or said that isn't the answer.
/// `.step`'s `showsIntent` is false when the step's intent line repeats a note already in the log.
public typealias ChatWorkLogEntry = TaWorkLogEntry

public typealias ChatWorkLogCounts = TaWorkLogCounts

/// A work note and the thoughts and steps that followed it until the next note.
public typealias ChatWorkLogChapter = TaWorkLogChapter

/// A work log grouped by its notes; no chapters when the turn said nothing between tool calls.
public typealias ChatWorkLogChapters = TaWorkLogChapters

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
    /// A note closes when the tool call after it starts, and the two events reach the client a
    /// moment apart, so a note sorts this far ahead of its own timestamp.
    public static var noteLead: TimeInterval { taWorkLogNoteLead() }

    /// The turn's rows in the order they happened. Steps keep their own order; thoughts and
    /// notes slot in by time. A planned step that hasn't started sorts after everything.
    public static func entries(
        thoughts: [ChatThinkingBlock],
        notes: [ChatWorkLogNote],
        steps: [ChatTurnStep]
    ) -> [ChatWorkLogEntry] {
        taWorkLogEntries(thoughts: thoughts, notes: notes, steps: steps)
    }

    /// Groups `entries` (as `entries(thoughts:notes:steps:)` returns them) under the notes that
    /// lead them. Planned steps that haven't started stay out of the chapters, in `planned`.
    public static func chapters(_ entries: [ChatWorkLogEntry]) -> ChatWorkLogChapters {
        taWorkLogChapters(entries: entries)
    }

    public static func counts(_ entries: [ChatWorkLogEntry]) -> ChatWorkLogCounts {
        taWorkLogCounts(entries: entries)
    }

    /// "3 thoughts · 2 notes · 2 steps", leaving out what the turn didn't have.
    public static func summary(_ counts: ChatWorkLogCounts) -> String {
        taWorkLogSummary(counts: counts)
    }

    /// The notes a running turn has already said: its closed text segments, oldest first.
    /// `seenAt` holds when the client first saw each segment close, by index.
    public static func liveNotes(settled: [String], seenAt: [Int: TimeInterval]) -> [ChatWorkLogNote] {
        settled.enumerated().compactMap { index, text in
            let note = ChatWorkNoteLogic.tagged(text)
            guard !note.body.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
            return ChatWorkLogNote(id: "live-\(index)", text: note.body, tag: note.tag, at: seenAt[index])
        }
    }

    /// A stored work note message as a log row.
    public static func storedNote(id: String, bodyMd: String, createdAt: String) -> ChatWorkLogNote {
        let note = ChatWorkNoteLogic.tagged(bodyMd)
        return ChatWorkLogNote(id: id, text: note.body, tag: note.tag, at: APIDate.epoch(createdAt))
    }
}
