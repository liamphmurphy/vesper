import Foundation
import VesperClient

/// A markdown heading discovered in a Knowledge page for the right-rail Outline inspector.
extension KnowledgeOutlineHeading: Identifiable {
    public var id: String { "\(index):\(text)" }
}

