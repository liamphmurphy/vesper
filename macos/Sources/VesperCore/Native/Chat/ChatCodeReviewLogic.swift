import Foundation

/// Pure logic for the native Chat Code Review inspector (`chat.code`), matching `web/lib/code-review.ts`.
public enum ChatCodeReviewLogic {
    public enum Mode: String, CaseIterable, Sendable, Identifiable {
        case branch
        case turn

        public var id: String { rawValue }
        public var label: String {
            switch self {
            case .branch: "Branch"
            case .turn: "Last turn"
            }
        }
    }

    public enum CommentSide: String, Sendable, Equatable, Hashable {
        case new
        case old
    }

    public struct LineComment: Sendable, Equatable, Identifiable {
        public let path: String
        public let line: Int
        public let side: CommentSide
        public let code: String
        public var body: String

        public var id: String { "\(side.rawValue):\(path):\(line)" }

        public init(path: String, line: Int, side: CommentSide, code: String, body: String) {
            self.path = path
            self.line = line
            self.side = side
            self.code = code
            self.body = body
        }
    }

    public struct FileGroup: Sendable, Equatable, Identifiable {
        public let dir: String
        public let files: [API.ChatCodeChange]
        public var id: String { dir }
    }

    public enum DiffDisplayItem: Sendable, Equatable, Identifiable {
        case hunkHeader(hunkId: Int, header: String)
        case row(hunkId: Int, row: RunFilesLogic.DiffRow, tokenIndex: Int?)

        public var id: String {
            switch self {
            case .hunkHeader(let hunkId, _): "h:\(hunkId)"
            case .row(let hunkId, let row, _): "r:\(hunkId):\(row.id)"
            }
        }
    }

    /// Flattens parsed hunks into a single virtualizable sequence with precomputed Shiki line indices
    /// so SwiftUI's `LazyVStack` only materializes visible diff rows.
    public static func flattenHunks(_ hunks: [RunFilesLogic.DiffHunk]) -> [DiffDisplayItem] {
        var items: [DiffDisplayItem] = []
        items.reserveCapacity(hunks.reduce(0) { $0 + 1 + $1.rows.count })
        for hunk in hunks {
            items.append(.hunkHeader(hunkId: hunk.id, header: hunk.header))
            var tokenIndex = 0
            for row in hunk.rows {
                if row.kind != .hunk && row.kind != .meta {
                    items.append(.row(hunkId: hunk.id, row: row, tokenIndex: tokenIndex))
                    tokenIndex += 1
                } else {
                    items.append(.row(hunkId: hunk.id, row: row, tokenIndex: nil))
                }
            }
        }
        return items
    }

    /// Fast deterministic FNV-1a 64-bit fingerprint for keying parsed hunk & highlight caches.
    public static func contentFingerprint(_ text: String?) -> UInt64 {
        guard let text else { return 0 }
        var hash: UInt64 = 14695981039346656037
        for byte in text.utf8 {
            hash ^= UInt64(byte)
            hash &*= 1099511628211
        }
        return hash
    }

    public static func commentKey(path: String, line: Int, side: CommentSide) -> String {
        "\(side.rawValue):\(path):\(line)"
    }

    public static func repoName(_ url: String) -> String {
        var out = url
        if out.hasPrefix("https://github.com/") {
            out = String(out.dropFirst("https://github.com/".count))
        } else if out.hasPrefix("git@github.com:") {
            out = String(out.dropFirst("git@github.com:".count))
        }
        if out.hasSuffix(".git") {
            out = String(out.dropLast(4))
        }
        return out
    }

    public static func baseName(_ path: String) -> String {
        guard let slash = path.lastIndex(of: "/") else { return path }
        return String(path[path.index(after: slash)...])
    }

    public static func totals(for files: [API.ChatCodeChange]) -> (additions: Int, deletions: Int) {
        files.reduce(into: (0, 0)) { acc, file in
            acc.0 += file.additions
            acc.1 += file.deletions
        }
    }

    public static func groupedFiles(_ files: [API.ChatCodeChange]) -> [FileGroup] {
        var byDir: [String: [API.ChatCodeChange]] = [:]
        for file in files {
            let dir: String
            if let slash = file.path.lastIndex(of: "/") {
                dir = String(file.path[..<slash])
            } else {
                dir = ""
            }
            byDir[dir, default: []].append(file)
        }
        return byDir.keys.sorted().map { dir in
            FileGroup(dir: dir, files: (byDir[dir] ?? []).sorted { $0.path < $1.path })
        }
    }

