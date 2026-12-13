import Foundation

/// The files the running turn has changed so far and their `+/−` line counts, folded from the
/// turn's live run events. The live card's diff chip and the composer's diff dock both read it.
public struct ChatLiveDiffSummary: Sendable, Equatable {
    public struct File: Sendable, Equatable, Identifiable {
        public var id: String { path }
        public var path: String
        public var fileName: String
        public var directory: String
        public var additions: Int
        public var deletions: Int

        public init(path: String, fileName: String, directory: String, additions: Int, deletions: Int) {
            self.path = path
            self.fileName = fileName
            self.directory = directory
            self.additions = additions
            self.deletions = deletions
        }

        /// Share of this file's changed lines that were added, 0...1 (0 when nothing changed).
        public var addedFraction: Double {
            let total = additions + deletions
            return total > 0 ? Double(additions) / Double(total) : 0
        }
    }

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
            events: events.filter { $0.type == "tool_call" }.map(CompanionChatLiveLogic.apiEvent),
            workspacePath: workspacePath
        )
        return ChatLiveDiffSummary(files: entries.filter(\.isChanged).map {
            File(path: $0.path, fileName: $0.fileName, directory: $0.directory, additions: $0.additions, deletions: $0.deletions)
        })
    }
}
