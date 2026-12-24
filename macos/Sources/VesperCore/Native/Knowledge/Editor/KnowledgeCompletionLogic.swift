import Foundation
import VesperClient

// MARK: - Trigger & Candidate Models

/// Active completion trigger detected at a UTF-16 caret offset. `replacementRange` covers the
/// delimiter, the query and any trailing `]]` after the caret.
public typealias KnowledgeCompletionTrigger = KeCompletionTrigger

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
}

// MARK: - Completion Popup Session State

