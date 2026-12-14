import Foundation
import VesperClient

/// The files the running turn has changed so far and their `+/−` line counts, folded from the
/// turn's live run events. The live card's diff chip and the composer's diff dock both read it.
public struct ChatLiveDiffSummary: Sendable, Equatable {
    public typealias Hunk = CcCompDiffHunk
    public typealias Line = CcCompDiffLine
    public typealias LineKind = CcCompDiffLineKind

    /// A changed file with its counts and hunks (`hunks`, `isNewFile`), as the run inspector folds it.
    public typealias File = RunFilesLogic.RunFileEntry

    public var files: [File]

    public init(files: [File] = []) {
        self.files = files
    }

    public var isEmpty: Bool { files.isEmpty }
    public var additions: Int { files.reduce(0) { $0 + $1.additions } }
    public var deletions: Int { files.reduce(0) { $0 + $1.deletions } }

    /// Share of all changed lines that were added, 0...1.
    public var addedFraction: Double {
        let total = additions + deletions
        return total > 0 ? Double(additions) / Double(total) : 0
    }

    /// The file first written most recently, which the chip names while the turn is running.
    public var latestFile: File? { files.last }

    /// Files written by the turn's tool calls, in the order they were first written. Reads
    /// are left out.
    public static func fold(events: [ChatRunEvent], workspacePath: String? = nil) -> ChatLiveDiffSummary {
        guard events.contains(where: { $0.type == "tool_call" }) else { return ChatLiveDiffSummary() }
        let entries = CompanionActivityLogic.files(
            events: events.filter(isFoldInput).map(CompanionChatLiveLogic.apiEvent),
            workspacePath: workspacePath
        )
        return ChatLiveDiffSummary(files: entries.filter(\.isChanged))
    }

    /// Tool calls, plus the results of edits and writes (they carry the edit's line numbers).
    /// Other results are skipped so their output isn't re-encoded on every event flush.
    private static func isFoldInput(_ event: ChatRunEvent) -> Bool {
        guard event.type == "tool_result", case .string(let tool)? = event.payload["tool"] else { return event.type == "tool_call" }
        return ["Edit", "edit", "Write", "write"].contains { tool.hasSuffix($0) }
    }
}

extension RunFilesLogic.RunFileEntry {
    /// Share of this file's changed lines that were added, 0...1 (0 when nothing changed).
    public var addedFraction: Double {
        additions + deletions > 0 ? Double(additions) / Double(additions + deletions) : 0
    }
}
