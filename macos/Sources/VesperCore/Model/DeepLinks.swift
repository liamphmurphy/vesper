import Foundation
import VesperClient

// Port of desktop/src/deeplink.ts: vesper:// links, strictly validated. Only these shapes pass:
//   run/<uuid> ticket/<KEY-1> epic/<uuid> page/<uuid> chat/<uuid> space/<uuid> spaces inbox mission calendar maps capture

public let vesperScheme = "vesper"

public enum DeepLinkTarget: Sendable, Equatable {
    case navigate(path: String)
    case capture
}

public enum DeepLinkResult: Sendable, Equatable {
    case ok(DeepLinkTarget)
    case rejected(String)
}

public enum DeepLinks {
    static let maxLength = 200

    public static func parse(_ raw: String) -> DeepLinkResult {
        switch shBrDeepLinkParse(raw: raw) {
        case .ok(let target):
            switch target {
            case .navigate(let path): return .ok(.navigate(path: path))
            case .capture: return .ok(.capture)
            }
        case .rejected(let reason):
            return .rejected(reason)
        }
    }

    /// Turns an in-app href into a vesper:// link when it has a supported shape, else nil.
    public static func hrefToVesperLink(_ href: String) -> String? {
        shBrDeepLinkHrefToVesper(href: href)
    }

    /// A vesper:// link out of an argument list, if any.
    public static func findLink(in arguments: [String]) -> String? {
        shBrDeepLinkFindInArgs(arguments: arguments)
    }
}
