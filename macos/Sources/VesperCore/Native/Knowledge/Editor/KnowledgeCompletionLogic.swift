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
}

/// Candidate kind for filtering against a `KnowledgeCompletionTrigger`.
public enum KnowledgeCompletionCandidateKind: Sendable, Equatable, Hashable {
    case page
    case heading
    case blockID
    case embed
    case tag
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
}

// MARK: - Completion Logic

/// Rust-backed port of `web/lib/knowledge-completion.ts` for `[[`, `![[`, and `#` triggers
/// (`domains/knowledge/editor/completion.rs`).
public enum KnowledgeCompletionLogic: Sendable {
    private struct RangeDTO: Codable {
        let location: Int
        let length: Int

        init(_ r: NSRange) {
            self.location = max(0, r.location)
            self.length = max(0, r.length)
        }

        var nsRange: NSRange { NSRange(location: location, length: length) }
    }

    private struct TriggerKindDTO: Codable {
        let type: String
        let target: String?
        let uses_hash_prefix: Bool?

        init(_ kind: KnowledgeCompletionTriggerKind) {
            switch kind {
            case .page:
                self.type = "page"; self.target = nil; self.uses_hash_prefix = nil
            case .heading(let target):
                self.type = "heading"; self.target = target; self.uses_hash_prefix = nil
            case .blockID(let target, let usesHashPrefix):
                self.type = "blockId"; self.target = target; self.uses_hash_prefix = usesHashPrefix
            case .embed:
                self.type = "embed"; self.target = nil; self.uses_hash_prefix = nil
            case .tag:
                self.type = "tag"; self.target = nil; self.uses_hash_prefix = nil
            }
        }

        var model: KnowledgeCompletionTriggerKind? {
            switch type {
            case "page": return .page
            case "heading": return .heading(target: target ?? "")
            case "blockId": return .blockID(target: target ?? "", usesHashPrefix: uses_hash_prefix ?? false)
            case "embed": return .embed
            case "tag": return .tag
            default: return nil
            }
        }
    }

    private struct TriggerDTO: Codable {
        let kind: TriggerKindDTO
        let query: String
        let replacement_range: RangeDTO

        init(_ t: KnowledgeCompletionTrigger) {
            self.kind = TriggerKindDTO(t.kind)
            self.query = t.query
            self.replacement_range = RangeDTO(t.replacementRange)
        }

        var model: KnowledgeCompletionTrigger? {
            guard let kindModel = kind.model else { return nil }
            return KnowledgeCompletionTrigger(
                kind: kindModel,
                query: query,
                replacementRange: replacement_range.nsRange
            )
        }
    }

    private struct CandidateDTO: Codable {
        let kind: String
        let title: String
        let insert_ref: String
        let detail: String
        let symbol_name: String?

        init(_ c: KnowledgeCompletionCandidate) {
            switch c.kind {
            case .page: self.kind = "page"
            case .heading: self.kind = "heading"
            case .blockID: self.kind = "blockId"
            case .embed: self.kind = "embed"
            case .tag: self.kind = "tag"
            }
            self.title = c.title
            self.insert_ref = c.insertRef
            self.detail = c.detail
            self.symbol_name = c.symbolName
        }

        var model: KnowledgeCompletionCandidate? {
            let k: KnowledgeCompletionCandidateKind
            switch kind {
            case "page": k = .page
            case "heading": k = .heading
            case "blockId": k = .blockID
            case "embed": k = .embed
            case "tag": k = .tag
            default: return nil
            }
            return KnowledgeCompletionCandidate(
                kind: k,
                title: title,
                insertRef: insert_ref,
                detail: detail,
                symbolName: symbol_name
            )
        }
    }

    private struct InsertionDTO: Codable {
        let replacement_range: RangeDTO
        let inserted_text: String
        let new_caret_utf16: Int

        init(_ i: KnowledgeCompletionInsertion) {
            self.replacement_range = RangeDTO(i.replacementRange)
            self.inserted_text = i.insertedText
            self.new_caret_utf16 = i.newCaretUTF16
        }

