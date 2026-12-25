import Foundation
import VesperClient

/// Pure logic for the native Chat Code Review inspector (`chat.code`).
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

    public static func totals(for files: [API.ChatCodeChange]) -> (additions: Int, deletions: Int) {
        let out = enPrCrTotals(
            files: files.map { EnPrFileStats(additions: Int64($0.additions), deletions: Int64($0.deletions)) }
        )
        return (Int(out.additions), Int(out.deletions))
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
