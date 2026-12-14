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

    /// Files written by the turn's tool calls, in first-written order. Pass `includeHunks: false`
    /// when only counts and file names are needed.
    public static func fold(events: [ChatRunEvent], workspacePath: String? = nil, includeHunks: Bool = true) -> ChatLiveDiffSummary {
        guard events.contains(where: { $0.type == "tool_call" && isTool($0, writeSuffixes) }) else { return ChatLiveDiffSummary() }
        let inputs = events.filter {
            ($0.type == "tool_call" && (isTool($0, writeSuffixes) || isTool($0, readSuffixes)))
                || (includeHunks && $0.type == "tool_result" && isTool($0, writeSuffixes))
        }
        let entries = CompanionActivityLogic.files(events: inputs.map(CompanionChatLiveLogic.apiEvent), workspacePath: workspacePath, includeHunks: includeHunks)
        return ChatLiveDiffSummary(files: entries.filter(\.isChanged))
    }

    private static let writeSuffixes = ["Edit", "edit", "Write", "write"]
    private static let readSuffixes = ["Read", "read", "read_file"]

    private static func isTool(_ event: ChatRunEvent, _ suffixes: [String]) -> Bool {
        guard case .string(let tool)? = event.payload["tool"] else { return false }
        return suffixes.contains { tool.hasSuffix($0) }
    }
}

extension RunFilesLogic.RunFileEntry {
    /// Share of this file's changed lines that were added, 0...1 (0 when nothing changed).
    public var addedFraction: Double {
        additions + deletions > 0 ? Double(additions) / Double(additions + deletions) : 0
    }
}
