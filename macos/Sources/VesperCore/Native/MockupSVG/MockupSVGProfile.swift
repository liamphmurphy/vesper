import Foundation
import VesperClient

/// One way a source falls outside mockup SVG profile v1.
public typealias MockupSVGViolation = MsViolation

public extension MsViolation {
    typealias Kind = MsViolationKind

    init(path: String, message: String) {
        self.init(path: path, message: message, kind: .document)
    }
}

public extension MsViolationKind {
    static func attribute(_ name: String) -> MsViolationKind {
        .attribute(name: name)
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
        msProfileViolations(source: source)
    }

    static func violations(_ tree: MockupSVGTree) -> [MockupSVGViolation] {
        msProfileViolationsTree(tree: tree.toMsTree())
    }
}

/// SVG path data grammar validation, backed by `rust/vesper-client` (`scenes::mockup_svg::values`).
enum MockupSVGPathData {
    static func isValid(_ d: String) -> Bool {
        msIsValidPathData(d: d)
    }
}
