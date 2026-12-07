import Foundation
import VesperClient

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

    public typealias CommentSide = EnPrCommentSide
    public typealias LineComment = EnPrLineComment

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
        let items = enPrCrFlattenHunks(
            hunks: hunks.map { EnPrFlattenHunkInput(rowKinds: $0.rows.map(\.kind.rawValue)) }
        )
        return items.compactMap { item in
            let hunkIndex = Int(item.hunkIndex)
            guard hunkIndex >= 0, hunkIndex < hunks.count else { return nil }
            let hunk = hunks[hunkIndex]
            if item.kind == "header" {
                return .hunkHeader(hunkId: hunk.id, header: hunk.header)
            }
            guard let rowIndex = item.rowIndex.map(Int.init), rowIndex >= 0, rowIndex < hunk.rows.count else {
                return nil
            }
            return .row(hunkId: hunk.id, row: hunk.rows[rowIndex], tokenIndex: item.tokenIndex.map(Int.init))
        }
    }

    /// Fast deterministic FNV-1a 64-bit fingerprint for keying parsed hunk & highlight caches.
    public static func contentFingerprint(_ text: String?) -> UInt64 {
        enPrCrContentFingerprint(text: text)
    }

    public static func commentKey(path: String, line: Int, side: CommentSide) -> String {
        enPrCrCommentKey(path: path, line: Int64(line), side: side)
    }

    public static func repoName(_ url: String) -> String {
        enPrCrRepoName(url: url)
    }

    public static func baseName(_ path: String) -> String {
        enPrCrBaseName(path: path)
    }

    public static func totals(for files: [API.ChatCodeChange]) -> (additions: Int, deletions: Int) {
        let out = enPrCrTotals(
            files: files.map { EnPrFileStats(additions: Int64($0.additions), deletions: Int64($0.deletions)) }
        )
        return (Int(out.additions), Int(out.deletions))
    }

    public static func groupedFiles(_ files: [API.ChatCodeChange]) -> [FileGroup] {
        let groups = enPrCrGroupedFiles(paths: files.map(\.path))
        return groups.map { g in
            FileGroup(
                dir: g.dir,
                files: g.indices.compactMap { idx in
                    let i = Int(idx)
                    return i >= 0 && i < files.count ? files[i] : nil
                }
            )
        }
    }

    /// Formats pending line comments into a single review message anchored to `file:line`,
    /// matching `web/lib/code-review.ts:reviewMessage`.
    public static func reviewMessage(comments: [LineComment], branch: String?) -> String {
        enPrCrReviewMessage(comments: comments, branch: branch)
    }

    public static func lastTurnChanges(
        messages: [API.ChatMessage],
        review: API.CodeReview?,
        primaryRepo: String?
    ) -> [API.ChatCodeChange] {
        let out = enPrCrLastTurnChanges(
            messages: messages.map { msg in
                EnPrTurnMessageInput(
                    role: msg.role.rawValue,
                    changeRepos: (msg.codeChanges ?? []).map(\.repository)
                )
            },
            reviewRepo: review?.repository,
            primaryRepo: primaryRepo
        )
        guard let msgIdx = out.messageIndex.map(Int.init),
              msgIdx >= 0, msgIdx < messages.count,
              let changes = messages[msgIdx].codeChanges
        else { return [] }
        return out.changeIndices.compactMap { idx in
            let i = Int(idx)
            return i >= 0 && i < changes.count ? changes[i] : nil
        }
    }

    public static func formatBytes(_ bytes: Int) -> String {
        enPrCrFormatBytes(bytes: Int64(bytes))
    }
}

extension EnPrCommentSide: RawRepresentable {
    public var rawValue: String {
        switch self {
        case .new: "new"
        case .old: "old"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "new": self = .new
        case "old": self = .old
        default: return nil
        }
    }
}

extension EnPrLineComment: Identifiable {
    public var id: String { "\(side.rawValue):\(path):\(line)" }

    public init(path: String, line: Int, side: EnPrCommentSide, code: String, body: String) {
        self.init(path: path, line: Int64(line), side: side, code: code, body: body)
    }
}
