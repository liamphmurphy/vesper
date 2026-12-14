import Foundation
import VesperClient

// MARK: - Engineering rich blocks
//
// run and changeset live here; stacktrace in `ChatRichBlocksEngineering+Stacktrace.swift`; flame,
// logs and code-tour in `ChatRichBlocksEngineering+Profiles.swift`; cron in
// `ChatRichBlocksEngineering+Cron.swift`.
// Parsing and everything a card derives (summaries, folding, totals, markdown fallbacks) is the
// Rust core's (`vesper-client-rich-blocks`, `engineering`); these files only name the records.

// MARK: - run

/// A command and what it printed: one or more runs (a failing repro, then the passing fix).
public typealias ChatRunSpec = RbRun

extension RbRun: ChatRichBlockSpec {
    /// Test counts for a run.
    public typealias Summary = RbRunSummary
    /// One failing test.
    public typealias Failure = RbRunFailure
    /// Whether a run passed, from its exit code or, without one, its test counts.
    public typealias Outcome = RbRunOutcome
    public typealias Run = RbRunEntry

    public static func parse(_ code: String) -> Result<ChatRunSpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbRun(source: code) }
    }

    /// "850 ms", "2.41 s", "1 m 12 s", "1 h 4 m".
    public static func formatDuration(ms: Double) -> String {
        rbRunFormatDuration(ms: ms)
    }

    public var markdownFallback: String { rbRunMarkdownFallback(spec: self) }
}

extension RbRunSummary {
    public var total: Int64 { passed + failed + skipped }

    /// "14 passed · 1 failed · 2 skipped", naming only the counts that aren't zero.
    public var text: String { rbRunSummaryText(summary: self) }
}

extension RbRunEntry {
    /// Outcome, pill label, output line count and duration text, from one call.
    public var display: RbRunEntryDisplay { rbRunEntryDisplay(entry: self) }
    public var outcome: RbRunOutcome? { display.outcome }
    /// The pill text: "exit 1", or "failed"/"passed" when only the counts are known.
    public var outcomeLabel: String? { display.outcomeLabel }
    public var outputLineCount: Int { Int(display.outputLineCount) }
    public var durationText: String? { durationMs.map(rbRunFormatDuration(ms:)) }
}

// MARK: - changeset

/// The files a change touched.
public typealias ChatChangesetSpec = RbChangeset

extension RbChangeset: ChatRichBlockSpec {
    public typealias Status = RbChangeStatus
    public typealias File = RbChangesetFile

    /// Totals, the bars' scale and the header text ("4 files · +334 −41").
    public var summary: RbChangesetSummary { rbChangesetSummary(spec: self) }
    public var summaryText: String { summary.text }
    public var maxChangedLines: Int64 { summary.maxChangedLines }

    public static func parse(_ code: String) -> Result<ChatChangesetSpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbChangeset(source: code) }
    }

    public var markdownFallback: String { rbChangesetMarkdownFallback(spec: self) }
}

extension RbChangesetFile {
    /// The directory part with its trailing slash ("" at the root), dimmed in the card.
    public var directory: String { rbPathParts(path: path).directory }
    /// The file's name, emphasized in the card.
    public var fileName: String { rbPathParts(path: path).fileName }
    public var changedLines: Int64 { (additions ?? 0) + (deletions ?? 0) }
}

extension RbChangeStatus {
    public var rawValue: String {
        switch self {
        case .added: "added"
        case .modified: "modified"
        case .deleted: "deleted"
        case .renamed: "renamed"
        }
    }

    /// The badge letter.
    public var letter: String { rbChangeStatusLetter(status: self) }
}
