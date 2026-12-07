import Foundation
import VesperClient

/// Per-tab browser-style navigation history for native Vesper tabs.
/// Backed by the Rust core (`shell/nav/history.rs`).
public struct NavigationHistory: Sendable, Equatable {
    private var entries: [String]
    private var index: Int
    private let maxEntries: Int

    public init(initial path: String, maxEntries: Int = 100) {
        let clampedMax = max(1, maxEntries)
        let state = shNavHistoryNew(initial: path, maxEntries: UInt32(clampedMax))
        self.maxEntries = Int(state.maxEntries)
        self.entries = state.entries
        self.index = Int(state.index)
    }

    public var current: String { entries[index] }
    public var canGoBack: Bool { index > 0 }
    public var canGoForward: Bool { index + 1 < entries.count }
    public var count: Int { entries.count }

    private var rustState: ShNavHistoryState {
        ShNavHistoryState(
            entries: entries,
            index: UInt32(max(0, index)),
            maxEntries: UInt32(max(1, maxEntries))
        )
    }

    /// Records a navigation to `path`.
    /// - Parameter replace: Overwrites the current entry instead of pushing, used for automatic
    ///   redirects so Back does not return to the redirecting route.
    /// - Returns: `true` if the current entry changed.
    @discardableResult
    public mutating func navigate(to path: String, replace: Bool = false) -> Bool {
        let result = shNavHistoryNavigate(state: rustState, path: path, replace: replace)
        entries = result.state.entries
        index = Int(result.state.index)
        return result.changed
    }

    /// Moves back one entry and returns its path, or `nil` when already at the start.
    public mutating func goBack() -> String? {
        let result = shNavHistoryGoBack(state: rustState)
        entries = result.state.entries
        index = Int(result.state.index)
        return result.path
    }

    /// Moves forward one entry and returns its path, or `nil` when already at the end.
    public mutating func goForward() -> String? {
        let result = shNavHistoryGoForward(state: rustState)
        entries = result.state.entries
        index = Int(result.state.index)
        return result.path
    }
}
