import Foundation
import VesperClient

/// A chat fence the native transcript draws as an embed rather than markdown text or a code box:
/// the web's `visualFence` (components/domain/visuals.tsx) and `isAppFence` (lib/chat-app.ts), plus
/// display math. Platform-neutral so an iOS client classifies the same way.
public typealias EmbeddedBlockKind = EmBlockKind

extension EmBlockKind: CaseIterable {
    public static var allCases: [EmBlockKind] { [.math, .mermaid, .svgImage, .svgSteps, .app, .mockup] }
}

extension EmBlockKind: RawRepresentable {
    public init?(rawValue: String) {
        switch rawValue {
        case "math": self = .math
        case "mermaid": self = .mermaid
        case "svg-image": self = .svgImage
        case "svg-steps": self = .svgSteps
        case "app": self = .app
        case "mockup": self = .mockup
        default: return nil
        }
    }

    public var rawValue: String {
        switch self {
        case .math: "math"
        case .mermaid: "mermaid"
        case .svgImage: "svg-image"
        case .svgSteps: "svg-steps"
        case .app: "app"
        case .mockup: "mockup"
        }
    }
}

extension EmbeddedBlockKind {
    /// The kind for a fence's info string, nil for a fence that stays a code block. Like the web, only
    /// the first word counts and case doesn't.
    public static func classify(info: String?) -> EmbeddedBlockKind? {
        emBlockClassify(info: info)
    }

    /// Whether the block is drawn once into a vector image (everything but apps, which stay live, and
    /// mockup cards, which load their version from the server).
    public var isRenderedOnce: Bool { emBlockIsRenderedOnce(kind: self) }

    /// Whether "Save to Library" applies: the diagrams (POST /library/diagrams takes any SVG document
    /// from an assistant reply). Math and apps aren't diagrams.
    public var savesToLibrary: Bool { emBlockSavesToLibrary(kind: self) }
}

/// What a rendered embed is cached under: the message it's in, the theme it was drawn with, and the
/// source (hashed), plus the variant (a step-through's frame, display or inline math, a size). Two
/// identical blocks in one message share an entry, which is what we want: they'd draw the same.
public struct EmbedCacheKey: Sendable, Hashable, CustomStringConvertible {
    public var kind: EmbeddedBlockKind
    public var messageID: String
    public var theme: String
    public var sourceHash: String
    public var variant: String

    public init(kind: EmbeddedBlockKind, messageID: String, theme: String, source: String, variant: String = "") {
        self.kind = kind
        self.messageID = messageID
        self.theme = theme
        self.sourceHash = Self.hash(source)
        self.variant = variant
    }

    public var description: String { "\(kind.rawValue)|\(messageID)|\(theme)|\(sourceHash)|\(variant)" }

    /// Hex SHA-256 of the UTF-8 source.
    public static func hash(_ source: String) -> String {
        emSha256Hex(source: source)
    }
}
