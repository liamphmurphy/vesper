import Foundation
import VesperClient

/// The Library grid's selection: click, ⌘-click to toggle, ⇧-click to extend from the anchor, and
/// arrow keys that move by one tile or by a row of `columns`. Backed by Rust (`domains::knowledge::panels::library_selection`).
/// `focused` is the tile the keyboard acts on (Space, Return); always selected when set.
public typealias LibrarySelection = KlLibrarySelectionState

extension KlLibrarySelectionState {
    public typealias Modifier = KlSelectionModifier

    public init() {
        self.init(selected: [], focused: nil, anchor: nil)
    }

    public mutating func click(_ id: String, in ids: [String], modifier: Modifier = .none) {
        self = klSelectionClick(state: self, id: id, ids: ids, modifier: modifier)
    }

    /// Arrow keys: ←/→ move by one, ↑/↓ by a row. With `extend` (⇧) the range from the anchor grows.
    /// Nothing focused yet starts at the first tile.
    public mutating func move(by offset: Int, in ids: [String], extend: Bool = false) {
        self = klSelectionMove(state: self, offset: Int64(offset), ids: ids, extend: extend)
    }

    public mutating func selectAll(_ ids: [String]) {
        self = klSelectionSelectAll(state: self, ids: ids)
    }

    public mutating func clear() {
        self = KlLibrarySelectionState()
    }

    /// Drops tiles that are no longer listed (removed, or another tab).
    public mutating func prune(to ids: [String]) {
        self = klSelectionPrune(state: self, ids: ids)
    }

    /// What a context-menu action on `id` applies to: the whole selection when `id` is part of a
    /// multi-selection, else just `id`. In display order.
    public func targets(for id: String, in ids: [String]) -> [String] {
        klSelectionTargets(state: self, id: id, ids: ids)
    }

    /// The selection in display order (Quick Look, bulk actions).
    public func ordered(_ ids: [String]) -> [String] {
        klSelectionOrdered(state: self, ids: ids)
    }

    /// Resolves how a click acts given whether Select mode is on and which modifier keys are held.
    public static func tapModifier(selecting: Bool, command: Bool, shift: Bool) -> Modifier {
        klSelectionTapModifier(selecting: selecting, command: command, shift: shift)
    }

    /// Whether every currently visible item is selected.
    public func isAllSelected(in ids: [String]) -> Bool {
        klSelectionIsAllSelected(state: self, ids: ids)
    }

    /// Selects every visible item, or clears when all of them are already selected.
    public mutating func toggleAll(_ ids: [String]) {
        self = klSelectionToggleAll(state: self, ids: ids)
    }

    /// Shows the bulk action bar while Select mode is on or multiple items are selected.
    public func showsBar(selecting: Bool) -> Bool {
        klSelectionShowsBar(state: self, selecting: selecting)
    }
}
