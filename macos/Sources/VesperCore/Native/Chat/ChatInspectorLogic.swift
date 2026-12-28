import Foundation
import VesperClient

extension CcChatWorkbenchMode {
    public var rawValue: String {
        switch self {
        case .live: "Live"
        case .branch: "Branch"
        case .visual: "Visual"
        case .trace: "Trace"
        }
    }
}

extension CcChatTurnFileItem: Identifiable {
    public var id: String { path }
}

extension CcChatTurnPreviewItem: Identifiable {
    public typealias Kind = CcChatTurnPreviewKind
}

extension CcChatTurnSummary {
    public var badgeCount: Int { files.count + previews.count }
}