        var model: KnowledgeCompletionInsertion {
            KnowledgeCompletionInsertion(
                replacementRange: replacement_range.nsRange,
                insertedText: inserted_text,
                newCaretUTF16: new_caret_utf16
            )
        }
    }

    // MARK: Trigger Detection

    /// Detects an active `[[`, `![[`, or `#` completion trigger at `caretUTF16` (collapsed selection).
    /// Returns `nil` inside fenced code, frontmatter, inline code, escaped brackets, triple brackets, or link aliases.
    public static func matchTrigger(in text: String, caretUTF16: Int) -> KnowledgeCompletionTrigger? {
        guard caretUTF16 >= 0 else { return nil }
        struct Req: Encodable {
            let text: String
            let caret_utf16: Int
        }
        let json = knEditorCall(
            op: "completion.match_trigger",
            inputJson: RustBridge.encode(Req(text: text, caret_utf16: caretUTF16))
        )
        return RustBridge.decode(TriggerDTO?.self, from: json, fallback: nil)?.model
    }

    // MARK: Ranking & Filtering

    /// Filters `candidates` to those matching `trigger` and ranks them deterministically by relevance.
    public static func rankCandidates(
        _ candidates: [KnowledgeCompletionCandidate],
        for trigger: KnowledgeCompletionTrigger,
        limit: Int? = nil
    ) -> [KnowledgeCompletionCandidate] {
        struct Req: Encodable {
            let candidates: [CandidateDTO]
            let trigger: TriggerDTO
            let limit: Int?
        }
        let effectiveLimit = limit.flatMap { $0 >= 0 ? $0 : nil }
        let json = knEditorCall(
            op: "completion.rank_candidates",
            inputJson: RustBridge.encode(Req(
                candidates: candidates.map(CandidateDTO.init),
                trigger: TriggerDTO(trigger),
                limit: effectiveLimit
            ))
        )
        let dtos = RustBridge.decode([CandidateDTO].self, from: json, fallback: [])
        return dtos.compactMap(\.model)
    }

    // MARK: Insertion Calculation

    /// Computes the exact UTF-16 replacement range, inserted text, and post-insertion caret offset.
    public static func insertion(
        for candidate: KnowledgeCompletionCandidate,
        trigger: KnowledgeCompletionTrigger
    ) -> KnowledgeCompletionInsertion {
        struct Req: Encodable {
            let candidate: CandidateDTO
            let trigger: TriggerDTO
        }
        let json = knEditorCall(
            op: "completion.insertion",
            inputJson: RustBridge.encode(Req(candidate: CandidateDTO(candidate), trigger: TriggerDTO(trigger)))
        )
        if let dto = RustBridge.decode(InsertionDTO.self, from: json) {
            return dto.model
        }
        return KnowledgeCompletionInsertion(
            replacementRange: trigger.replacementRange,
            insertedText: candidate.insertRef,
            newCaretUTF16: trigger.replacementRange.location
        )
    }

    /// Applies `insertion` to `text` using UTF-16 `NSRange` semantics.
    public static func apply(_ insertion: KnowledgeCompletionInsertion, to text: String) -> String {
        guard insertion.replacementRange.location >= 0, insertion.replacementRange.length >= 0 else {
            return text
        }
        struct Req: Encodable {
            let insertion: InsertionDTO
            let text: String
        }
        let json = knEditorCall(
            op: "completion.apply_insertion",
            inputJson: RustBridge.encode(Req(insertion: InsertionDTO(insertion), text: text))
        )
        return RustBridge.decode(String.self, from: json, fallback: text)
    }

    static func moveSelection(activeIndex: Int, candidateCount: Int, delta: Int) -> Int {
        struct Req: Encodable {
            let active_index: Int
            let candidate_count: Int
            let delta: Int
        }
        let json = knEditorCall(
            op: "completion.move_selection",
            inputJson: RustBridge.encode(Req(active_index: activeIndex, candidate_count: candidateCount, delta: delta))
        )
        return RustBridge.decode(Int.self, from: json, fallback: 0)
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
