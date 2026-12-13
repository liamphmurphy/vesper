import Foundation

/// A work note (what a persona says between tool calls) as one row of a turn's work log.
public struct ChatWorkLogNote: Equatable, Sendable, Identifiable {
    public var id: String
    /// The note's Markdown without its `New approach:` / `Surprise:` prefix.
    public var text: String
    public var tag: ChatIntentTag?
    /// When the note closed (epoch seconds), used to place it among the turn's steps.
    public var at: TimeInterval?

    public init(id: String, text: String, tag: ChatIntentTag? = nil, at: TimeInterval? = nil) {
        self.id = id
        self.text = text
        self.tag = tag
        self.at = at
    }
}

/// One row of a turn's work log: everything the turn did or said that isn't the answer.
public enum ChatWorkLogEntry: Equatable, Sendable, Identifiable {
    case thought(ChatThinkingBlock)
    case note(ChatWorkLogNote)
    /// `showsIntent` is false when the step's intent line repeats a note already in the log.
    case step(ChatTurnStep, showsIntent: Bool)

    public var id: String {
        switch self {
        case .thought(let block): "thought-\(block.seq)"
        case .note(let note): "note-\(note.id)"
        case .step(let step, _): "step-\(step.key)"
        }
    }
}

public struct ChatWorkLogCounts: Equatable, Sendable {
    public var thoughts = 0
    public var notes = 0
    public var steps = 0

    public init(thoughts: Int = 0, notes: Int = 0, steps: Int = 0) {
        self.thoughts = thoughts
        self.notes = notes
        self.steps = steps
    }

    public var isEmpty: Bool { thoughts == 0 && notes == 0 && steps == 0 }
}

/// Folds a turn's reasoning blocks, work notes and tool steps into the one chronological
/// timeline the chat shows in place of a thinking box, rail-marked notes and a steps card.
public enum ChatWorkLogLogic {
    /// A note closes when the tool call after it starts, and the two events reach the client a
    /// moment apart, so a note sorts this far ahead of its own timestamp.
    public static let noteLead: TimeInterval = 0.3

    /// The turn's rows in the order they happened. Steps keep their own order; thoughts and
    /// notes slot in by time. A planned step that hasn't started sorts after everything.
    public static func entries(
        thoughts: [ChatThinkingBlock],
        notes: [ChatWorkLogNote],
        steps: [ChatTurnStep]
    ) -> [ChatWorkLogEntry] {
        struct Keyed {
            var time: TimeInterval
            var rank: Int
            var order: Int
            var entry: ChatWorkLogEntry
        }

        let noteTexts = Set(notes.map { normalized($0.text) }.filter { !$0.isEmpty })
        var keyed: [Keyed] = []
        var order = 0
        func add(_ time: TimeInterval, _ rank: Int, _ entry: ChatWorkLogEntry) {
            keyed.append(Keyed(time: time, rank: rank, order: order, entry: entry))
            order += 1
        }

        var previousStepTime: TimeInterval = -.infinity
        for step in steps {
            let time: TimeInterval
            if let started = step.startedAt {
                time = max(started, previousStepTime)
            } else if step.state == .planned {
                time = .infinity
            } else {
                time = previousStepTime
            }
            previousStepTime = time == .infinity ? previousStepTime : time
            let intent = normalized(step.intent ?? "")
            add(time, 1, .step(step, showsIntent: !intent.isEmpty && !noteTexts.contains(intent)))
        }
        for block in thoughts {
            add(block.at, 0, .thought(block))
        }
        for note in notes {
            add(note.at.map { $0 - noteLead } ?? .infinity, 0, .note(note))
        }

        return keyed
            .sorted { a, b in
                if a.time != b.time { return a.time < b.time }
                if a.rank != b.rank { return a.rank < b.rank }
                return a.order < b.order
            }
            .map(\.entry)
    }

    public static func counts(_ entries: [ChatWorkLogEntry]) -> ChatWorkLogCounts {
        var counts = ChatWorkLogCounts()
        for entry in entries {
            switch entry {
            case .thought: counts.thoughts += 1
            case .note: counts.notes += 1
            case .step: counts.steps += 1
            }
        }
        return counts
    }

    /// "3 thoughts · 2 notes · 2 steps", leaving out what the turn didn't have.
    public static func summary(_ counts: ChatWorkLogCounts) -> String {
        var parts: [String] = []
        if counts.thoughts > 0 { parts.append("\(counts.thoughts) \(counts.thoughts == 1 ? "thought" : "thoughts")") }
        if counts.notes > 0 { parts.append("\(counts.notes) \(counts.notes == 1 ? "note" : "notes")") }
        if counts.steps > 0 { parts.append("\(counts.steps) \(counts.steps == 1 ? "step" : "steps")") }
        return parts.joined(separator: " · ")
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

    private static func normalized(_ text: String) -> String {
        text.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
    }
}
