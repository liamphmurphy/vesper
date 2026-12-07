import Foundation
import VesperClient

// MARK: - Trigger & Candidate Models

/// Kind of completion triggered at the caret, porting and extending `web/lib/knowledge-completion.ts`.
public enum KnowledgeCompletionTriggerKind: Sendable, Equatable, Hashable {
    /// `[[query` — page link completion.
    case page
    /// `[[Target#query` — heading completion within `target` (empty `target` means current document).
    case heading(target: String)
    /// `[[Target^query` or `[[Target#^query` — block ID completion within `target`.
    case blockID(target: String, usesHashPrefix: Bool)
    /// `![[query` — embed/asset completion.
    case embed
    /// `#query` — tag completion.
    case tag

    var keKind: KeCompletionTriggerKind {
        switch self {
        case .page: .page
        case .heading(let target): .heading(target: target)
        case .blockID(let target, let usesHashPrefix): .blockId(target: target, usesHashPrefix: usesHashPrefix)
        case .embed: .embed
        case .tag: .tag
        }
    }

    init(_ ke: KeCompletionTriggerKind) {
        switch ke {
        case .page: self = .page
        case .heading(let target): self = .heading(target: target)
        case .blockId(let target, let usesHashPrefix): self = .blockID(target: target, usesHashPrefix: usesHashPrefix)
        case .embed: self = .embed
        case .tag: self = .tag
        }
    }
}

/// Active completion trigger detected at a UTF-16 caret offset.
public struct KnowledgeCompletionTrigger: Sendable, Equatable, Hashable {
    public let kind: KnowledgeCompletionTriggerKind
    /// Text typed after the trigger delimiter, used to filter/rank candidates.
    public let query: String
    /// Full UTF-16 range to replace when accepting a candidate (including any trailing `]]` after the caret).
    public let replacementRange: NSRange
    /// UTF-16 start offset of the trigger delimiter (`[[`, `![[`, or `#`), used for Escape dismissal tracking.
    public var triggerOffset: Int { replacementRange.location }

    public init(kind: KnowledgeCompletionTriggerKind, query: String, replacementRange: NSRange) {
        self.kind = kind
        self.query = query
        self.replacementRange = replacementRange
    }

    var keTrigger: KeCompletionTrigger {
        KeCompletionTrigger(
            kind: kind.keKind,
            query: query,
            replacementRange: KeUtf16Range(location: Int64(max(0, replacementRange.location)), length: Int64(max(0, replacementRange.length)))
        )
    }

    init(_ ke: KeCompletionTrigger) {
        self.init(
            kind: KnowledgeCompletionTriggerKind(ke.kind),
            query: ke.query,
            replacementRange: NSRange(location: Int(ke.replacementRange.location), length: Int(ke.replacementRange.length))
        )
    }
}

/// Candidate kind for filtering against a `KnowledgeCompletionTrigger`.
public enum KnowledgeCompletionCandidateKind: Sendable, Equatable, Hashable {
    case page
    case heading
    case blockID
    case embed
    case tag

    var keKind: KeCompletionCandidateKind {
        switch self {
        case .page: .page
        case .heading: .heading
        case .blockID: .blockId
        case .embed: .embed
        case .tag: .tag
        }
    }

    init(_ ke: KeCompletionCandidateKind) {
        switch ke {
        case .page: self = .page
        case .heading: self = .heading
        case .blockId: self = .blockID
        case .embed: self = .embed
        case .tag: self = .tag
        }
    }
}

/// A single completion suggestion item.
public struct KnowledgeCompletionCandidate: Sendable, Equatable, Hashable {
    public let kind: KnowledgeCompletionCandidateKind
    /// Display title shown in the popup (e.g. note title, heading text, asset name, tag name).
    public let title: String
    /// Value inserted into the syntax (e.g. note path, heading text, block id without `^`, asset ref, tag without `#`).
    public let insertRef: String
    /// Secondary detail line (e.g. folder path, MIME type, usage count).
    public let detail: String
    /// Optional SF Symbol name override (e.g. `film`, `waveform`, `doc.richtext` for `![[` attachment types).
    public let symbolName: String?

