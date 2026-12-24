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

