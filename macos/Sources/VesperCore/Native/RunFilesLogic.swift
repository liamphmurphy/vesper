import Foundation
import VesperClient

// MARK: - Wire DTOs

fileprivate struct RFPathReq: Encodable {
    let path: String
}

fileprivate struct RFOptStringResp: Decodable {
    let value: String?
}

fileprivate struct RFSplitPathResp: Decodable {
    let fileName: String
    let directory: String
}

fileprivate struct RFLineReq: Encodable {
    let line: String
}

fileprivate struct RFHunkHeaderWire: Decodable {
    let oldStart: Int
    let newStart: Int
}

fileprivate struct RFOptHunkHeaderResp: Decodable {
    let header: RFHunkHeaderWire?
}

fileprivate struct RFPatchReq: Encodable {
    let patch: String
}

fileprivate struct RFDiffRowWire: Decodable {
    let id: Int
    let kind: String
    let text: String
    let oldLine: Int?
    let newLine: Int?

    func toModel() -> RunFilesLogic.DiffRow {
        RunFilesLogic.DiffRow(
            id: id,
            kind: RunFilesLogic.DiffRowKind(rawValue: kind) ?? .context,
            text: text,
            oldLine: oldLine,
            newLine: newLine
        )
    }
}

fileprivate struct RFDiffHunkWire: Decodable {
    let id: Int
    let header: String
    let oldStart: Int
    let newStart: Int
    let rows: [RFDiffRowWire]

    func toModel() -> RunFilesLogic.DiffHunk {
        RunFilesLogic.DiffHunk(
            id: id,
            header: header,
            oldStart: oldStart,
            newStart: newStart,
            rows: rows.map { $0.toModel() }
        )
    }
}

fileprivate struct RFRowsResp: Decodable {
    let rows: [RFDiffRowWire]
}

fileprivate struct RFHunksResp: Decodable {
    let hunks: [RFDiffHunkWire]
}

fileprivate struct RFSynthesizeReq: Encodable {
    let oldString: String
    let newString: String
    let startLine: Int
}

/// Changed/read file extraction, unified diff hunk parsing, edit diff synthesis, and Shiki language
/// detection for `RunFilesView`. Foundation-only for iOS-over-Tailscale portability.
public enum RunFilesLogic {
    public enum DiffRowKind: String, Sendable, Equatable {
        case hunk
        case meta
        case addition
        case deletion
        case context
    }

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

        public var isChanged: Bool { writes > 0 }

        public init(
            path: String,
            writes: Int,
            reads: Int,
            additions: Int,
            deletions: Int,
            language: String?,
            snippets: [FileChangeSnippet]
        ) {
            self.path = path
            let json = enToolsCall(
                op: "run_files.split_path",
                inputJson: RustBridge.encode(RFPathReq(path: path))
            )
            if let split = RustBridge.decode(RFSplitPathResp.self, from: json) {
                self.fileName = split.fileName
                self.directory = split.directory
            } else {
                self.fileName = path
                self.directory = ""
            }
            self.writes = writes
            self.reads = reads
            self.additions = additions
            self.deletions = deletions
            self.language = language
            self.snippets = snippets
        }
    }

    // MARK: - Language Detection (`web/lib/code-diff.ts`)

    /// Shiki language id for a file path, or nil when plain text.
    public static func language(forPath path: String) -> String? {
        let json = enToolsCall(
            op: "run_files.language_for_path",
            inputJson: RustBridge.encode(RFPathReq(path: path))
        )
        return RustBridge.decode(RFOptStringResp.self, from: json)?.value
    }

    // MARK: - Unified Diff Hunk Parsing

    /// Starting old/new line numbers from a `@@ -a,b +c,d @@` header, or nil if not a hunk header.
    public static func parseHunkHeader(_ line: String) -> (oldStart: Int, newStart: Int)? {
        let json = enToolsCall(
            op: "run_files.parse_hunk_header",
            inputJson: RustBridge.encode(RFLineReq(line: line))
        )
        guard let header = RustBridge.decode(RFOptHunkHeaderResp.self, from: json)?.header else { return nil }
        return (oldStart: header.oldStart, newStart: header.newStart)
    }

    /// Splits a unified diff into flat rows with old/new line numbers; prefix `+`/`-`/` ` is removed.
    public static func parsePatch(_ patch: String) -> [DiffRow] {
        let json = enToolsCall(
            op: "run_files.parse_patch",
            inputJson: RustBridge.encode(RFPatchReq(patch: patch))
        )
        return RustBridge.decode(RFRowsResp.self, from: json)?.rows.map { $0.toModel() } ?? []
    }

    /// Groups parsed rows into structured `DiffHunk` blocks.
    public static func parseHunks(_ patch: String) -> [DiffHunk] {
        let json = enToolsCall(
            op: "run_files.parse_hunks",
            inputJson: RustBridge.encode(RFPatchReq(patch: patch))
        )
        return RustBridge.decode(RFHunksResp.self, from: json)?.hunks.map { $0.toModel() } ?? []
    }

    /// Builds a unified hunk from an `Edit` tool's `old_string` -> `new_string` replacement,
    /// trimming common prefix/suffix lines into context rows around the changed middle.
    public static func synthesizeEditDiff(oldString: String, newString: String, startLine: Int = 1) -> DiffHunk {
        let req = RFSynthesizeReq(oldString: oldString, newString: newString, startLine: startLine)
        let json = enToolsCall(op: "run_files.synthesize_edit_diff", inputJson: RustBridge.encode(req))
        if let wire = RustBridge.decode(RFDiffHunkWire.self, from: json) {
            return wire.toModel()
        }
        return DiffHunk(id: 0, header: "@@ -\(startLine),0 +\(startLine),0 @@", oldStart: startLine, newStart: startLine, rows: [])
    }
}
