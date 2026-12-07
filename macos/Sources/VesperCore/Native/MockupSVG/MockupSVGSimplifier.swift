import Foundation
import VesperClient

/// A source brought into mockup SVG profile v1 by `MockupSVGSimplifier`.
public struct MockupSVGSimplified: Equatable, Sendable {
    /// The conforming SVG: the source itself when `isUnchanged`.
    public var svg: String
    /// What couldn't be kept, human-readable and without repeats, in the order first met:
    /// `"<filter>"`, `"filter"` (an attribute), `"CSS rule 'a:hover'"`, `"CSS property 'animation'"`.
    public var dropped: [String]
    /// The source already conformed and is returned as written.
    public var isUnchanged: Bool

    public init(svg: String, dropped: [String], isUnchanged: Bool) {
        self.svg = svg
        self.dropped = dropped
        self.isUnchanged = isUnchanged
    }
}

/// Best-effort conversion of an arbitrary SVG into mockup SVG profile v1, backed by
/// `rust/vesper-client` (`scenes::mockup_svg::simplifier`).
public enum MockupSVGSimplifier {
    /// nil when the source doesn't parse or can't be made to conform (no size, too deep, too many
    /// elements).
    public static func simplify(_ source: String) -> MockupSVGSimplified? {
        guard let result = msSimplifySvg(source: source) else { return nil }
        return MockupSVGSimplified(svg: result.svg, dropped: result.dropped, isUnchanged: result.isUnchanged)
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
