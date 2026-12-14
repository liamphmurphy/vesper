import Foundation
import VesperClient

// Port of desktop/src/deeplink.ts: vesper:// links, strictly validated. Only these shapes pass:
//   run/<uuid> ticket/<KEY-1> epic/<uuid> page/<uuid> chat/<uuid> space/<uuid> spaces inbox mission capture

public let vesperScheme = "vesper"

public typealias DeepLinkTarget = ShBrDeepLinkTarget

public enum DeepLinkResult: Sendable, Equatable {
    case ok(DeepLinkTarget)
    case rejected(String)
}

public enum DeepLinks {
    static let maxLength = 200

    public static func parse(_ raw: String) -> DeepLinkResult {
        switch shBrDeepLinkParse(raw: raw) {
        case .ok(let target):
            return .ok(target)
        case .rejected(let reason):
            return .rejected(reason)
        }
    }
}
