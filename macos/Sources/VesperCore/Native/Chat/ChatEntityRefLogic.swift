import Foundation
import VesperClient

// MARK: - Live Entity References in Chat (LAZYAGENTS-317)

public typealias ChatEntityRef = CcChatEntityRef

extension CcChatEntityRef: Identifiable {
    public var id: String {
        switch self {
        case .page(let ref): "page:\(ref.lowercased())"
        }
    }

    public var displayLabel: String {
        switch self {
        case .page(let ref): ref
        }
    }
}

public enum ChatEntityRefExtractor {
    public static let maxRefsPerMessage = 12

    /// Formats total token count compactly (e.g. `14.2k tok`).
    public static func compactTokens(_ total: Int) -> String {
        ccChatEntityRefCompactTokens(total: Int64(total))
    }
}
