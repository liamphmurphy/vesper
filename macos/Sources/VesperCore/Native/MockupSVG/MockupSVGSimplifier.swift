import Foundation
import VesperClient

/// A source brought into mockup SVG profile v1 by `MockupSVGSimplifier`.
public typealias MockupSVGSimplified = MsSimplified

/// Best-effort conversion of an arbitrary SVG into mockup SVG profile v1, backed by
/// `rust/vesper-client` (`scenes::mockup_svg::simplifier`).
public enum MockupSVGSimplifier {
    /// nil when the source doesn't parse or can't be made to conform (no size, too deep, too many
    /// elements).
    public static func simplify(_ source: String) -> MockupSVGSimplified? {
        msSimplifySvg(source: source)
    }
}

public extension MockupSVGDocument {
    /// The source compiled for drawing after `MockupSVGSimplifier` brought it into the profile,
    /// with what had to be dropped; nil when it can't be.
    static func simplified(_ source: String) -> (document: MockupSVGDocument, dropped: [String])? {
        guard let s = MockupSVGSimplifier.simplify(source), let document = try? MockupSVGDocument(source: s.svg) else { return nil }
        return (document, s.dropped)
    }
}
