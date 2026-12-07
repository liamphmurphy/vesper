import Foundation
import VesperClient

/// The Library grid's selection: click, ⌘-click to toggle, ⇧-click to extend from the anchor, and
/// arrow keys that move by one tile or by a row of `columns`. Backed by Rust (`domains::knowledge::panels::library_selection`).
public struct LibrarySelection: Equatable, Sendable {
    public enum Modifier: Sendable { case none, toggle, extend }

    public private(set) var selected: Set<String> = []
    /// The tile the keyboard acts on (Space, Return); always selected when set.
    public private(set) var focused: String?
    public private(set) var anchor: String?

    public init() {}

    private struct StateDTO: Codable {
        let selected: [String]
        let focused: String?
        let anchor: String?
    }

    private struct ClickReq: Encodable {
        let state: StateDTO
        let id: String
        let ids: [String]
        let modifier: String
    }

    private struct MoveReq: Encodable {
        let state: StateDTO
        let offset: Int
        let ids: [String]
        let extend: Bool
    }

    private struct IdsReq: Encodable {
        let state: StateDTO
        let ids: [String]
    }

    private struct TargetsReq: Encodable {
        let state: StateDTO
        let id: String
        let ids: [String]
    }

    private struct ShowsBarReq: Encodable {
        let state: StateDTO
        let selecting: Bool
    }

    private struct TapModReq: Encodable {
        let selecting: Bool
        let command: Bool
        let shift: Bool
    }

    private struct BoolRes: Decodable { let result: Bool }
    private struct ListRes: Decodable { let items: [String] }
    private struct ModRes: Decodable { let modifier: String }

    private var dto: StateDTO {
        StateDTO(selected: Array(selected), focused: focused, anchor: anchor)
    }

    private mutating func apply(_ next: StateDTO) {
        selected = Set(next.selected)
        focused = next.focused
        anchor = next.anchor
    }

    private static func modName(_ m: Modifier) -> String {
        switch m {
        case .none: "none"
        case .toggle: "toggle"
        case .extend: "extend"
        }
    }

    public mutating func click(_ id: String, in ids: [String], modifier: Modifier = .none) {
        let json = knPanelsCall(
            op: "selection.click",
            inputJson: RustBridge.encode(ClickReq(state: dto, id: id, ids: ids, modifier: Self.modName(modifier)))
        )
        if let next = RustBridge.decode(StateDTO.self, from: json) {
            apply(next)
        }
    }

    /// Arrow keys: ←/→ move by one, ↑/↓ by a row. With `extend` (⇧) the range from the anchor grows.
    /// Nothing focused yet starts at the first tile.
    public mutating func move(by offset: Int, in ids: [String], extend: Bool = false) {
        let json = knPanelsCall(
            op: "selection.move",
            inputJson: RustBridge.encode(MoveReq(state: dto, offset: offset, ids: ids, extend: extend))
        )
        if let next = RustBridge.decode(StateDTO.self, from: json) {
            apply(next)
        }
    }

    public mutating func selectAll(_ ids: [String]) {
        let json = knPanelsCall(
            op: "selection.select_all",
            inputJson: RustBridge.encode(IdsReq(state: dto, ids: ids))
        )
        if let next = RustBridge.decode(StateDTO.self, from: json) {
            apply(next)
        }
    }

    public mutating func clear() {
        selected = []
        focused = nil
        anchor = nil
    }

    /// Drops tiles that are no longer listed (removed, or another tab).
    public mutating func prune(to ids: [String]) {
        let json = knPanelsCall(
            op: "selection.prune",
            inputJson: RustBridge.encode(IdsReq(state: dto, ids: ids))
        )
        if let next = RustBridge.decode(StateDTO.self, from: json) {
            apply(next)
        }
    }

    /// What a context-menu action on `id` applies to: the whole selection when `id` is part of a
    /// multi-selection, else just `id`. In display order.
    public func targets(for id: String, in ids: [String]) -> [String] {
        let json = knPanelsCall(
            op: "selection.targets",
            inputJson: RustBridge.encode(TargetsReq(state: dto, id: id, ids: ids))
        )
        return RustBridge.decode(ListRes.self, from: json)?.items ?? [id]
    }

    /// The selection in display order (Quick Look, bulk actions).
    public func ordered(_ ids: [String]) -> [String] {
        let json = knPanelsCall(
            op: "selection.ordered",
            inputJson: RustBridge.encode(IdsReq(state: dto, ids: ids))
        )
        return RustBridge.decode(ListRes.self, from: json)?.items ?? []
    }

    /// Resolves how a click acts given whether Select mode is on and which modifier keys are held.
    public static func tapModifier(selecting: Bool, command: Bool, shift: Bool) -> Modifier {
        let json = knPanelsCall(
            op: "selection.tap_modifier",
            inputJson: RustBridge.encode(TapModReq(selecting: selecting, command: command, shift: shift))
        )
        switch RustBridge.decode(ModRes.self, from: json)?.modifier {
        case "extend": return .extend
        case "toggle": return .toggle
        default: return .none
        }
    }

    /// Whether every currently visible item is selected.
    public func isAllSelected(in ids: [String]) -> Bool {
        let json = knPanelsCall(
            op: "selection.is_all_selected",
            inputJson: RustBridge.encode(IdsReq(state: dto, ids: ids))
        )
        return RustBridge.decode(BoolRes.self, from: json)?.result ?? false
    }

    /// Selects every visible item, or clears when all of them are already selected.
    public mutating func toggleAll(_ ids: [String]) {
        let json = knPanelsCall(
            op: "selection.toggle_all",
            inputJson: RustBridge.encode(IdsReq(state: dto, ids: ids))
        )
        if let next = RustBridge.decode(StateDTO.self, from: json) {
            apply(next)
        }
    }

    /// Shows the bulk action bar while Select mode is on or multiple items are selected.
    public func showsBar(selecting: Bool) -> Bool {
        let json = knPanelsCall(
            op: "selection.shows_bar",
            inputJson: RustBridge.encode(ShowsBarReq(state: dto, selecting: selecting))
        )
        return RustBridge.decode(BoolRes.self, from: json)?.result ?? false
    }
}
