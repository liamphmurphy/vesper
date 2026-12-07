import Foundation
import VesperClient

/// Pure logic for the native SVG mockup editor (`/artifacts/:id?edit=1`): bounded undo/redo history
/// with edit coalescing. Backed by Rust core (`shell/workspace/mockup_editor.rs`).
public enum MockupEditorLogic {
    /// Bounded undo/redo stack for SVG source strings with optional coalescing keys.
    public typealias SourceHistory = ShWsSourceHistoryState
}

extension ShWsSourceHistoryState {
    public static let maxEntries = 100

    public init(initial: String) {
        self.init(current: initial, past: [], future: [], lastKey: nil)
    }

    public var canUndo: Bool { !past.isEmpty }
    public var canRedo: Bool { !future.isEmpty }

    public mutating func commit(_ next: String, key: String? = nil) {
        self = shWsMockupHistoryCommit(state: self, next: next, key: key, maxEntries: Int64(Self.maxEntries))
    }

    public mutating func undo() -> String? {
        let res = shWsMockupHistoryUndo(state: self)
        self = res.state
        return res.value
    }

    public mutating func redo() -> String? {
        let res = shWsMockupHistoryRedo(state: self)
        self = res.state
        return res.value
    }

    public mutating func breakCoalesce() {
        self = shWsMockupHistoryBreakCoalesce(state: self)
    }
}
