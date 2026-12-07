import Foundation
import VesperClient

/// Pure logic for the native SVG mockup editor (`/artifacts/:id?edit=1`): bounded undo/redo history
/// with edit coalescing. Backed by Rust core (`shell/workspace/mockup_editor.rs`).
public enum MockupEditorLogic {

    /// Bounded undo/redo stack for SVG source strings with optional coalescing keys.
    public struct SourceHistory: Sendable, Equatable {
        public static let maxEntries = 100

        public private(set) var current: String
        private var past: [String] = []
        private var future: [String] = []
        private var lastKey: String?

        public init(initial: String) {
            self.current = initial
        }

        public var canUndo: Bool { !past.isEmpty }
        public var canRedo: Bool { !future.isEmpty }

        private var rustState: ShWsSourceHistoryState {
            ShWsSourceHistoryState(current: current, past: past, future: future, lastKey: lastKey)
        }

        private mutating func apply(_ next: ShWsSourceHistoryState) {
            current = next.current
            past = next.past
            future = next.future
            lastKey = next.lastKey
        }

        public mutating func commit(_ next: String, key: String? = nil) {
            apply(shWsMockupHistoryCommit(state: rustState, next: next, key: key, maxEntries: Int64(Self.maxEntries)))
        }

        public mutating func undo() -> String? {
            let res = shWsMockupHistoryUndo(state: rustState)
            apply(res.state)
            return res.value
        }

        public mutating func redo() -> String? {
            let res = shWsMockupHistoryRedo(state: rustState)
            apply(res.state)
            return res.value
        }

        public mutating func breakCoalesce() {
            apply(shWsMockupHistoryBreakCoalesce(state: rustState))
        }
    }
}
