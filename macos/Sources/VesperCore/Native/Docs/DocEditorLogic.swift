import Foundation
import VesperClient

// MARK: - Docs Review, Outline, Quote Matching & Export Logic

extension DocHeadingItem: Identifiable {
    public var id: String { "doc-h-\(index)" }
}