    /// Formats pending line comments into a single review message anchored to `file:line`,
    /// matching `web/lib/code-review.ts:reviewMessage`.
    public static func reviewMessage(comments: [LineComment], branch: String?) -> String {
        let kept = comments.filter { !$0.body.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        guard !kept.isEmpty else { return "" }
        let sorted = kept.sorted { a, b in
            if a.path != b.path { return a.path < b.path }
            return a.line < b.line
        }
        let parts: [String] = sorted.map { c in
            let whereStr = "`\(c.path):\(c.line)`\(c.side == .old ? " (removed line)" : "")"
            let trimmedCode = c.code.trimmingCharacters(in: .whitespacesAndNewlines)
            let quote = trimmedCode.isEmpty ? "" : "\n  > \(String(trimmedCode.prefix(200)))"
            let indentedBody = c.body
                .trimmingCharacters(in: .whitespacesAndNewlines)
                .replacingOccurrences(of: "\n", with: "\n  ")
            return "- \(whereStr)\(quote)\n  \(indentedBody)"
        }
        let n = kept.count
        let subject = branch.map { !($0.isEmpty) ? "`\($0)`" : "your changes" } ?? "your changes"
        return "Review of \(subject) (\(n) \(n == 1 ? "comment" : "comments")). Please address each:\n\n\(parts.joined(separator: "\n"))"
    }

    public static func lastTurnChanges(
        messages: [API.ChatMessage],
        review: API.CodeReview?,
        primaryRepo: String?
    ) -> [API.ChatCodeChange] {
        guard let last = messages.last(where: { $0.role == .assistant && !($0.codeChanges ?? []).isEmpty }),
              let changes = last.codeChanges else {
            return []
        }
        guard let review else { return changes }
        return changes.filter { change in
            if let repo = change.repository, !repo.isEmpty {
                return repo == review.repository
            }
            return review.repository == primaryRepo
        }
    }

    public struct FileFocusTarget: Sendable, Equatable, Hashable {
        public let token: Int
        public let reference: WorkspaceFileReference

        public init(token: Int, reference: WorkspaceFileReference) {
            self.token = token
            self.reference = reference
        }
    }

    public struct ResolvedFileMatch: Sendable, Equatable {
        public let repository: String
        public let path: String
        public let inChanges: Bool
        public let inTree: Bool

        public init(repository: String, path: String, inChanges: Bool, inTree: Bool) {
            self.repository = repository
            self.path = path
            self.inChanges = inChanges
            self.inTree = inTree
        }
    }

    /// Resolves a clicked workspace file reference against a chat's code reviews, preferring exact
    /// matches in `preferredRepo`, then exact matches across repos, then a unique suffix match.
    public static func resolveFile(
        _ reference: WorkspaceFileReference,
        in reviews: [API.CodeReview],
        preferredRepo: String?
    ) -> ResolvedFileMatch? {
        var needle = reference.path.trimmingCharacters(in: .whitespacesAndNewlines)
        while needle.hasPrefix("./") { needle = String(needle.dropFirst(2)) }
        if needle.hasPrefix("/workspace/") { needle = String(needle.dropFirst("/workspace/".count)) }
        guard !needle.isEmpty, !reviews.isEmpty else { return nil }

        let orderedReviews: [API.CodeReview]
        if let preferredRepo, let idx = reviews.firstIndex(where: { $0.repository == preferredRepo }) {
            var copy = reviews
            let first = copy.remove(at: idx)
            orderedReviews = [first] + copy
        } else {
            orderedReviews = reviews
        }

        // 1. Exact path match.
        for review in orderedReviews {
            let inChanges = review.files.contains { $0.path == needle }
            let inTree = (review.tree ?? []).contains { $0.path == needle }
            if inChanges || inTree {
                return ResolvedFileMatch(repository: review.repository, path: needle, inChanges: inChanges, inTree: inTree)
            }
        }

        // 2. Unique suffix match (e.g. `ChatScreen.swift` or `Sources/Vesper/App.swift`).
        let suffix = "/" + needle
        for review in orderedReviews {
            let changedPaths = Set(review.files.map(\.path))
            let treePaths = Set((review.tree ?? []).map(\.path))
            let allPaths = changedPaths.union(treePaths)
            let matches = allPaths.filter { $0.hasSuffix(suffix) }
            if matches.count == 1, let matched = matches.first {
                return ResolvedFileMatch(
                    repository: review.repository,
                    path: matched,
                    inChanges: changedPaths.contains(matched),
                    inTree: treePaths.contains(matched)
                )
            }
        }

        return nil
    }

    /// Finds the `DiffDisplayItem.id` to scroll to for a 1-based target line in a flattened diff:
    /// prefers exact `newLine`, then exact `oldLine`, else `nil` when the line is outside all hunks.
    public static func diffScrollItemID(forLine line: Int, in items: [DiffDisplayItem]) -> String? {
        guard line > 0 else { return nil }
        for item in items {
            if case .row(_, let row, _) = item, row.newLine == line {
                return item.id
            }
        }
        for item in items {
            if case .row(_, let row, _) = item, row.oldLine == line {
                return item.id
            }
        }
        return nil
    }

    /// Whether a diff row corresponds to any line in `range` (checking `newLine`, then `oldLine`).
    public static func diffRowMatches(_ row: RunFilesLogic.DiffRow, range: ClosedRange<Int>?) -> Bool {
        guard let range else { return false }
        if let n = row.newLine, range.contains(n) { return true }
        if row.newLine == nil, let o = row.oldLine, range.contains(o) { return true }
        return false
    }

    public static func formatBytes(_ bytes: Int) -> String {
        if bytes <= 0 { return "0 B" }
        if bytes < 1024 { return "\(bytes) B" }
        if bytes < 1024 * 1024 {
            let kb = Double(bytes) / 1024.0
            let s = String(format: "%.1f", kb)
            return "\(s.hasSuffix(".0") ? String(s.dropLast(2)) : s) KB"
        }
        return String(format: "%.1f MB", Double(bytes) / (1024.0 * 1024.0))
    }
}
