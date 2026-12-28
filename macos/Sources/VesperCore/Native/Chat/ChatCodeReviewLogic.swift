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