    public init(
        kind: KnowledgeCompletionCandidateKind,
        title: String,
        insertRef: String,
        detail: String = "",
        symbolName: String? = nil
    ) {
        self.kind = kind
        self.title = title
        self.insertRef = insertRef
        self.detail = detail
        self.symbolName = symbolName
    }

    var keCandidate: KeCompletionCandidate {
        KeCompletionCandidate(kind: kind.keKind, title: title, insertRef: insertRef, detail: detail, symbolName: symbolName)
    }

    init(_ ke: KeCompletionCandidate) {
        self.init(
            kind: KnowledgeCompletionCandidateKind(ke.kind),
            title: ke.title,
            insertRef: ke.insertRef,
            detail: ke.detail,
            symbolName: ke.symbolName
        )
    }
}

/// Result of accepting a completion candidate: exact UTF-16 range, text to insert, and resulting caret offset.
public struct KnowledgeCompletionInsertion: Sendable, Equatable, Hashable {
    public let replacementRange: NSRange
    public let insertedText: String
    public let newCaretUTF16: Int

    public init(replacementRange: NSRange, insertedText: String, newCaretUTF16: Int) {
        self.replacementRange = replacementRange
        self.insertedText = insertedText
        self.newCaretUTF16 = newCaretUTF16
    }

    var keInsertion: KeCompletionInsertion {
        KeCompletionInsertion(
            replacementRange: KeUtf16Range(location: Int64(max(0, replacementRange.location)), length: Int64(max(0, replacementRange.length))),
            insertedText: insertedText,
            newCaretUtf16: Int64(newCaretUTF16)
        )
    }

    init(_ ke: KeCompletionInsertion) {
        self.init(
            replacementRange: NSRange(location: Int(ke.replacementRange.location), length: Int(ke.replacementRange.length)),
            insertedText: ke.insertedText,
            newCaretUTF16: Int(ke.newCaretUtf16)
        )
    }
}

// MARK: - Completion Logic

/// Rust-backed port of `web/lib/knowledge-completion.ts` for `[[`, `![[`, and `#` triggers
/// (`domains/knowledge/editor/completion.rs`).
public enum KnowledgeCompletionLogic: Sendable {
    /// Detects an active `[[`, `![[`, or `#` completion trigger at `caretUTF16` (collapsed selection).
    /// Returns `nil` inside fenced code, frontmatter, inline code, escaped brackets, triple brackets, or link aliases.
    public static func matchTrigger(in text: String, caretUTF16: Int) -> KnowledgeCompletionTrigger? {
        guard caretUTF16 >= 0 else { return nil }
        return keCompletionMatchTrigger(text: text, caretUtf16: Int64(caretUTF16))
            .map(KnowledgeCompletionTrigger.init)
    }

    /// Filters `candidates` to those matching `trigger` and ranks them deterministically by relevance.
    public static func rankCandidates(
        _ candidates: [KnowledgeCompletionCandidate],
        for trigger: KnowledgeCompletionTrigger,
        limit: Int? = nil
    ) -> [KnowledgeCompletionCandidate] {
        let effectiveLimit = limit.flatMap { $0 >= 0 ? Int64($0) : nil }
        return keCompletionRankCandidates(
            candidates: candidates.map(\.keCandidate),
            trigger: trigger.keTrigger,
            limit: effectiveLimit
        ).map(KnowledgeCompletionCandidate.init)
    }

    /// Computes the exact UTF-16 replacement range, inserted text, and post-insertion caret offset.
    public static func insertion(
        for candidate: KnowledgeCompletionCandidate,
        trigger: KnowledgeCompletionTrigger
    ) -> KnowledgeCompletionInsertion {
        KnowledgeCompletionInsertion(keCompletionInsertion(candidate: candidate.keCandidate, trigger: trigger.keTrigger))
    }

    /// Applies `insertion` to `text` using UTF-16 `NSRange` semantics.
    public static func apply(_ insertion: KnowledgeCompletionInsertion, to text: String) -> String {
        guard insertion.replacementRange.location >= 0, insertion.replacementRange.length >= 0 else {
            return text
        }
        return keCompletionApplyInsertion(insertion: insertion.keInsertion, text: text)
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

/// Pure state machine for keyboard navigation and Escape dismissal (mirrors `Completion` in `web/lib/knowledge-completion.ts`).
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
