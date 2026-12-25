import Foundation
import VesperClient

/// Split orientation of a binary shell pane divider.
/// - `horizontal`: arranges `first` and `second` side-by-side (left | right, divider runs vertically, `⌘D`).
/// - `vertical`: arranges `first` and `second` stacked (top / bottom, divider runs horizontally, `⇧⌘D`).
public typealias SplitAxis = ShNavSplitAxis

extension ShNavSplitAxis: RawRepresentable, Codable {
    public var rawValue: String {
        switch self {
        case .horizontal: "horizontal"
        case .vertical: "vertical"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "horizontal": self = .horizontal
        case "vertical": self = .vertical
        default: return nil
        }
    }
}

extension ShNavSplitPaneRect {
    public var minX: Double { x }
    public var maxX: Double { x + width }
    public var minY: Double { y }
    public var maxY: Double { y + height }
    public var midX: Double { x + width * 0.5 }
    public var midY: Double { y + height * 0.5 }
}

/// Immutable binary split tree of tiled workspace panes.
/// Tree geometry and layout mutations are backed by the Rust core (`shell/nav/split_pane.rs`).
public indirect enum SplitPaneNode<Leaf: Hashable & Sendable>: Equatable, Sendable {
    case leaf(id: UUID, content: Leaf)
    case split(id: UUID, axis: SplitAxis, ratio: Double, first: SplitPaneNode<Leaf>, second: SplitPaneNode<Leaf>)

    public var id: UUID {
        switch self {
        case .leaf(let id, _): return id
        case .split(let id, _, _, _, _): return id
        }
    }

    public var leafCount: Int {
        switch self {
        case .leaf: return 1
        case .split(_, _, _, let first, let second): return first.leafCount + second.leafCount
        }
    }

    public var allPanes: [(id: UUID, content: Leaf)] {
        switch self {
        case .leaf(let id, let content):
            return [(id: id, content: content)]
        case .split(_, _, _, let first, let second):
            return first.allPanes + second.allPanes
        }
    }

    public func content(for paneId: UUID) -> Leaf? {
        switch self {
        case .leaf(let id, let content):
            return id == paneId ? content : nil
        case .split(_, _, _, let first, let second):
            return first.content(for: paneId) ?? second.content(for: paneId)
        }
    }

    public func paneId(containing content: Leaf) -> UUID? {
        switch self {
        case .leaf(let id, let value):
            return value == content ? id : nil
        case .split(_, _, _, let first, let second):
            return first.paneId(containing: content) ?? second.paneId(containing: content)
        }
    }

    fileprivate func flatten(extraContent: Leaf? = nil) -> (tree: ShNavSplitTree, leaves: [Leaf]) {
        var nodes: [ShNavSplitFlatNode] = []
        var leaves: [Leaf] = []
        var leafIndex: [Leaf: UInt32] = [:]

        func intern(_ value: Leaf) -> UInt32 {
            if let idx = leafIndex[value] { return idx }
            let idx = UInt32(leaves.count)
            leaves.append(value)
            leafIndex[value] = idx
            return idx
        }

        func encode(_ node: SplitPaneNode<Leaf>) -> UInt32 {
            switch node {
            case .leaf(let id, let content):
                let cIdx = intern(content)
                let idx = UInt32(nodes.count)
                nodes.append(.leaf(id: id.uuidString, contentIdx: cIdx))
                return idx
            case .split(let id, let axis, let ratio, let first, let second):
                let f = encode(first)
                let s = encode(second)
                let idx = UInt32(nodes.count)
                nodes.append(.split(id: id.uuidString, axis: axis, ratio: ratio, first: f, second: s))
                return idx
            }
        }

        let rootIdx = encode(self)
        if let extraContent {
            _ = intern(extraContent)
        }
        return (ShNavSplitTree(nodes: nodes, root: rootIdx), leaves)
    }

    fileprivate static func rebuild(tree: ShNavSplitTree, leaves: [Leaf]) -> SplitPaneNode<Leaf>? {
        func decode(_ idx: UInt32) -> SplitPaneNode<Leaf>? {
            let i = Int(idx)
            guard i >= 0, i < tree.nodes.count else { return nil }
            switch tree.nodes[i] {
            case .leaf(let idStr, let contentIdx):
                let c = Int(contentIdx)
                guard let uuid = UUID(uuidString: idStr), c >= 0, c < leaves.count else { return nil }
                return .leaf(id: uuid, content: leaves[c])
            case .split(let idStr, let axis, let ratio, let first, let second):
                guard let uuid = UUID(uuidString: idStr),
                      let f = decode(first),
                      let s = decode(second) else { return nil }
                return .split(id: uuid, axis: axis, ratio: ratio, first: f, second: s)
            }
        }
        return decode(tree.root)
    }
}

/// Serializable form of a split tree persisted in `session.json` by tab index.
public indirect enum SavedSplitNode: Codable, Sendable, Equatable {
    case leaf(tabIndex: Int)
    case split(axis: SplitAxis, ratio: Double, first: SavedSplitNode, second: SavedSplitNode)

    public static func encode<Leaf: Hashable & Sendable>(
        node: SplitPaneNode<Leaf>,
        indexFor: (Leaf) -> Int?
    ) -> SavedSplitNode? {
        switch node {
        case .leaf(_, let content):
            guard let idx = indexFor(content) else { return nil }
            return .leaf(tabIndex: idx)
        case .split(_, let axis, let ratio, let first, let second):
            let f = encode(node: first, indexFor: indexFor)
            let s = encode(node: second, indexFor: indexFor)
            switch (f, s) {
            case (let f?, let s?):
                return .split(axis: axis, ratio: ratio, first: f, second: s)
            case (let f?, nil):
                return f
            case (nil, let s?):
                return s
            case (nil, nil):
                return nil
            }
        }
    }

    public func decode<Leaf: Hashable & Sendable>(
        contentForIndex: (Int) -> Leaf?,
        used: inout Set<Leaf>
    ) -> SplitPaneNode<Leaf>? {
        switch self {
        case .leaf(let idx):
            guard let leaf = contentForIndex(idx), !used.contains(leaf) else { return nil }
            used.insert(leaf)
            return .leaf(id: UUID(), content: leaf)
        case .split(let axis, let ratio, let first, let second):
            let f = first.decode(contentForIndex: contentForIndex, used: &used)
            let s = second.decode(contentForIndex: contentForIndex, used: &used)
            switch (f, s) {
            case (let f?, let s?):
                return .split(id: UUID(), axis: axis, ratio: shNavSplitClampRatio(ratio: ratio), first: f, second: s)
            case (let f?, nil):
                return f
            case (nil, let s?):
                return s
            case (nil, nil):
                return nil
            }
        }
    }
}
