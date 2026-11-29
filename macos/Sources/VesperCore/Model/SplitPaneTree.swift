import Foundation

/// Split orientation of a binary shell pane divider.
/// - `horizontal`: arranges `first` and `second` side-by-side (left | right, divider runs vertically, `⌘D`).
/// - `vertical`: arranges `first` and `second` stacked (top / bottom, divider runs horizontally, `⇧⌘D`).
public enum SplitAxis: String, Codable, Sendable, Equatable, Hashable {
    case horizontal
    case vertical
}

/// Cardinal direction for tmux/vim-style focus movement (`⌃⌘H/J/K/L`).
public enum SplitDirection: String, Sendable, Equatable, Hashable {
    case left
    case down
    case up
    case right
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
}

/// Immutable binary split tree of tiled workspace panes.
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
        switch self {
        case .leaf(let id, _):
            return [id: bounds]
        case .split(_, let axis, let rawRatio, let first, let second):
            let ratio = Self.clampRatio(rawRatio)
            let firstBounds: SplitPaneRect
            let secondBounds: SplitPaneRect
            switch axis {
            case .horizontal:
                let w1 = bounds.width * ratio
                firstBounds = SplitPaneRect(x: bounds.x, y: bounds.y, width: w1, height: bounds.height)
                secondBounds = SplitPaneRect(x: bounds.x + w1, y: bounds.y, width: bounds.width - w1, height: bounds.height)
            case .vertical:
                let h1 = bounds.height * ratio
                firstBounds = SplitPaneRect(x: bounds.x, y: bounds.y, width: bounds.width, height: h1)
                secondBounds = SplitPaneRect(x: bounds.x, y: bounds.y + h1, width: bounds.width, height: bounds.height - h1)
            }
            var out = first.leafRects(in: firstBounds)
            for (k, v) in second.leafRects(in: secondBounds) {
                out[k] = v
            }
            return out
        }
    }

    static func clampRatio(_ ratio: Double) -> Double {
        min(0.8, max(0.2, ratio))
    }

    func splitting(paneId: UUID, axis: SplitAxis, newLeafId: UUID, newContent: Leaf, splitId: UUID) -> SplitPaneNode<Leaf> {
        switch self {
        case .leaf(let id, let content):
            guard id == paneId else { return self }
            return .split(
                id: splitId,
                axis: axis,
                ratio: 0.5,
                first: .leaf(id: id, content: content),
                second: .leaf(id: newLeafId, content: newContent)
            )
        case .split(let id, let ax, let ratio, let first, let second):
            return .split(
                id: id,
                axis: ax,
                ratio: ratio,
                first: first.splitting(paneId: paneId, axis: axis, newLeafId: newLeafId, newContent: newContent, splitId: splitId),
                second: second.splitting(paneId: paneId, axis: axis, newLeafId: newLeafId, newContent: newContent, splitId: splitId)
            )
        }
    }

    func removing(paneId: UUID) -> SplitPaneNode<Leaf>? {
        switch self {
        case .leaf(let id, _):
            return id == paneId ? nil : self
        case .split(let id, let axis, let ratio, let first, let second):
            let nextFirst = first.removing(paneId: paneId)
            let nextSecond = second.removing(paneId: paneId)
            switch (nextFirst, nextSecond) {
            case (nil, nil):
                return nil
            case (let remaining?, nil):
                return remaining
            case (nil, let remaining?):
                return remaining
            case (let f?, let s?):
                return .split(id: id, axis: axis, ratio: ratio, first: f, second: s)
            }
        }
    }

    func replacingContent(in paneId: UUID, with newContent: Leaf) -> SplitPaneNode<Leaf> {
        switch self {
        case .leaf(let id, let old):
            return .leaf(id: id, content: id == paneId ? newContent : old)
        case .split(let id, let axis, let ratio, let first, let second):
            return .split(
                id: id,
                axis: axis,
                ratio: ratio,
                first: first.replacingContent(in: paneId, with: newContent),
                second: second.replacingContent(in: paneId, with: newContent)
            )
        }
    }

    func updatingRatio(splitId: UUID, ratio: Double) -> SplitPaneNode<Leaf> {
        switch self {
        case .leaf:
            return self
        case .split(let id, let axis, let oldRatio, let first, let second):
            return .split(
                id: id,
                axis: axis,
                ratio: id == splitId ? Self.clampRatio(ratio) : oldRatio,
                first: first.updatingRatio(splitId: splitId, ratio: ratio),
                second: second.updatingRatio(splitId: splitId, ratio: ratio)
            )
        }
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

    /// Splits the focused pane along `axis` with `newContent`, moving focus to the new pane.
    /// Returns `false` if already at `maxPanes` (4) or if `newContent` is already tiled.
    @discardableResult
    public mutating func splitFocused(
        axis: SplitAxis,
        newContent: Leaf,
        newPaneId: UUID = UUID(),
        splitId: UUID = UUID()
    ) -> Bool {
        guard canSplit else { return false }
        if let existing = root.paneId(containing: newContent) {
            focusedPaneId = existing
            zoomedPaneId = nil
            return false
        }
        root = root.splitting(
            paneId: focusedPaneId,
            axis: axis,
            newLeafId: newPaneId,
            newContent: newContent,
            splitId: splitId
        )
        focusedPaneId = newPaneId
        zoomedPaneId = nil
        return true
    }

    /// Closes `paneId`, promoting its sibling and updating focus. Returns the closed pane's content,
    /// or `nil` if only a single pane exists or `paneId` wasn't found.
    @discardableResult
    public mutating func closePane(_ paneId: UUID) -> Leaf? {
        guard isSplit, let removed = root.content(for: paneId) else { return nil }
        let orderedBefore = allPanes
        let closedIdx = orderedBefore.firstIndex(where: { $0.id == paneId }) ?? 0
        guard let nextRoot = root.removing(paneId: paneId) else { return nil }
        root = nextRoot
        let remaining = root.allPanes
        if focusedPaneId == paneId {
            let nextIdx = min(closedIdx, max(0, remaining.count - 1))
            focusedPaneId = remaining[nextIdx].id
        }
        if zoomedPaneId == paneId || remaining.count <= 1 {
            zoomedPaneId = nil
        }
        return removed
    }

    /// Displays `content` in the focused pane, or focuses its existing pane if it is already tiled.
    public mutating func selectOrReplaceFocused(with content: Leaf) {
        if let existing = root.paneId(containing: content) {
            focusedPaneId = existing
            if zoomedPaneId != nil {
                zoomedPaneId = existing
            }
            return
        }
        root = root.replacingContent(in: focusedPaneId, with: content)
    }

    /// Removes `content` from the split tree (e.g. when its tab closes). When it was the last pane,
    /// replaces it with `fallback` (if provided).
    public mutating func removeContent(_ content: Leaf, fallback: Leaf? = nil) {
        guard let paneId = root.paneId(containing: content) else { return }
        if isSplit {
            _ = closePane(paneId)
        } else if let fallback {
            root = root.replacingContent(in: paneId, with: fallback)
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
        guard isSplit, zoomedPaneId == nil else { return nil }
        let rects = root.leafRects()
        guard let current = rects[focusedPaneId] else { return nil }
        let eps = 0.001

        var bestId: UUID?
        var bestScore = Double.greatestFiniteMagnitude

        for (candidateId, rect) in rects where candidateId != focusedPaneId {
            let isInDirection: Bool
            let primaryGap: Double
            let orthogonalOverlap: Double
            let centerDist: Double

            switch direction {
            case .left:
                isInDirection = rect.maxX <= current.minX + eps
                primaryGap = max(0, current.minX - rect.maxX)
                orthogonalOverlap = max(0, min(current.maxY, rect.maxY) - max(current.minY, rect.minY))
                centerDist = abs(current.midY - rect.midY)
            case .right:
                isInDirection = rect.minX >= current.maxX - eps
                primaryGap = max(0, rect.minX - current.maxX)
                orthogonalOverlap = max(0, min(current.maxY, rect.maxY) - max(current.minY, rect.minY))
                centerDist = abs(current.midY - rect.midY)
            case .up:
                isInDirection = rect.maxY <= current.minY + eps
                primaryGap = max(0, current.minY - rect.maxY)
                orthogonalOverlap = max(0, min(current.maxX, rect.maxX) - max(current.minX, rect.minX))
                centerDist = abs(current.midX - rect.midX)
            case .down:
                isInDirection = rect.minY >= current.maxY - eps
                primaryGap = max(0, rect.minY - current.maxY)
                orthogonalOverlap = max(0, min(current.maxX, rect.maxX) - max(current.minX, rect.minX))
                centerDist = abs(current.midX - rect.midX)
            }

            guard isInDirection else { continue }
            // Strongly prefer directly touching panes with orthogonal overlap, breaking ties by center alignment.
            let overlapPenalty = orthogonalOverlap > eps ? 0.0 : 10.0
            let score = primaryGap * 100.0 + overlapPenalty + centerDist
            if score < bestScore {
                bestScore = score
                bestId = candidateId
            }
        }

        if let bestId {
            focusedPaneId = bestId
        }
        return bestId
    }

    /// Swaps the focused pane's content with the next pane in traversal order (wrapping around).
    @discardableResult
    public mutating func swapFocusedWithNext() -> Bool {
        let panes = allPanes
        guard panes.count > 1,
              let idx = panes.firstIndex(where: { $0.id == focusedPaneId })
        else { return false }
        let nextIdx = (idx + 1) % panes.count
        let a = panes[idx]
        let b = panes[nextIdx]
        root = root.replacingContent(in: a.id, with: b.content)
        root = root.replacingContent(in: b.id, with: a.content)
        focusedPaneId = b.id
        if zoomedPaneId != nil {
            zoomedPaneId = b.id
        }
        return true
    }

    /// Toggles zooming the focused pane to 100% of the content area and back.
    @discardableResult
    public mutating func toggleZoom() -> Bool {
        guard isSplit else {
            zoomedPaneId = nil
            return false
        }
        if zoomedPaneId != nil {
            zoomedPaneId = nil
        } else {
            zoomedPaneId = focusedPaneId
        }
        return zoomedPaneId != nil
    }

    public mutating func setRatio(splitId: UUID, ratio: Double) {
        root = root.updatingRatio(splitId: splitId, ratio: ratio)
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
