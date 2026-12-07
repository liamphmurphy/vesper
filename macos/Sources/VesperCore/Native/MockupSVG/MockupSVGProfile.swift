import Foundation
import VesperClient

/// One way a source falls outside mockup SVG profile v1.
public struct MockupSVGViolation: Equatable, Sendable {
    /// What a violation is about, so tools such as `MockupSVGSimplifier` can act on it without
    /// reading the message.
    public enum Kind: Equatable, Sendable {
        /// The whole document: a parse error, the root, its size, element count, depth or a cycle.
        case document
        /// The element at `path` isn't allowed where it is.
        case element
        /// The named attribute (as written, e.g. `xlink:href`) of the element at `path`.
        case attribute(String)
    }

    /// The element's path in the tree ("" for the root or a parse error).
    public let path: String
    public let message: String
    public let kind: Kind

    public init(path: String, message: String, kind: Kind = .document) {
        self.path = path
        self.message = message
        self.kind = kind
    }

    init(ms: MsViolation) {
        self.path = ms.path
        self.message = ms.message
        self.kind = switch ms.kind {
        case .document: .document
        case .element: .element
        case .attribute(let name): .attribute(name)
        }
    }
}

/// Mockup SVG profile v1 (`docs/dev/mockup-svg-profile.md`): the subset the native renderer draws
/// completely. Backed by `rust/vesper-client` (`scenes::mockup_svg::profile`).
public enum MockupSVGProfile {
    /// Never drawn, so anything goes inside them.
    static let ignoredElements: Set<String> = ["title", "desc", "metadata"]

    public static func conforms(_ source: String) -> Bool {
        msProfileConforms(source: source)
    }

    public static func violations(_ source: String) -> [MockupSVGViolation] {
        msProfileViolations(source: source).map(MockupSVGViolation.init(ms:))
    }

    static func violations(_ tree: MockupSVGTree) -> [MockupSVGViolation] {
        msProfileViolationsTree(tree: tree.toMsTree()).map(MockupSVGViolation.init(ms:))
    }
}

/// SVG path data grammar validation, backed by `rust/vesper-client` (`scenes::mockup_svg::values`).
enum MockupSVGPathData {
    static func isValid(_ d: String) -> Bool {
        msIsValidPathData(d: d)
    }
}
