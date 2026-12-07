import Foundation
import VesperClient

/// Split orientation of a binary shell pane divider.
/// - `horizontal`: arranges `first` and `second` side-by-side (left | right, divider runs vertically, `⌘D`).
/// - `vertical`: arranges `first` and `second` stacked (top / bottom, divider runs horizontally, `⇧⌘D`).
public enum SplitAxis: String, Codable, Sendable, Equatable, Hashable {
    case horizontal
    case vertical

    fileprivate var rust: ShNavSplitAxis {
        switch self {
        case .horizontal: .horizontal
        case .vertical: .vertical
        }
    }

    fileprivate init(_ rust: ShNavSplitAxis) {
        switch rust {
        case .horizontal: self = .horizontal
        case .vertical: self = .vertical
        }
    }
}

/// Cardinal direction for tmux/vim-style focus movement (`⌃⌘H/J/K/L`).
public enum SplitDirection: String, Sendable, Equatable, Hashable {
    case left
    case down
    case up
    case right

    fileprivate var rust: ShNavSplitDirection {
        switch self {
        case .left: .left
        case .down: .down
        case .up: .up
        case .right: .right
        }
    }
}

/// Normalized rectangle inside `[0, 1] × [0, 1]` used for 2D spatial pane navigation.
public struct SplitPaneRect: Sendable, Equatable {
    public var x: Double
    public var y: Double
    public var width: Double
    public var height: Double

    public var minX: Double { x }
    public var maxX: Double { x + width }
    public var minY: Double { y }
    public var maxY: Double { y + height }
    public var midX: Double { x + width * 0.5 }
    public var midY: Double { y + height * 0.5 }

    public init(x: Double, y: Double, width: Double, height: Double) {
        self.x = x
        self.y = y
        self.width = width
        self.height = height
    }

    fileprivate var rust: ShNavSplitPaneRect {
        ShNavSplitPaneRect(x: x, y: y, width: width, height: height)
    }

    fileprivate init(_ rust: ShNavSplitPaneRect) {
        self.x = rust.x
        self.y = rust.y
        self.width = rust.width
        self.height = rust.height
    }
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

    public func leafRects(in bounds: SplitPaneRect = SplitPaneRect(x: 0, y: 0, width: 1, height: 1)) -> [UUID: SplitPaneRect] {
        let (tree, _) = flatten()
        let entries = shNavSplitLeafRects(tree: tree, bounds: bounds.rust)
        var out: [UUID: SplitPaneRect] = [:]
        out.reserveCapacity(entries.count)
        for entry in entries {
            if let uuid = UUID(uuidString: entry.paneId) {
                out[uuid] = SplitPaneRect(entry.rect)
            }
        }
        return out
    }

    static func clampRatio(_ ratio: Double) -> Double {
        shNavSplitClampRatio(ratio: ratio)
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
                nodes.append(.split(id: id.uuidString, axis: axis.rust, ratio: ratio, first: f, second: s))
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
                return .split(id: uuid, axis: SplitAxis(axis), ratio: ratio, first: f, second: s)
            }
        }
        return decode(tree.root)
    }
}

/// Complete split-pane tiling state for one window (capped at 4 panes).
public struct SplitPaneLayout<Leaf: Hashable & Sendable>: Equatable, Sendable {
    public static var maxPanes: Int { 4 }

    public var root: SplitPaneNode<Leaf>
    public var focusedPaneId: UUID
    public var zoomedPaneId: UUID?

    public init(content: Leaf, paneId: UUID = UUID()) {
        self.root = .leaf(id: paneId, content: content)
        self.focusedPaneId = paneId
        self.zoomedPaneId = nil
    }

    public init(root: SplitPaneNode<Leaf>, focusedPaneId: UUID? = nil, zoomedPaneId: UUID? = nil) {
        self.root = root
        let panes = root.allPanes
        if let focusedPaneId, panes.contains(where: { $0.id == focusedPaneId }) {
            self.focusedPaneId = focusedPaneId
        } else {
            self.focusedPaneId = panes.first?.id ?? root.id
        }
        if let zoomedPaneId, panes.count > 1, panes.contains(where: { $0.id == zoomedPaneId }) {
            self.zoomedPaneId = zoomedPaneId
        } else {
            self.zoomedPaneId = nil
        }
    }

    public var leafCount: Int { root.leafCount }
    public var isSplit: Bool { leafCount > 1 }
    public var canSplit: Bool { leafCount < Self.maxPanes }
    public var allPanes: [(id: UUID, content: Leaf)] { root.allPanes }

    /// The panes currently rendered on screen (just the zoomed pane when zoomed, else all leaves).
    public var visiblePanes: [(id: UUID, content: Leaf)] {
        if let zoomedPaneId, let content = root.content(for: zoomedPaneId) {
            return [(id: zoomedPaneId, content: content)]
        }
        return root.allPanes
    }

    public var focusedContent: Leaf? {
        root.content(for: focusedPaneId)
    }

    public func paneId(containing content: Leaf) -> UUID? {
        root.paneId(containing: content)
    }

