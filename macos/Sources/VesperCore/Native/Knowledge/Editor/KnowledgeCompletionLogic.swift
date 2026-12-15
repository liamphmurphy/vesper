import Foundation
import VesperClient

// MARK: - Trigger & Candidate Models

/// Kind of completion triggered at the caret: `[[query` (page), `[[Target#query` (heading),
/// `[[Target^query` / `[[Target#^query` (block ID), `![[query` (embed) or `#query` (tag).
public typealias KnowledgeCompletionTriggerKind = KeCompletionTriggerKind

/// Active completion trigger detected at a UTF-16 caret offset. `replacementRange` covers the
/// delimiter, the query and any trailing `]]` after the caret.
public typealias KnowledgeCompletionTrigger = KeCompletionTrigger

extension KeCompletionTrigger {
    /// UTF-16 start offset of the trigger delimiter (`[[`, `![[`, or `#`), used for Escape dismissal tracking.
    public var triggerOffset: Int { Int(replacementRange.location) }
}

/// Candidate kind for filtering against a `KnowledgeCompletionTrigger`.
public typealias KnowledgeCompletionCandidateKind = KeCompletionCandidateKind

/// A single completion suggestion: the popup title, the value inserted into the syntax, a detail
/// line and an optional SF Symbol override (e.g. `film`, `waveform` for `![[` attachment types).
public typealias KnowledgeCompletionCandidate = KeCompletionCandidate

/// Result of accepting a completion candidate: exact UTF-16 range, text to insert, and resulting caret offset.
public typealias KnowledgeCompletionInsertion = KeCompletionInsertion

extension KeUtf16Range {
    public var nsRange: NSRange { NSRange(location: Int(location), length: Int(length)) }
}

// MARK: - Completion Logic

/// Rust-backed completion for `[[`, `![[`, and `#` triggers
/// (`domains/knowledge/editor/completion.rs`).
public enum KnowledgeCompletionLogic: Sendable {
    /// Detects an active `[[`, `![[`, or `#` completion trigger at `caretUTF16` (collapsed selection).
    /// Returns `nil` inside fenced code, frontmatter, inline code, escaped brackets, triple brackets, or link aliases.
    public static func matchTrigger(in text: String, caretUTF16: Int) -> KnowledgeCompletionTrigger? {
        guard caretUTF16 >= 0 else { return nil }
        return keCompletionMatchTrigger(text: text, caretUtf16: Int64(caretUTF16))
    }

    /// Filters `candidates` to those matching `trigger` and ranks them deterministically by relevance.
    public static func rankCandidates(
        _ candidates: [KnowledgeCompletionCandidate],
        for trigger: KnowledgeCompletionTrigger,
        limit: Int? = nil
    ) -> [KnowledgeCompletionCandidate] {
        let effectiveLimit = limit.flatMap { $0 >= 0 ? Int64($0) : nil }
        return keCompletionRankCandidates(candidates: candidates, trigger: trigger, limit: effectiveLimit)
    }

    /// Computes the exact UTF-16 replacement range, inserted text, and post-insertion caret offset.
    public static func insertion(
        for candidate: KnowledgeCompletionCandidate,
        trigger: KnowledgeCompletionTrigger
    ) -> KnowledgeCompletionInsertion {
        keCompletionInsertion(candidate: candidate, trigger: trigger)
    }

    /// Applies `insertion` to `text` using UTF-16 `NSRange` semantics.
    public static func apply(_ insertion: KnowledgeCompletionInsertion, to text: String) -> String {
        guard insertion.replacementRange.location >= 0, insertion.replacementRange.length >= 0 else {
            return text
        }
        return keCompletionApplyInsertion(insertion: insertion, text: text)
    }

    static func moveSelection(activeIndex: Int, candidateCount: Int, delta: Int) -> Int {
        Int(keCompletionMoveSelection(
            activeIndex: Int64(max(0, activeIndex)),
            candidateCount: Int64(max(0, candidateCount)),
            delta: Int64(delta)
        ))
    }
}

// MARK: - Completion Popup Session State

/// Pure state machine for keyboard navigation and Escape dismissal.
public struct KnowledgeCompletionSession: Sendable, Equatable {
    public var trigger: KnowledgeCompletionTrigger?
    public var candidates: [KnowledgeCompletionCandidate]
    public var activeIndex: Int
    public var dismissedAtOffset: Int?

    public var isOpen: Bool { trigger != nil }

    public init(
        trigger: KnowledgeCompletionTrigger? = nil,
        candidates: [KnowledgeCompletionCandidate] = [],
        activeIndex: Int = 0,
        dismissedAtOffset: Int? = nil
    ) {
        self.trigger = trigger
        self.candidates = candidates
        self.activeIndex = activeIndex
        self.dismissedAtOffset = dismissedAtOffset
    }

    public mutating func update(
        text: String,
        caretUTF16: Int,
        allCandidates: [KnowledgeCompletionCandidate],
        limit: Int? = 20
    ) {
        let next = KnowledgeCompletionLogic.matchTrigger(in: text, caretUTF16: caretUTF16)
        update(trigger: next, allCandidates: allCandidates, limit: limit)
    }

    public mutating func update(
        trigger next: KnowledgeCompletionTrigger?,
        allCandidates: [KnowledgeCompletionCandidate],
        limit: Int? = 20
    ) {
        guard let next else {
            dismissedAtOffset = nil
            close()
            return
        }
        if dismissedAtOffset == next.triggerOffset {
            return
        }
        let ranked = KnowledgeCompletionLogic.rankCandidates(allCandidates, for: next, limit: limit)
        if trigger?.triggerOffset != next.triggerOffset || trigger?.query != next.query || trigger?.kind != next.kind {
            activeIndex = 0
        } else if !ranked.isEmpty {
            activeIndex = min(activeIndex, ranked.count - 1)
        } else {
            activeIndex = 0
        }
        trigger = next
        candidates = ranked
    }

    public mutating func moveSelection(delta: Int) {
        guard !candidates.isEmpty else { return }
        activeIndex = KnowledgeCompletionLogic.moveSelection(
            activeIndex: activeIndex,
            candidateCount: candidates.count,
            delta: delta
        )
    }

    public mutating func dismiss() {
        dismissedAtOffset = trigger?.triggerOffset
        close()
    }

    public mutating func close() {
        trigger = nil
        candidates = []
        activeIndex = 0
    }

    public mutating func acceptActive() -> KnowledgeCompletionInsertion? {
        guard let trigger, activeIndex >= 0, activeIndex < candidates.count else { return nil }
        let insertion = KnowledgeCompletionLogic.insertion(for: candidates[activeIndex], trigger: trigger)
        close()
        return insertion
    }
}
