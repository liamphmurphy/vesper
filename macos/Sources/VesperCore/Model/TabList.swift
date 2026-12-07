import Foundation
import VesperClient

/// An ordered list of tabs with one active tab: the pure bookkeeping behind a compact-layout
/// window (which tab is selected after a close, reordering, "close others", wrap-around
/// next/previous). Index based so any element type works; the window keeps the real tab objects.
/// Backed by the Rust core (`shell/nav/tab_list.rs`).
public struct TabList<Element> {
    public private(set) var items: [Element]
    public private(set) var activeIndex: Int

    public init(items: [Element] = [], activeIndex: Int = 0) {
        self.items = items
        self.activeIndex = items.isEmpty ? 0 : min(max(activeIndex, 0), items.count - 1)
    }

    public var count: Int { items.count }
    public var isEmpty: Bool { items.isEmpty }
    public var active: Element? { items.indices.contains(activeIndex) ? items[activeIndex] : nil }

    /// Adds a tab at `index` (clamped; the end when nil). `select` makes it the active tab.
    @discardableResult
    public mutating func insert(_ item: Element, at index: Int? = nil, select: Bool = true) -> Int {
        let res = shNavTabInsert(
            count: UInt32(items.count),
            activeIndex: UInt32(max(0, activeIndex)),
            index: index.map(Int64.init),
            select: select
        )
        let i = Int(res.targetIndex)
        items.insert(item, at: i)
        activeIndex = Int(res.activeIndex)
        return i
    }

    /// Adds a tab right after the active one (what ⌘T and links do).
    @discardableResult
    public mutating func insertAfterActive(_ item: Element, select: Bool = true) -> Int {
        insert(item, at: items.isEmpty ? 0 : activeIndex + 1, select: select)
    }

    public mutating func select(_ index: Int) {
        if items.indices.contains(index) { activeIndex = index }
    }

    /// Removes a tab. Closing the active tab selects its right neighbour, else the new last tab;
    /// closing another tab keeps the active tab selected.
    @discardableResult
    public mutating func remove(at index: Int) -> Element? {
        let res = shNavTabRemove(
            count: UInt32(items.count),
            activeIndex: UInt32(max(0, activeIndex)),
            index: Int64(index)
        )
        guard res.changed else { return nil }
        let removed = items.remove(at: Int(res.targetIndex))
        activeIndex = Int(res.activeIndex)
        return removed
    }

    /// Moves a tab to `destination` (an index in the resulting list); the active tab follows its tab.
    public mutating func move(from source: Int, to destination: Int) {
        let res = shNavTabMove(
            count: UInt32(items.count),
            activeIndex: UInt32(max(0, activeIndex)),
            source: Int64(source),
            destination: Int64(destination)
        )
        guard res.changed else { return }
        let item = items.remove(at: source)
        items.insert(item, at: Int(res.targetIndex))
        activeIndex = Int(res.activeIndex)
    }

    /// Indexes of every tab except `index`.
    public func indicesOfOthers(than index: Int) -> [Int] { items.indices.filter { $0 != index } }

    /// Indexes of the tabs after `index`.
    public func indicesToTheRight(of index: Int) -> [Int] {
        guard index + 1 < items.count else { return [] }
        return Array((index + 1)..<items.count)
    }

    public mutating func selectNext() {
        activeIndex = Int(shNavTabSelectNext(count: UInt32(items.count), activeIndex: UInt32(max(0, activeIndex))))
    }

    public mutating func selectPrevious() {
        activeIndex = Int(shNavTabSelectPrevious(count: UInt32(items.count), activeIndex: UInt32(max(0, activeIndex))))
    }

    /// ⌘1–8 select that tab, ⌘9 the last one. Returns false when there is no such tab.
    @discardableResult
    public mutating func selectNumbered(_ n: Int) -> Bool {
        guard let target = shNavTabSelectNumbered(count: UInt32(items.count), number: Int64(n)) else {
            return false
        }
        activeIndex = Int(target)
        return true
    }
}

/// What closing one tab does. Closing the app's only tab leaves Vesper open on a new chat with the
/// default persona instead of closing its last window, which can quit the app.
public enum TabCloseOutcome: Equatable, Sendable {
    /// Take the tab out; its window keeps its other tabs.
    case removeTab
    /// The window's last tab, with another window still open: close the window.
    case closeWindow
    /// The app's only tab: put a new chat with the default persona in its place.
    case openNewChat

    /// `tabsInWindow`: tabs in the closing tab's window. `otherWindows`: the app's other open
    /// windows (in the separate layout each tab is a window, so this counts its sibling tabs too).
    public static func decide(tabsInWindow: Int, otherWindows: Int) -> TabCloseOutcome {
        switch shNavTabCloseOutcome(tabsInWindow: Int64(tabsInWindow), otherWindows: Int64(otherWindows)) {
        case .removeTab: .removeTab
        case .closeWindow: .closeWindow
        case .openNewChat: .openNewChat
        }
    }
}

/// session.json for one window's tabs: the tabs that can be restored (their URLs; nil for a tab
/// that can't, such as a playground), the active one among them, and the window's bounds. nil when
/// there is nothing to save. An active tab that can't be saved is replaced by the next saved one.
public func sessionState(urls: [String?], activeIndex: Int, bounds: WindowBounds?) -> SessionState? {
    guard let idx = shNavSessionStateActiveIndex(hasUrl: urls.map { $0 != nil }, activeIndex: Int64(activeIndex)) else {
        return nil
    }
    let saved = urls.compactMap { $0 }
    return SessionState(tabs: saved, activeIndex: Int(idx), bounds: bounds)
}

/// Live background activity badge shown in the compact toolbar tab strip.
public enum TabActivityStatus: String, Equatable, Hashable, Sendable {
    case running
    case needsAttention
    case unread
}

/// Pure status, tooltip, and horizontal overflow fade rules for `TabStripView`.
public enum TabStripLogic: Sendable {
    public struct Overflow: Equatable, Sendable {
        public var leading: Bool
        public var trailing: Bool

        public init(leading: Bool = false, trailing: Bool = false) {
            self.leading = leading
            self.trailing = trailing
        }
    }

    public static func overflow(
        contentWidth: Double,
        containerWidth: Double,
        contentOffsetX: Double,
        threshold: Double = 4
    ) -> Overflow {
        let raw = shNavTabStripOverflow(
            contentWidth: contentWidth,
            containerWidth: containerWidth,
            contentOffsetX: contentOffsetX,
            threshold: threshold
        )
        return Overflow(leading: raw.leading, trailing: raw.trailing)
    }

    public static func tooltip(
        title: String,
        activity: TabActivityStatus?,
        isActive: Bool
    ) -> String {
        shNavTabStripTooltip(title: title, activity: activity?.rawValue, isActive: isActive)
    }

    public static func chatTabActivity(
        state: API.ChatState?,
        unread: Int,
        hasPendingAttention: Bool,
        isActiveTab: Bool
    ) -> TabActivityStatus? {
        shNavChatTabActivity(
            chatState: state?.rawValue,
            unread: Int64(unread),
            hasPendingAttention: hasPendingAttention,
            isActiveTab: isActiveTab
        ).flatMap(TabActivityStatus.init(rawValue:))
    }
}
