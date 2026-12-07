import Foundation
import VesperClient

/// Pure logic for the native Chat Code Review inspector (`chat.code`), matching `web/lib/code-review.ts`.
public enum ChatCodeReviewLogic {
    private struct FlattenHunkWire: Encodable {
        let rowKinds: [String]
    }

    private struct FlattenHunksReq: Encodable {
        let hunks: [FlattenHunkWire]
    }

    private struct FlattenedItemWire: Decodable {
        let kind: String
        let hunkIndex: Int
        let rowIndex: Int?
        let tokenIndex: Int?
    }

    private struct FlattenHunksResp: Decodable {
        let items: [FlattenedItemWire]
    }

    private struct FingerprintReq: Encodable {
        let text: String?
    }

    private struct FingerprintResp: Decodable {
        let fingerprint: UInt64
    }

    private struct CommentKeyReq: Encodable {
        let path: String
        let line: Int
        let side: String
    }

    private struct ValueReq: Encodable {
        let value: String
    }

    private struct StringResp: Decodable {
        let value: String
    }

    private struct FileStatsWire: Encodable {
        let additions: Int
        let deletions: Int
    }

    private struct TotalsReq: Encodable {
        let files: [FileStatsWire]
    }

    private struct TotalsResp: Decodable {
        let additions: Int
        let deletions: Int
    }

    private struct GroupedFilesReq: Encodable {
        let paths: [String]
    }

    private struct FileGroupWire: Decodable {
        let dir: String
        let indices: [Int]
    }

    private struct GroupedFilesResp: Decodable {
        let groups: [FileGroupWire]
    }

    private struct LineCommentWire: Encodable {
        let path: String
        let line: Int
        let side: String
        let code: String
        let body: String
    }

    private struct ReviewMessageReq: Encodable {
        let comments: [LineCommentWire]
        let branch: String?
    }

    private struct TurnMessageWire: Encodable {
        let role: String
        let changeRepos: [String?]
    }

    private struct LastTurnChangesReq: Encodable {
        let messages: [TurnMessageWire]
        let reviewRepo: String?
        let primaryRepo: String?
    }

    private struct LastTurnChangesResp: Decodable {
        let messageIndex: Int?
        let changeIndices: [Int]
    }

    private struct FormatBytesReq: Encodable {
        let bytes: Int
    }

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
        let req = FlattenHunksReq(hunks: hunks.map { FlattenHunkWire(rowKinds: $0.rows.map(\.kind.rawValue)) })
        let json = enPrCall(op: "code_review.flatten_hunks", inputJson: RustBridge.encode(req))
        guard let items = RustBridge.decode(FlattenHunksResp.self, from: json)?.items else {
            return []
        }
        return items.compactMap { item in
            guard item.hunkIndex < hunks.count else { return nil }
            let hunk = hunks[item.hunkIndex]
            if item.kind == "header" {
                return .hunkHeader(hunkId: hunk.id, header: hunk.header)
            }
            guard let rowIndex = item.rowIndex, rowIndex < hunk.rows.count else { return nil }
            return .row(hunkId: hunk.id, row: hunk.rows[rowIndex], tokenIndex: item.tokenIndex)
        }
    }

    /// Fast deterministic FNV-1a 64-bit fingerprint for keying parsed hunk & highlight caches.
    public static func contentFingerprint(_ text: String?) -> UInt64 {
        let json = enPrCall(op: "code_review.content_fingerprint", inputJson: RustBridge.encode(FingerprintReq(text: text)))
        return RustBridge.decode(FingerprintResp.self, from: json)?.fingerprint ?? 0
    }

    public static func commentKey(path: String, line: Int, side: CommentSide) -> String {
        let req = CommentKeyReq(path: path, line: line, side: side.rawValue)
        let json = enPrCall(op: "code_review.comment_key", inputJson: RustBridge.encode(req))
        return RustBridge.decode(StringResp.self, from: json)?.value ?? "\(side.rawValue):\(path):\(line)"
    }

    public static func repoName(_ url: String) -> String {
        let json = enPrCall(op: "code_review.repo_name", inputJson: RustBridge.encode(ValueReq(value: url)))
        return RustBridge.decode(StringResp.self, from: json)?.value ?? url
    }

    public static func baseName(_ path: String) -> String {
        let json = enPrCall(op: "code_review.base_name", inputJson: RustBridge.encode(ValueReq(value: path)))
        return RustBridge.decode(StringResp.self, from: json)?.value ?? path
    }

    public static func totals(for files: [API.ChatCodeChange]) -> (additions: Int, deletions: Int) {
        let req = TotalsReq(files: files.map { FileStatsWire(additions: $0.additions, deletions: $0.deletions) })
        let json = enPrCall(op: "code_review.totals", inputJson: RustBridge.encode(req))
        guard let resp = RustBridge.decode(TotalsResp.self, from: json) else {
            return (0, 0)
        }
        return (resp.additions, resp.deletions)
    }

    public static func groupedFiles(_ files: [API.ChatCodeChange]) -> [FileGroup] {
        let req = GroupedFilesReq(paths: files.map(\.path))
        let json = enPrCall(op: "code_review.grouped_files", inputJson: RustBridge.encode(req))
        guard let groups = RustBridge.decode(GroupedFilesResp.self, from: json)?.groups else {
            return []
        }
        return groups.map { g in
            FileGroup(dir: g.dir, files: g.indices.compactMap { $0 < files.count ? files[$0] : nil })
        }
    }

    /// Formats pending line comments into a single review message anchored to `file:line`,
    /// matching `web/lib/code-review.ts:reviewMessage`.
    public static func reviewMessage(comments: [LineComment], branch: String?) -> String {
        let req = ReviewMessageReq(
            comments: comments.map {
                LineCommentWire(path: $0.path, line: $0.line, side: $0.side.rawValue, code: $0.code, body: $0.body)
            },
            branch: branch
        )
        let json = enPrCall(op: "code_review.review_message", inputJson: RustBridge.encode(req))
        return RustBridge.decode(StringResp.self, from: json)?.value ?? ""
    }

    public static func lastTurnChanges(
        messages: [API.ChatMessage],
        review: API.CodeReview?,
        primaryRepo: String?
    ) -> [API.ChatCodeChange] {
        let req = LastTurnChangesReq(
            messages: messages.map { msg in
                TurnMessageWire(
                    role: msg.role.rawValue,
                    changeRepos: (msg.codeChanges ?? []).map(\.repository)
                )
            },
            reviewRepo: review?.repository,
            primaryRepo: primaryRepo
        )
        let json = enPrCall(op: "code_review.last_turn_changes", inputJson: RustBridge.encode(req))
        guard let resp = RustBridge.decode(LastTurnChangesResp.self, from: json),
              let msgIdx = resp.messageIndex,
              msgIdx < messages.count,
              let changes = messages[msgIdx].codeChanges
        else { return [] }
        return resp.changeIndices.compactMap { $0 < changes.count ? changes[$0] : nil }
    }

    public static func formatBytes(_ bytes: Int) -> String {
        let json = enPrCall(op: "code_review.format_bytes", inputJson: RustBridge.encode(FormatBytesReq(bytes: bytes)))
        return RustBridge.decode(StringResp.self, from: json)?.value ?? "0 B"
    }
}
