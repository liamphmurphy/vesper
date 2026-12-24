import Foundation
import VesperClient

/// Changed/read file extraction, unified diff hunk parsing, edit diff synthesis, and Shiki language
/// detection for `RunFilesView`. Foundation-only for iOS-over-Tailscale portability.
public enum RunFilesLogic {
    public typealias DiffRowKind = EnTlDiffRowKind

    public struct DiffRow: Sendable, Equatable, Identifiable {
        public var id: Int
        public var kind: DiffRowKind
        public var text: String
        public var oldLine: Int?
        public var newLine: Int?

        public init(id: Int, kind: DiffRowKind, text: String, oldLine: Int? = nil, newLine: Int? = nil) {
            self.id = id
            self.kind = kind
            self.text = text
            self.oldLine = oldLine
            self.newLine = newLine
        }

        fileprivate init(rust row: EnTlDiffRow) {
            self.id = Int(row.id)
            self.kind = DiffRowKind(rawValue: row.kind) ?? .context
            self.text = row.text
            self.oldLine = row.oldLine.map(Int.init)
            self.newLine = row.newLine.map(Int.init)
        }
    }

    public struct DiffHunk: Sendable, Equatable, Identifiable {
        public var id: Int
        public var header: String
        public var oldStart: Int
        public var newStart: Int
        public var rows: [DiffRow]

        public init(id: Int, header: String, oldStart: Int, newStart: Int, rows: [DiffRow]) {
            self.id = id
            self.header = header
            self.oldStart = oldStart
            self.newStart = newStart
            self.rows = rows
        }

        fileprivate init(rust hunk: EnTlDiffHunk) {
            self.id = Int(hunk.id)
            self.header = hunk.header
            self.oldStart = Int(hunk.oldStart)
            self.newStart = Int(hunk.newStart)
            self.rows = hunk.rows.map(DiffRow.init(rust:))
        }
    }

    public struct FileChangeSnippet: Sendable, Equatable, Identifiable {
        public var id: String
        public var eventSeq: Int
        public var tool: String
        public var isWrite: Bool
        public var hunks: [DiffHunk]
        public var code: String?
        public var additions: Int
        public var deletions: Int

        public init(
            id: String,
            eventSeq: Int,
            tool: String,
            isWrite: Bool,
            hunks: [DiffHunk] = [],
            code: String? = nil,
            additions: Int = 0,
            deletions: Int = 0
        ) {
            self.id = id
            self.eventSeq = eventSeq
            self.tool = tool
            self.isWrite = isWrite
            self.hunks = hunks
            self.code = code
            self.additions = additions
            self.deletions = deletions
        }
    }

    public struct RunFileEntry: Sendable, Equatable, Identifiable {
        public var id: String { path }
        public var path: String
        public var fileName: String
        public var directory: String
        public var writes: Int
        public var reads: Int
        public var additions: Int
        public var deletions: Int
        public var language: String?
        public var snippets: [FileChangeSnippet]
        /// One compact hunk per edit or write, in the order the run made them.
        public var hunks: [CcCompDiffHunk]
        /// The run's first write was a whole-file write of a file it never read.
        public var isNewFile: Bool

        public var isChanged: Bool { writes > 0 }

        public init(
            path: String,
            writes: Int,
            reads: Int,
            additions: Int,
            deletions: Int,
            language: String?,
            snippets: [FileChangeSnippet],
            hunks: [CcCompDiffHunk] = [],
            isNewFile: Bool = false
        ) {
            self.path = path
            let split = enTlRfSplitPath(path: path)
            self.fileName = split.fileName
            self.directory = split.directory
            self.writes = writes
            self.reads = reads
            self.additions = additions
            self.deletions = deletions
            self.language = language
            self.snippets = snippets
            self.hunks = hunks
            self.isNewFile = isNewFile
        }
    }
}

extension EnTlDiffRowKind: RawRepresentable {
    public var rawValue: String {
        switch self {
        case .hunk: "hunk"
        case .meta: "meta"
        case .addition: "addition"
        case .deletion: "deletion"
        case .context: "context"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "hunk": self = .hunk
        case "meta": self = .meta
        case "addition": self = .addition
        case "deletion": self = .deletion
        case "context": self = .context
        default: return nil
        }
    }
}
