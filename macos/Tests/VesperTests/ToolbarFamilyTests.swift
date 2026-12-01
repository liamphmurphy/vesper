import AppKit
import Testing
@testable import Vesper

/// Each main window's toolbar must stand alone: AppKit mirrors inserts and removes across toolbars
/// that share an identifier, by index, and the windows' items don't line up.
@MainActor
@Suite("Main window toolbars are not linked")
struct ToolbarFamilyTests {
    private final class Items: NSObject, NSToolbarDelegate {
        let ids: [NSToolbarItem.Identifier]
        init(_ names: [String]) { ids = names.map { NSToolbarItem.Identifier($0) } }

        func toolbarDefaultItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] { ids }
        func toolbarAllowedItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] { ids }
        func toolbar(_ toolbar: NSToolbar, itemForItemIdentifier identifier: NSToolbarItem.Identifier,
                     willBeInsertedIntoToolbar flag: Bool) -> NSToolbarItem? {
            let item = NSToolbarItem(itemIdentifier: identifier)
            item.label = identifier.rawValue
            return item
        }
    }

    private func window(_ identifier: NSToolbar.Identifier, _ delegate: Items) -> NSWindow {
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 640, height: 480),
                              styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let toolbar = NSToolbar(identifier: identifier)
        toolbar.delegate = delegate
        toolbar.allowsUserCustomization = false
        toolbar.autosavesConfiguration = false
        window.toolbar = toolbar
        return window
    }

    private func names(_ toolbar: NSToolbar) -> [String] { toolbar.items.map { $0.itemIdentifier.rawValue } }

    @Test("every window gets its own toolbar identifier, in both layouts")
    func identifiersAreUnique() {
        for compact in [false, true] {
            let ids = (0..<4).map { _ in ToolbarController.makeToolbarIdentifier(compact: compact) }
            #expect(Set(ids).count == ids.count)
        }
    }

    @Test("removing and inserting items in one window leaves another window's toolbar alone")
    func editsStayInTheirWindow() throws {
        // The second window has more items, so a mirrored remove would land in range and show up
        // as a missing item here rather than as an exception.
        let firstItems = Items(["a", "b"])
        let secondItems = Items(["a", "b", "c", "d"])
        let first = window(ToolbarController.makeToolbarIdentifier(compact: false), firstItems)
        let second = window(ToolbarController.makeToolbarIdentifier(compact: false), secondItems)
        defer { first.close(); second.close() }
        let firstToolbar = try #require(first.toolbar)
        let secondToolbar = try #require(second.toolbar)
        #expect(names(secondToolbar) == ["a", "b", "c", "d"])

        firstToolbar.removeItem(at: 1)
        #expect(names(firstToolbar) == ["a"])
        #expect(names(secondToolbar) == ["a", "b", "c", "d"])

        firstToolbar.insertItem(withItemIdentifier: NSToolbarItem.Identifier("b"), at: 1)
        #expect(names(firstToolbar) == ["a", "b"])
        #expect(names(secondToolbar) == ["a", "b", "c", "d"])
    }
}
