import Foundation
import VesperClient

extension CcChatTurnSummary {
    public var badgeCount: Int { files.count + previews.count }
}