    private func makeRustState(extraContent: Leaf? = nil) -> (state: ShNavSplitLayoutState, leaves: [Leaf], extraIdx: UInt32?) {
        let (tree, leaves) = root.flatten(extraContent: extraContent)
        let extraIdx = extraContent.flatMap { val in leaves.firstIndex(of: val).map(UInt32.init) }
        let state = ShNavSplitLayoutState(
            tree: tree,
            focusedPaneId: focusedPaneId.uuidString,
            zoomedPaneId: zoomedPaneId?.uuidString
        )
        return (state, leaves, extraIdx)
    }

    private mutating func applyRustState(_ state: ShNavSplitLayoutState, leaves: [Leaf]) {
        if let rebuilt = SplitPaneNode<Leaf>.rebuild(tree: state.tree, leaves: leaves) {
            root = rebuilt
        }
        if let focused = UUID(uuidString: state.focusedPaneId) {
            focusedPaneId = focused
        }
        zoomedPaneId = state.zoomedPaneId.flatMap(UUID.init(uuidString:))
    }

    /// Splits the focused pane along `axis` with `newContent`, moving focus to the new pane.
    /// Returns `false` if already at `maxPanes` (4) or if `newContent` is already tiled.
    @discardableResult
    public mutating func splitFocused(
        axis: SplitAxis,
        newContent: Leaf,
        newPaneId: UUID = UUID(),
        splitId: UUID = UUID()
    ) -> Bool {
        let (state, leaves, extraIdx) = makeRustState(extraContent: newContent)
        guard let contentIdx = extraIdx else { return false }
        let res = shNavSplitFocused(
            state: state,
            axis: axis.rust,
            newContentIdx: contentIdx,
            newPaneId: newPaneId.uuidString,
            splitId: splitId.uuidString
        )
        applyRustState(res.state, leaves: leaves)
        return res.changed
    }

    /// Closes `paneId`, promoting its sibling and updating focus. Returns the closed pane's content,
    /// or `nil` if only a single pane exists or `paneId` wasn't found.
    @discardableResult
    public mutating func closePane(_ paneId: UUID) -> Leaf? {
        let (state, leaves, _) = makeRustState()
        let res = shNavSplitClosePane(state: state, paneId: paneId.uuidString)
        guard res.changed, let removedIdx = res.removedContentIdx, Int(removedIdx) < leaves.count else {
            return nil
        }
        applyRustState(res.state, leaves: leaves)
        return leaves[Int(removedIdx)]
    }

    /// Displays `content` in the focused pane, or focuses its existing pane if it is already tiled.
    public mutating func selectOrReplaceFocused(with content: Leaf) {
        let (state, leaves, extraIdx) = makeRustState(extraContent: content)
        guard let contentIdx = extraIdx else { return }
        let next = shNavSplitSelectOrReplaceFocused(state: state, contentIdx: contentIdx)
        applyRustState(next, leaves: leaves)
    }

    /// Removes `content` from the split tree (e.g. when its tab closes). When it was the last pane,
    /// replaces it with `fallback` (if provided).
    public mutating func removeContent(_ content: Leaf, fallback: Leaf? = nil) {
        guard let paneId = root.paneId(containing: content) else { return }
        if isSplit {
            _ = closePane(paneId)
        } else if let fallback {
            selectOrReplaceFocused(with: fallback)
        }
    }

    public mutating func focusPane(_ paneId: UUID) -> Bool {
        guard root.content(for: paneId) != nil else { return false }
        focusedPaneId = paneId
        if zoomedPaneId != nil {
            zoomedPaneId = paneId
        }
        return true
    }

    /// Moves focus spatially in `direction` (`left`/`right`/`up`/`down`) using 2D pane geometry.
    @discardableResult
    public mutating func focusDirection(_ direction: SplitDirection) -> UUID? {
        let (state, leaves, _) = makeRustState()
        let res = shNavSplitFocusDirection(state: state, direction: direction.rust)
        applyRustState(res.state, leaves: leaves)
        return res.focusedPaneId.flatMap(UUID.init(uuidString:))
    }

    /// Swaps the focused pane's content with the next pane in traversal order (wrapping around).
    @discardableResult
    public mutating func swapFocusedWithNext() -> Bool {
        let (state, leaves, _) = makeRustState()
        let res = shNavSplitSwapFocusedWithNext(state: state)
        applyRustState(res.state, leaves: leaves)
        return res.changed
    }

    /// Toggles zooming the focused pane to 100% of the content area and back.
    @discardableResult
    public mutating func toggleZoom() -> Bool {
        let (state, leaves, _) = makeRustState()
        let res = shNavSplitToggleZoom(state: state)
        applyRustState(res.state, leaves: leaves)
        return res.changed
    }

    public mutating func setRatio(splitId: UUID, ratio: Double) {
        let (tree, leaves) = root.flatten()
        let nextTree = shNavSplitSetRatio(tree: tree, splitId: splitId.uuidString, ratio: ratio)
        if let rebuilt = SplitPaneNode<Leaf>.rebuild(tree: nextTree, leaves: leaves) {
            root = rebuilt
        }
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
                return .split(id: UUID(), axis: axis, ratio: SplitPaneNode<Leaf>.clampRatio(ratio), first: f, second: s)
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
