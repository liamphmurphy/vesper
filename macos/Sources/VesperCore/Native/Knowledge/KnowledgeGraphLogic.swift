import Foundation
import VesperClient

// MARK: - Graph Layout & Render Models

extension KlGraphPlacedNode: Identifiable {}

extension KlGraphGroup: Identifiable {
    public var id: String { name }
}

extension KlGraphScope: Identifiable {
    public var id: Self { self }
}

extension KlGraphRenderNode: Identifiable {}

// MARK: - Deterministic Force Layout & Graph Filtering

