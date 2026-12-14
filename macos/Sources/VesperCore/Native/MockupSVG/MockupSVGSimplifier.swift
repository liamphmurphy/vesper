import Foundation
import VesperClient

/// A source brought into mockup SVG profile v1 by `msSimplifySvg`.
public typealias MockupSVGSimplified = MsSimplified

public extension MockupSVGDocument {
    /// The source compiled for drawing after `msSimplifySvg` brought it into the profile,
    /// with what had to be dropped; nil when it can't be.
    static func simplified(_ source: String) -> (document: MockupSVGDocument, dropped: [String])? {
        guard let s = msSimplifySvg(source: source), let document = try? MockupSVGDocument(source: s.svg) else { return nil }
        return (document, s.dropped)
    }
}
